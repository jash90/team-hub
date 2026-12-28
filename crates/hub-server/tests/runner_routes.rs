//! What a shared runner's credential (TEAM-221, `auth::RunnerOrMember`) opens: the routes a runner needs,
//! and to every other one it is an unknown token. Both lists below are written out and compared with the
//! sources, so that a route added later is closed to it until somebody opens it here too.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::http::{Method, StatusCode};
use common::Client;
use hub_app::config::LandingPage;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::json;

/// The handlers that take the credential, by the source file they are in.
const HANDLERS: [(&str, &str); 26] = [
    ("crates/hub-server/src/api/issues.rs", "get_issue"),
    ("crates/hub-server/src/api/projects.rs", "get_project"),
    ("crates/hub-server/src/api/runners.rs", "signed_in_runner"),
    ("modules/agents/src/lib.rs", "mcp"),
    ("modules/agents/src/routes.rs", "add_event"),
    ("modules/agents/src/routes.rs", "add_proposal"),
    ("modules/agents/src/routes.rs", "claim"),
    ("modules/agents/src/routes.rs", "get_changes"),
    ("modules/agents/src/routes.rs", "get_run"),
    ("modules/agents/src/routes.rs", "git_token"),
    ("modules/agents/src/routes.rs", "heartbeat"),
    ("modules/agents/src/routes.rs", "list_runs"),
    ("modules/agents/src/routes.rs", "patch_run"),
    ("modules/agents/src/routes.rs", "put_changes"),
    ("modules/agents/src/routes.rs", "report"),
    ("modules/e2e/src/artifacts.rs", "upload"),
    ("modules/e2e/src/catalog.rs", "take_list"),
    ("modules/e2e/src/jobs.rs", "append_log"),
    ("modules/e2e/src/jobs.rs", "claim_job"),
    ("modules/e2e/src/jobs.rs", "finish_job"),
    ("modules/e2e/src/jobs.rs", "patch_job"),
    ("modules/e2e/src/routes.rs", "post_run"),
    ("modules/e2e/src/scenarios.rs", "post_report"),
    ("modules/e2e/src/test_files.rs", "for_runner"),
    ("modules/github/src/routes.rs", "create_pull_request"),
    ("modules/github/src/routes.rs", "project_code"),
];

/// The routes that answer the credential, as the sources spell them below their prefix.
const ROUTES: [(&str, &str); 26] = [
    ("GET", "/api/issues/{key}"),
    ("GET", "/api/projects/{key}"),
    ("GET", "/api/runner"),
    ("POST", "/api/m/agents/mcp"),
    ("POST", "/api/m/agents/proposals/{id}/result"),
    ("POST", "/api/m/agents/runners/heartbeat"),
    ("GET", "/api/m/agents/runs"),
    ("POST", "/api/m/agents/runs/claim"),
    ("GET", "/api/m/agents/runs/{id}"),
    ("PATCH", "/api/m/agents/runs/{id}"),
    ("GET", "/api/m/agents/runs/{id}/changes"),
    ("PUT", "/api/m/agents/runs/{id}/changes"),
    ("POST", "/api/m/agents/runs/{id}/events"),
    ("POST", "/api/m/agents/runs/{id}/git-token"),
    ("POST", "/api/m/agents/runs/{id}/proposals"),
    ("POST", "/api/m/e2e/jobs/claim"),
    ("PATCH", "/api/m/e2e/jobs/{id}"),
    ("POST", "/api/m/e2e/jobs/{id}/catalog"),
    ("POST", "/api/m/e2e/jobs/{id}/finish"),
    ("POST", "/api/m/e2e/jobs/{id}/log"),
    ("POST", "/api/m/e2e/jobs/{id}/scenarios-report"),
    ("GET", "/api/m/e2e/jobs/{id}/test-files/{file_id}"),
    ("POST", "/api/m/e2e/projects/{key}/runs"),
    ("PUT", "/api/m/e2e/runs/{id}/artifacts"),
    ("GET", "/api/m/github/projects/{key}"),
    ("POST", "/api/m/github/issues/{key}/pull-request"),
];

const METHODS: [Method; 7] = [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::HEAD, Method::OPTIONS];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn collect(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display())) {
        let path = entry.unwrap().path();

        if path.is_dir() {
            collect(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Every source file of the server and its modules, by its path from the root.
fn sources() -> Vec<(String, String)> {
    let root = root();
    let mut files = Vec::new();

    for group in ["crates", "modules"] {
        for package in std::fs::read_dir(root.join(group)).unwrap() {
            let folder = package.unwrap().path().join("src");

            if folder.is_dir() {
                collect(&folder, &mut files);
            }
        }
    }

    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));

            (file.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), text)
        })
        .collect()
}

#[test]
fn the_handlers_that_take_a_runners_credential_are_these() {
    let mut found = BTreeSet::new();

    for (file, text) in sources() {
        for function in text.split("fn ").skip(1) {
            let signature = function.split(" {\n").next().unwrap_or_default();

            if signature.contains("RunnerOrMember") || signature.contains("OAuthOrMember") {
                found.insert((file.clone(), signature.split('(').next().unwrap_or_default().to_string()));
            }
        }
    }

    let listed: BTreeSet<(String, String)> = HANDLERS.iter().map(|(file, handler)| (file.to_string(), handler.to_string())).collect();
    assert_eq!(found, listed, "a handler that takes a runner's credential has to limit it to what the runner holds, and is listed here");
}

/// The paths the sources give routes, each with the places it may be served under. A path that is no
/// literal is only on the public pages.
fn routes() -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();

    for (file, text) in sources() {
        let module = file.strip_prefix("modules/").and_then(|rest| rest.split('/').next());
        let prefixes = match module {
            // A module's routes and its webhooks are apart in its sources by no more than a function.
            Some(module) => vec![format!("/api/m/{module}"), format!("/hooks/{module}")],
            None if file.starts_with("crates/hub-server/src/api/") => vec!["/api".to_string()],
            None => vec![String::new()],
        };

        for call in text.split(".route(").skip(1) {
            let Some(literal) = call.trim_start().strip_prefix('"') else {
                assert_eq!(file, "crates/hub-server/src/legal.rs", "write the path of a route where it is made, for this test to find it");
                continue;
            };
            let path = literal.split('"').next().unwrap_or_default();

            found.extend(prefixes.iter().map(|prefix| (prefix.clone(), path.to_string())));
        }
    }

    found
}

#[tokio::test(flavor = "multi_thread")]
async fn every_other_route_refuses_it_as_it_refuses_an_unknown_token() {
    let directory = std::env::temp_dir().join(format!("team-hub-runner-routes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    // Everything the server can serve is switched on.
    let config = Config { landing: LandingPage::Always, landing_dir: root().join("landing"), sso: true, ..Config::for_tests(directory) };
    let mut admin = Client::new(build_router(App::new(config, modules()).expect("the test application starts")));
    admin.setup(false).await;
    for module in modules() {
        admin.put(&format!("/api/admin/modules/{}", module.meta().id), json!({ "enabled": true })).await;
    }
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let token = admin.post("/api/runner-credentials", json!({ "name": "Cloud", "agentRuns": true })).await["token"].as_str().unwrap().to_string();
    let caller = |token: &str| Client { bearer: Some(token.to_string()), ..Client::new(admin.router.clone()) };
    let (mut runner, mut stranger) = (caller(&token), caller("th_nobody-was-given-this-one"));

    let mut open = BTreeSet::new();
    let mut refused = 0;
    let (mut served, mut unserved) = (BTreeSet::new(), BTreeSet::new());

    for (prefix, path) in routes() {
        // Of a path's own parts any will do: who asks is settled before what is asked for.
        let asked: String = format!("{prefix}{path}").split('/').map(|part| if part.starts_with('{') { "1" } else { part }).collect::<Vec<_>>().join("/");

        for method in METHODS {
            let theirs = runner.send(method.clone(), &asked, Some(json!({}))).await;
            let strangers = stranger.send(method.clone(), &asked, Some(json!({}))).await;

            if strangers.0 == StatusCode::UNAUTHORIZED {
                refused += 1;
            }

            if strangers.0 != StatusCode::NOT_FOUND && strangers.0 != StatusCode::METHOD_NOT_ALLOWED {
                served.insert(path.clone());
            } else {
                unserved.insert(path.clone());
            }

            if theirs != strangers {
                assert_eq!(strangers.0, StatusCode::UNAUTHORIZED, "{method} {asked}: a route that takes the credential refuses a stranger");
                // Whoever may read a route may ask for its headers.
                let method = if method == Method::HEAD { Method::GET } else { method };
                open.insert((method.to_string(), format!("{prefix}{path}")));
            }
        }
    }

    let listed: BTreeSet<(String, String)> = ROUTES.iter().map(|(method, path)| (method.to_string(), path.to_string())).collect();
    assert_eq!(open, listed, "the routes a runner's credential opens");
    // The sources were read right: the routes were found where they are served, and there are many. What is
    // unknown below `/.well-known` is answered with 404 by a route of its own.
    let lost: Vec<_> = unserved.difference(&served).filter(|path| *path != "/.well-known/{*rest}").collect();
    assert!(lost.is_empty(), "nothing is served at {lost:?}");
    assert!(refused > 300, "only {refused} calls were refused for want of a caller");
}
