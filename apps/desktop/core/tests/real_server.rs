//! The runner of a container against the server itself, not a stand-in: a shared runner signed in with a
//! credential of its own (docs/runners.md) carries out a test job and an agent run from the claim to the
//! report and the pull request. GitHub, the agent and the suite's `e2e` are stand-ins.
#![cfg(target_os = "linux")]
// The server's test support knows features of the server's crate.
#![allow(unexpected_cfgs)]

#[path = "../../../../crates/hub-server/tests/common/mod.rs"]
mod common;
mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::github::{branch, Hub};
use hub_app::app::set_setting;
use hub_desktop_core::jobs::JobUser;
use hub_desktop_core::secrets::MemoryKeychain;
use hub_desktop_core::Desktop;
use serde_json::{json, Value};
use support::cloud::{for_tests, github, holds, job_runner, runner_env, GitHost};
use support::{Bench, TempDir};

const MAKERS_KEY: &str = "sk-ant-admin-0001-not-a-real-key";

/// An instance with a project, its repository connected through the GitHub App, a suite and an issue. The
/// administrator, who asks for everything below, has linked a GitHub account and stored a model key.
async fn scene(host: &GitHost) -> Hub {
    let mut hub = Hub::start().await;

    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    hub.connect("WEB", "acme/web").await;
    hub.register().await;
    hub.claim(5).await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Card form" })).await;
    hub.admin.put("/api/me/keys/anthropic_api_key", json!({ "value": MAKERS_KEY })).await;
    hub.admin.put("/api/m/e2e/projects/WEB/settings", host.commit_suite("pass")).await;
    // Repositories are cloned from the stand-in that serves git, which the server names with the work.
    hub.app.db.write(|tx| set_setting(tx, "github:web_url", &host.url)).unwrap_or_else(|error| panic!("{}", error.message));

    hub
}

/// The instance on a port of its own, as its binary serves it.
async fn served(hub: &Hub) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = hub_server::build_router(hub.app.clone()).into_make_service_with_connect_info::<SocketAddr>();

    tokio::spawn(async move { axum::serve(listener, router).await });

    url
}

/// The runner as a container starts it: an address, a credential and a folder.
async fn runner(url: &str, token: &str) -> Bench {
    let data = TempDir::new("real-server");
    let variables = [("TEAM_HUB_URL", url), ("TEAM_HUB_TOKEN", token), ("RUNNER_DATA_DIR", data.path().to_str().unwrap())];
    let mut options = runner_env(&variables.map(|(name, value)| (name.to_string(), value.to_string()))).open_options().expect("it is set up");

    for_tests(&mut options);

    let desktop = Desktop::open(options).unwrap();
    let events = desktop.subscribe();

    desktop.run(|core| Ok(core.reconnect())).await.unwrap();

    Bench { desktop, data, keychain: Arc::new(MemoryKeychain::default()), events }
}

/// The run, once `holds` is true of it; the runner goes on with its rounds meanwhile.
async fn run_once(bench: &Bench, hub: &mut Hub, run: &Value, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..300 {
        bench.desktop.tick(true).await.unwrap();

        let detail = hub.admin.get(&format!("/api/m/agents/runs/{run}")).await;

        if holds(&detail) {
            return detail;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("never: {what}: {:#}", hub.admin.get(&format!("/api/m/agents/runs/{run}")).await);
}

fn proposal(detail: &Value, kind: &str) -> Value {
    detail["proposals"].as_array().unwrap().iter().find(|proposal| proposal["kind"] == kind).cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_with_a_credential_carries_out_a_test_job_and_an_agent_run() {
    let host = github("real-server").await;
    let mut hub = scene(&host).await;
    let url = served(&hub).await;
    let made = hub.admin.post("/api/runner-credentials", json!({ "name": "Build server", "agentRuns": true })).await;
    let token = made["token"].as_str().unwrap().to_string();
    let bench = runner(&url, &token).await;
    let status = bench.desktop.core().status();
    let id = status.runner.id.clone();

    assert!(status.online && status.error.is_none() && id.starts_with("runner-"), "{status:?}");

    // A test job: claimed, cloned, run, and its report sent.
    let job = hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({})).await["id"].clone();
    let (jobs, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    assert!(jobs.run_next(&mut stopped).await.unwrap());

    let done = hub.admin.get(&format!("/api/m/e2e/jobs/{job}")).await["job"].clone();

    assert_eq!((&done["state"], &done["runnerName"], &done["error"]), (&json!("succeeded"), &json!("Cloud runner"), &Value::Null), "{done:#}");

    let report = hub.admin.get(&format!("/api/m/e2e/runs/{}", done["runId"])).await;

    assert_eq!((&report["run"]["status"], &report["run"]["passed"]), (&json!("passed"), &json!(1)), "{report:#}");

    // An agent run its administrator asks for, who made the credential too: a shared runner's all the same.
    let ask = json!({ "kind": "implement", "repo": "acme/web", "shared": true });
    let run = hub.admin.post("/api/m/agents/issues/WEB-1/runs", ask).await["id"].clone();
    let detail = run_once(&bench, &mut hub, &run, "the pull request is proposed", |detail| !proposal(detail, "pull_request").is_null()).await;
    let texts: Vec<&str> = detail["events"].as_array().unwrap().iter().filter_map(|event| event["text"].as_str()).collect();

    assert_eq!(detail["run"]["runnerId"], id);
    assert!(texts.iter().any(|text| text.starts_with("Reading WEB-1")), "{texts:#?}");

    // The person lets it push; the runner does, with the App's token, and says so.
    let push = proposal(&detail, "push");

    hub.admin.post(&format!("/api/m/agents/proposals/{}/decide", push["id"]), json!({ "approve": true })).await;

    let detail = run_once(&bench, &mut hub, &run, "the push is reported", |detail| !proposal(detail, "push")["result"].is_null()).await;
    let name = detail["run"]["branch"].as_str().unwrap().to_string();
    let commit = host.tip(&name);

    assert_eq!(proposal(&detail, "push")["result"], json!({ "commit": commit }));

    // GitHub knows the branch now, and the pull request is the App's.
    hub.github.state().repository.branches.push(branch(&name, &commit));
    hub.github.forget_calls();

    let pull = proposal(&detail, "pull_request");

    hub.admin.post(&format!("/api/m/agents/proposals/{}/decide", pull["id"]), json!({ "approve": true })).await;

    let detail = run_once(&bench, &mut hub, &run, "the pull request is reported", |detail| !proposal(detail, "pull_request")["result"].is_null()).await;
    let opened: Vec<String> =
        hub.github.calls().into_iter().filter(|call| call.method == "POST" && call.path.ends_with("/pulls")).map(|call| call.authorization).collect();

    assert!(opened.len() == 1 && opened[0].starts_with("Bearer ghs_"), "{opened:?}");

    let pull = hub.github.state().repository.pulls[0].clone();

    // The agent named it after the issue, which it read through the server's MCP endpoint.
    assert_eq!((&pull["head"]["ref"], &pull["title"]), (&json!(name), &json!("WEB-1 Card form")));
    assert!(proposal(&detail, "pull_request")["result"].to_string().contains("/pull/"), "{detail:#}");

    for secret in [token.as_str(), MAKERS_KEY] {
        assert_eq!(holds(bench.data.path(), secret), Vec::<std::path::PathBuf>::new());
    }

    // Revoked: it is told at its next call, and takes nothing any more.
    let credential = hub.admin.get("/api/runner-credentials").await[0]["id"].clone();

    hub.admin.delete(&format!("/api/runner-credentials/{credential}")).await;

    let next = hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({})).await["id"].clone();

    assert!(jobs.run_next(&mut stopped).await.is_err());

    let mut error = String::new();

    for _ in 0..100 {
        bench.desktop.tick(true).await.unwrap();
        error = bench.desktop.core().status().error.unwrap_or_default();

        if !error.is_empty() {
            break;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(error.starts_with("The server does not accept this runner's credential (TEAM_HUB_TOKEN)"), "{error}");
    assert_eq!(hub.admin.get(&format!("/api/m/e2e/jobs/{next}")).await["job"]["state"], "queued");
}
