//! A shared runner that signs in with a credential of its own (`TEAM_HUB_TOKEN=thr_…`, docs/runners.md)
//! against the fake team-hub: who it is, what it may do and whether it may do anything at all is what
//! `GET /api/runner` says, also when that changes while it works. The real server is in `real_server.rs`.
#![cfg(unix)]

mod support;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hub_desktop_core::jobs::JobUser;
use hub_desktop_core::model::{AppEvent, EventKind, Thread, ThreadState};
use hub_desktop_core::Desktop;
use serde_json::{json, Value};
use support::cloud::{github, holds, job_runner, open_headless, open_headless_in, GitHost, PERSON_GITHUB_TOKEN, PERSON_MODEL_KEY};
use support::{group_alive, open, Bench, FakeHub, TempDir, TOKEN};

const CREDENTIAL: &str = "thr_test_credential_0123456789abcdef";
const ID: &str = "runner-00c0ffee00c0ffee";
/// What the agent of a "[fake:slow]" run says before it works until it is stopped.
const SLOW: &str = "This will take a while.";
const REFUSED: &str = "The server does not accept this runner's credential (TEAM_HUB_TOKEN)";
/// How a run ends that the runner could not go on with for a while.
const LET_GO: &str = "The runner was not allowed to go on for a while and no longer holds your keys; start the run again.";

/// The environment of a shared runner whose token is a credential of its own.
const SIGNED: [(&str, &str); 3] = [("TEAM_HUB_TOKEN", CREDENTIAL), ("ANTHROPIC_API_KEY", ""), ("RUNNER_GIT_BASE", "")];

fn credential(agent_runs: bool) -> Value {
    json!({ "id": ID, "name": "Build server", "agentRuns": agent_runs, "organization": { "id": 1, "name": "Acme" } })
}

/// A server that knows the credential, and hands out what a shared runner gets with one person's work.
async fn hub_with(agent_runs: bool) -> FakeHub {
    let hub = FakeHub::start().await;

    {
        let mut state = hub.state();

        state.token = CREDENTIAL.to_string();
        state.signed_runner = credential(agent_runs);
        state.person_keys = json!({ "anthropicApiKey": PERSON_MODEL_KEY, "githubToken": PERSON_GITHUB_TOKEN });
    }

    hub
}

async fn ready(label: &str, agent_runs: bool) -> (Bench, FakeHub, GitHost) {
    let hub = hub_with(agent_runs).await;
    let host = github(label).await;
    let bench = open_headless(label, &hub, &host, &SIGNED, |_| {}).await;

    (bench, hub, host)
}

async fn rounds(desktop: &Desktop, count: usize) {
    for _ in 0..count {
        desktop.tick(true).await.unwrap();
    }
}

/// How often the hub was asked who the runner is, and for a person's bootstrap.
fn asked(hub: &FakeHub) -> (usize, usize) {
    let state = hub.state();

    (state.signed_runner_asked, state.user_agents.len())
}

/// Asks the server now who the runner is; it does so by itself every half a minute.
async fn ask_again(bench: &Bench) {
    bench.desktop.run(|core| Ok(core.reconnect())).await.unwrap();
}

/// The thread of a run, once its agent said `text` to the hub.
async fn working(bench: &Bench, hub: &FakeHub, run_id: i64, text: &str) -> Thread {
    for _ in 0..200 {
        rounds(&bench.desktop, 1).await;

        if hub.run(run_id)["events"].as_array().unwrap().iter().any(|event| event["text"].as_str().is_some_and(|said| said.starts_with(text))) {
            return bench.desktop.run(move |core| Ok(core.threads()?.into_iter().find(|thread| thread.run_id == Some(run_id)).unwrap())).await.unwrap();
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("run {run_id} is not worked on: {}", hub.run(run_id));
}

async fn eventually(what: &str, holds: impl Fn() -> bool) {
    for _ in 0..300 {
        if holds() {
            return;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("never: {what}");
}

fn error_of(bench: &Bench) -> String {
    bench.desktop.core().status().error.unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_by_the_id_the_server_gives_it_in_everything_it_does_and_after_a_restart() {
    let (bench, hub, host) = ready("signed-id", true).await;
    let own_id = bench.desktop.core().settings().runner_id;
    let run_id = hub.delegate_in("WEB-1", "implement", "[fake:environment]", Some("acme/web"));

    // An installation has an id of its own, which this runner does not go by.
    assert!(own_id.starts_with("runner-") && own_id != ID, "{own_id}");

    rounds(&bench.desktop, 1).await;

    let announced = hub.state().runners[0].clone();

    assert_eq!((&announced["runnerId"], &announced["shared"], &announced["interactive"]), (&json!(ID), &json!(true), &json!(false)));
    assert_eq!(bench.desktop.core().status().runner.id, ID);
    assert_eq!(error_of(&bench), "");

    let thread = working(&bench, &hub, run_id, "Variables: ").await;

    assert_eq!(hub.run(run_id)["run"]["runnerId"], ID);
    bench.until_state(thread.id, ThreadState::Done).await;

    // What the agent was started with: the key of whoever asked, and nothing of the runner's credential.
    let events = bench.desktop.run(move |core| core.thread(thread.id)).await.unwrap().events;
    let variables = events.iter().find(|event| event.text.starts_with("Variables: ")).expect("the agent listed them").text.clone();

    assert!(!variables.contains("TEAM_HUB_TOKEN"), "{variables}");
    assert!(events.iter().any(|event| event.text.starts_with(&format!("Model key: {} characters", PERSON_MODEL_KEY.len()))), "{events:#?}");

    // A person's bootstrap is not asked for, and a test job is claimed by the same id.
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    assert!(!runner.run_next(&mut stopped).await.unwrap());

    let claim = hub.state().e2e.claims[0].clone();

    assert_eq!((&claim["runnerId"], &claim["shared"]), (&json!(ID), &json!(true)));
    assert_eq!(asked(&hub).1, 0);

    for secret in [CREDENTIAL, PERSON_MODEL_KEY, PERSON_GITHUB_TOKEN] {
        assert_eq!(holds(bench.data.path(), secret), Vec::<PathBuf>::new(), "{secret}");
    }

    // Started again on the same data it is asked who it is again, and is the same runner.
    drop(runner);

    let Bench { desktop, data, .. } = bench;

    drop(desktop);
    hub.state().runners.clear();

    let again = open_headless_in(data, &hub, &host, &SIGNED, |_| {}).await;

    rounds(&again.desktop, 1).await;
    assert_eq!(hub.state().runners[0]["runnerId"], ID);

    // Given a person's token again, the installation goes by its own id, as before the credential.
    let Bench { desktop, data, .. } = again;

    drop(desktop);

    {
        let mut state = hub.state();

        state.runners.clear();
        state.token = TOKEN.to_string();
        state.signed_runner_asked = 0;
    }

    let person = open_headless_in(data, &hub, &host, &[], |_| {}).await;

    rounds(&person.desktop, 1).await;
    assert_eq!(hub.state().runners[0]["runnerId"], own_id);
    assert_eq!(asked(&hub), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_runner_with_a_persons_token_opens_the_live_stream() {
    let hub = FakeHub::start().await;
    let host = github("signed-stream").await;
    // Shared, with a person's token, as before credentials: it asks who the person is, never who it is.
    let person = open_headless("person-stream", &hub, &host, &[SIGNED[1], SIGNED[2]], |_| {}).await;

    person.desktop.start_background();
    eventually("the person's stream", || hub.state().live.receiver_count() == 1).await;
    eventually("the person's runner", || !hub.state().runners.is_empty()).await;
    assert_eq!(hub.state().runners[0]["runnerId"], person.desktop.core().settings().runner_id);
    assert_eq!(asked(&hub), (0, 1));

    let hub = hub_with(true).await;
    let signed = open_headless("signed-stream", &hub, &host, &SIGNED, |_| {}).await;
    let run_id = hub.delegate_in("WEB-1", "implement", "", Some("acme/web"));

    signed.desktop.start_background();
    // It takes work without it, by looking.
    eventually("the run is claimed", || hub.run(run_id)["run"]["state"] != "queued").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(hub.state().live.receiver_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_for_test_jobs_alone_takes_no_agent_run_until_the_administrator_lets_it() {
    let (bench, hub, host) = ready("signed-tests", false).await;
    let run_id = hub.delegate_in("WEB-1", "implement", "", Some("acme/web"));

    hub.set_e2e(host.commit_suite("pass"), &[]);

    let job = hub.queue_job(None, None, "off", None);
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);

    rounds(&bench.desktop, 5).await;
    // It does not offer itself for agent runs either, which the server would refuse.
    assert_eq!(hub.state().runners, Vec::<Value>::new());
    assert_eq!(hub.run(run_id)["run"]["state"], "queued");
    assert!(bench.desktop.core().takes_test_jobs());
    assert_eq!(error_of(&bench), "", "it is not a fault");

    assert!(runner.run_next(&mut stopped).await.unwrap());

    let done = hub.job(job);

    assert_eq!((&done["state"], &done["runnerId"], &done["error"]), (&json!("succeeded"), &json!(ID), &Value::Null), "{:#?}", hub.job_log(job));

    // Nor did the suite's own code see the credential.
    let report = hub.state().e2e.reports[&done["runId"].as_i64().unwrap()].clone();

    assert!(report["variables"].as_array().unwrap().iter().all(|name| name != "TEAM_HUB_TOKEN"), "{report}");

    // Allowed on the Runners page while it runs: no restart is needed.
    hub.state().signed_runner = credential(true);
    ask_again(&bench).await;
    rounds(&bench.desktop, 2).await;
    assert_eq!(hub.state().runners[0]["runnerId"], ID);
    assert_ne!(hub.run(run_id)["run"]["state"], "queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_on_a_run_stops_when_agent_runs_are_taken_back_and_test_jobs_go_on() {
    let (bench, hub, _host) = ready("signed-back", true).await;
    let run_id = hub.delegate_in("WEB-1", "implement", "[fake:slow]", Some("acme/web"));
    let thread = working(&bench, &hub, run_id, SLOW).await;
    let asking = hub.delegate_in("WEB-2", "implement", "[fake:question]", Some("acme/web"));
    let waiting = working(&bench, &hub, asking, "Should the limit be").await;

    bench.until_state(waiting.id, ThreadState::Waiting).await;
    rounds(&bench.desktop, 1).await;
    assert_eq!(hub.run(asking)["run"]["state"], "waiting");

    hub.state().signed_runner = credential(false);
    ask_again(&bench).await;
    rounds(&bench.desktop, 1).await;

    let told = [hub.run(run_id), hub.run(asking)];

    bench.until_state(thread.id, ThreadState::Stopped).await;
    bench.until_state(waiting.id, ThreadState::Stopped).await;
    rounds(&bench.desktop, 5).await;
    // It would be refused: nothing more is said about them.
    assert_eq!([hub.run(run_id), hub.run(asking)], told);
    assert_eq!((&told[0]["run"]["state"], &told[1]["run"]["state"]), (&json!("running"), &json!("waiting")));

    let events = bench.desktop.run(move |core| core.thread(thread.id)).await.unwrap().events;
    let said: Vec<&str> = events.iter().filter(|event| event.kind == EventKind::Error).map(|event| event.text.as_str()).collect();

    assert_eq!(said, ["This runner's credential takes no agent runs any more: this thread is stopped."]);
    assert!(bench.desktop.core().takes_test_jobs());
    assert_eq!(error_of(&bench), "");

    // One it had claimed and was still cloning for, whose end the server refused to hear.
    let cloning = hub.delegate_in("WEB-1", "implement", "", Some("acme/web"));

    {
        let mut state = hub.state();
        let run = state.runs.iter_mut().find(|run| run["id"] == cloning).unwrap();

        run["state"] = json!("claimed");
        run["runnerId"] = json!(ID);
    }

    // Allowed again before the server gave them to another runner. It hears from this one now and
    // would wait for it, but the keys are gone: the runs end with the reason, and new ones are taken.
    hub.state().signed_runner = credential(true);
    ask_again(&bench).await;

    let next = hub.delegate_in("WEB-2", "implement", "", Some("acme/web"));

    rounds(&bench.desktop, 2).await;

    for ended in [run_id, asking, cloning] {
        let run = hub.run(ended)["run"].clone();

        assert_eq!((&run["state"], &run["summary"]), (&json!("failed"), &json!(LET_GO)), "{run}");
    }

    assert_eq!(bench.thread(thread.id).await.state, ThreadState::Failed);
    assert_eq!(hub.run(next)["run"]["runnerId"], ID);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_credential_ends_the_work_is_said_once_and_does_not_flood_the_server() {
    let (mut bench, hub, _host) = ready("signed-refused", true).await;
    let run_id = hub.delegate_in("WEB-1", "implement", "[fake:slow]", Some("acme/web"));
    let thread = working(&bench, &hub, run_id, SLOW).await;
    let told = hub.run(run_id);

    while bench.events.try_recv().is_ok() {}

    // Revoked, or its organization suspended.
    hub.state().token = "somebody else's".to_string();
    bench.until_state(thread.id, ThreadState::Stopped).await;

    assert!(error_of(&bench).starts_with(REFUSED), "{}", error_of(&bench));
    assert!(!bench.desktop.core().takes_test_jobs());

    let requests = hub.state().requests;

    rounds(&bench.desktop, 20).await;
    assert_eq!(hub.state().requests, requests, "it is asked again after half a minute");
    assert_eq!(hub.run(run_id), told);

    let mut changes = 0;

    while let Ok(event) = bench.events.try_recv() {
        changes += usize::from(matches!(event, AppEvent::Connection { .. }));
        assert!(!format!("{event:?}").contains(CREDENTIAL));
    }

    assert_eq!(changes, 1, "what the log says again when it changes, changed once");

    // An organization that comes back is worked for again, also on the run that went back to the queue.
    {
        let mut state = hub.state();
        let run = state.runs.iter_mut().find(|run| run["id"] == run_id).unwrap();

        run["state"] = json!("queued");
        run["runnerId"] = Value::Null;
        state.token = CREDENTIAL.to_string();
    }

    ask_again(&bench).await;
    assert_eq!(error_of(&bench), "");

    let next = hub.delegate_in("WEB-2", "implement", "", Some("acme/web"));

    rounds(&bench.desktop, 2).await;
    assert_eq!(hub.run(next)["run"]["runnerId"], ID);
    assert_eq!((&hub.run(run_id)["run"]["runnerId"], &hub.run(run_id)["run"]["summary"]), (&json!(ID), &Value::Null));
    assert_eq!((bench.thread(thread.id).await.state, bench.thread(thread.id).await.run_id), (ThreadState::Stopped, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_ended_as_the_credential_was_refused_is_told_once_it_is_accepted_again() {
    for taken_back in [false, true] {
        let (bench, hub, _host) = ready("signed-ended", true).await;
        let run_id = hub.delegate_in("WEB-1", "implement", "[fake:environment]", Some("acme/web"));

        rounds(&bench.desktop, 1).await;

        // No round in between: the server would hear of the end with it.
        let mut ended = false;

        for _ in 0..200 {
            let threads = bench.desktop.run(|core| core.threads()).await.unwrap();

            ended = threads.iter().any(|thread| thread.run_id == Some(run_id) && thread.state == ThreadState::Done);

            if ended {
                break;
            }

            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(ended, "the agent's turn ends");

        // Refused with the next round, before the runner knows.
        if taken_back {
            hub.state().signed_runner = credential(false);
        } else {
            hub.state().token = "somebody else's".to_string();
        }

        rounds(&bench.desktop, 2).await;
        assert_eq!(hub.run(run_id)["run"]["state"], "claimed");

        hub.state().token = CREDENTIAL.to_string();
        hub.state().signed_runner = credential(true);
        ask_again(&bench).await;
        rounds(&bench.desktop, 1).await;

        let run = hub.run(run_id);

        assert_eq!((&run["run"]["state"], run["events"].as_array().unwrap().is_empty()), (&json!("succeeded"), false), "{run}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_job_is_stopped_and_not_finished_under_a_refused_credential() {
    let (bench, hub, host) = ready("signed-job", false).await;

    hub.set_e2e(host.commit_suite("slow"), &[]);

    let job = hub.queue_job(None, None, "off", None);
    let (runner, _stop, mut stopped) = job_runner(&bench, JobUser::Same);
    let running = tokio::spawn(async move { runner.run_next(&mut stopped).await });

    eventually("the suite runs", || hub.job_log(job).iter().any(|line| line == "still running")).await;

    let pid: u32 = hub.job_log(job).iter().find_map(|line| line.strip_prefix("pid ").and_then(|pid| pid.parse().ok())).unwrap();
    let group = std::process::Command::new("ps").args(["-o", "pgid=", "-p", &pid.to_string()]).output().unwrap();
    let group: u32 = String::from_utf8_lossy(&group.stdout).trim().parse().unwrap();

    assert!(group_alive(group));
    hub.state().token = "somebody else's".to_string();
    assert!(tokio::time::timeout(Duration::from_secs(10), running).await.expect("the job ends").unwrap().unwrap());

    assert!(!group_alive(group), "the suite is gone");
    assert_eq!((&hub.job(job)["state"], &hub.job(job)["runId"]), (&json!("running"), &Value::Null));
    assert!(!bench.data.path().join("jobs").join(job.to_string()).exists());
    assert!(error_of(&bench).starts_with(REFUSED), "{}", error_of(&bench));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_from_before_credentials_is_named_as_the_one_to_update() {
    let hub = hub_with(true).await;
    let host = github("signed-older").await;

    hub.state().signed_runner = Value::Null;

    let run_id = hub.delegate_in("WEB-1", "implement", "", Some("acme/web"));
    let bench = open_headless("signed-older", &hub, &host, &SIGNED, |_| {}).await;

    rounds(&bench.desktop, 10).await;
    assert_eq!(
        error_of(&bench),
        "This server does not know runner credentials (TEAM_HUB_TOKEN=thr_…): update the server first, or set TEAM_HUB_TOKEN to a person's API token. Trying again."
    );
    assert_eq!(hub.state().runners, Vec::<Value>::new());
    assert_eq!(hub.run(run_id)["run"]["state"], "queued");
    assert!(!bench.desktop.core().takes_test_jobs());
    assert_eq!(asked(&hub), (1, 0), "asked again after half a minute, not every round");
}

/// Stands between the runner and the server; while it is not `up`, every connection is closed at once.
async fn between(hub: &FakeHub, up: Arc<AtomicBool>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = hub.url.trim_start_matches("http://").to_string();

    tokio::spawn(async move {
        while let Ok((mut runner, _)) = listener.accept().await {
            let (server, up) = (server.clone(), Arc::clone(&up));

            tokio::spawn(async move {
                if up.load(Ordering::SeqCst) {
                    let mut server = tokio::net::TcpStream::connect(server).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut runner, &mut server).await;
                }
            });
        }
    });

    url
}

#[tokio::test(flavor = "multi_thread")]
async fn it_waits_for_a_server_it_cannot_reach_and_keeps_its_work_through_an_outage() {
    let hub = hub_with(true).await;
    let host = github("signed-offline").await;
    let up = Arc::new(AtomicBool::new(false));
    let url = between(&hub, Arc::clone(&up)).await;
    let bench = open_headless("signed-offline", &hub, &host, &[SIGNED[0], SIGNED[1], SIGNED[2], ("TEAM_HUB_URL", &url)], |_| {}).await;
    let run_id = hub.delegate_in("WEB-1", "implement", "[fake:slow]", Some("acme/web"));

    rounds(&bench.desktop, 5).await;

    let status = bench.desktop.core().status();

    assert_eq!((status.online, status.runner.id.as_str()), (false, ""));
    assert!(!bench.desktop.core().takes_test_jobs());
    assert_eq!(hub.state().requests, 0);

    up.store(true, Ordering::SeqCst);

    let thread = working(&bench, &hub, run_id, SLOW).await;

    // Unreachable is not refused: the agent works on and the runner is who it was.
    up.store(false, Ordering::SeqCst);
    ask_again(&bench).await;
    rounds(&bench.desktop, 5).await;

    let status = bench.desktop.core().status();

    assert_eq!((status.online, status.runner.id.as_str()), (false, ID));
    assert_eq!(bench.thread(thread.id).await.state, ThreadState::Running);

    up.store(true, Ordering::SeqCst);
    ask_again(&bench).await;
    rounds(&bench.desktop, 2).await;
    assert!(bench.desktop.core().status().online);
    assert_eq!(bench.thread(thread.id).await.run_id, Some(run_id));
}

/// The desktop app is somebody's own: it says what kind of token this is instead of "Sign in first".
#[tokio::test(flavor = "multi_thread")]
async fn it_connects_no_persons_app() {
    let hub = hub_with(true).await;
    let app = open("signed-desktop");
    let url = hub.url.clone();
    let refused = app.desktop.run(move |core| core.connect(&url, CREDENTIAL)).await.unwrap_err().to_string();

    assert!(refused.contains("the credential of a shared runner") && refused.contains("Settings → API tokens"), "{refused}");
    assert!(!refused.contains(CREDENTIAL));
    assert_eq!(hub.state().requests, 0, "it is not sent anywhere");

    // Put into the environment of an app that is already connected to a server.
    hub.state().token = TOKEN.to_string();
    app.connect(&hub).await;

    let TempDir(path) = &app.data;
    let path = path.clone();
    let requests = hub.state().requests;
    let mut options = hub_desktop_core::OpenOptions::new(
        hub_desktop_core::config::Paths::under(&path),
        Arc::new(hub_desktop_core::secrets::MemoryKeychain::with_token(CREDENTIAL)),
    );

    options.github_cli = Some(false);

    let again = Desktop::open(options).unwrap();

    again.run(|core| Ok(core.reconnect())).await.unwrap();
    assert!(again.core().status().error.unwrap_or_default().contains("the credential of a shared runner"));
    assert_eq!(hub.state().requests, requests);
}
