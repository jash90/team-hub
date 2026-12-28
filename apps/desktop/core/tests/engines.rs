//! A helper per engine (docs/sidecar-protocol.md § Picking a helper): a run that names no
//! engine, or `claude-code`, runs on today's helper; a run for another engine runs on that
//! engine's helper for every turn; a run for an engine this runner has no helper for goes
//! back to the server with the reason and starts nothing.

mod support;

use std::collections::BTreeMap;

use hub_desktop_core::helpers::Helper;
use hub_desktop_core::model::{EventKind, SandboxState, ThreadState};
use hub_desktop_core::OpenOptions;
use serde_json::json;
use support::{fake_agent, git, open_with, repo, Bench, FakeHub, TempDir};

/// An engine no shell names a helper for (`TEAM_HUB_SIDECAR_<ENGINE>`): the runner reads the
/// whole environment, and a developer may well have `TEAM_HUB_SIDECAR_CODEX` set.
const UNHELPED: &str = "test-engine-without-a-helper";

/// The fake agent, started with arguments that say which engine's helper it stands for.
fn fake_as(engine: &str) -> (String, Vec<String>) {
    (fake_agent().0, vec!["--as".to_string(), engine.to_string()])
}

/// A runner whose default helper and engine helpers are the ones given, connected and mapped.
async fn runner(label: &str, default: (String, Vec<String>), engines: &[(&str, (String, Vec<String>))]) -> (Bench, FakeHub, support::Repo) {
    runner_with(label, default, engines, |_| {}).await
}

/// `runner`, with something of the options changed first.
async fn runner_with(
    label: &str,
    default: (String, Vec<String>),
    engines: &[(&str, (String, Vec<String>))],
    change: impl FnOnce(&mut OpenOptions),
) -> (Bench, FakeHub, support::Repo) {
    let hub = FakeHub::start().await;
    let engines: BTreeMap<String, Helper> = engines.iter().map(|(engine, helper)| (engine.to_string(), Helper::from(helper.clone()))).collect();
    let bench = open_with(TempDir::new(label), move |options| {
        options.helper = Some(default);
        options.engine_helpers = engines;
        change(options);
    });
    let repo = repo(label);

    bench.connect(&hub).await;
    bench.map(&repo).await;

    (bench, hub, repo)
}

/// What the web does when a person delegates an issue, with the engine the run is for.
fn delegate(hub: &FakeHub, instructions: &str, engine: Option<&str>) -> i64 {
    let id = hub.delegate("WEB-2", "custom", instructions);

    if let Some(engine) = engine {
        let mut state = hub.state();
        let index = state.runs.iter().position(|run| run["id"] == id).unwrap();

        state.runs[index]["engine"] = json!(engine);
    }

    id
}

/// The thread made for a run, once the runner has claimed it.
async fn thread_of(bench: &Bench, run_id: i64) -> i64 {
    bench.desktop.tick(true).await.unwrap();

    bench.desktop.run(move |core| core.threads()).await.unwrap().into_iter().find(|thread| thread.run_id == Some(run_id)).unwrap().id
}

async fn said(bench: &Bench, id: i64) -> Vec<String> {
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    detail.events.into_iter().filter(|event| event.kind == EventKind::Message).map(|event| event.text).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_names_no_engine_runs_on_the_default_helper() {
    let (bench, hub, _repo) = runner("engine-none", fake_as("default"), &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", None);
    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;

    // The start names no engine at all, exactly as before engines existed.
    assert!(said(&bench, id).await.contains(&"Engine: (none); arguments: --as default".to_string()), "{:?}", said(&bench, id).await);
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_names_claude_code_runs_on_the_same_default_helper() {
    let (bench, hub, _repo) = runner("engine-claude-code", fake_as("default"), &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", Some("claude-code"));
    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;

    assert!(said(&bench, id).await.contains(&"Engine: claude-code; arguments: --as default".to_string()), "{:?}", said(&bench, id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_for_another_engine_runs_on_that_engines_helper_for_every_turn() {
    // The default helper cannot even start: a turn that fell back to it would fail.
    let missing = ("/nonexistent/team-hub-claude-code-helper".to_string(), Vec::new());
    let (bench, hub, _repo) = runner("engine-codex", missing, &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", Some("codex"));
    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;

    assert!(said(&bench, id).await.contains(&"Engine: codex; arguments: --as codex".to_string()), "{:?}", said(&bench, id).await);

    // The turn after a question is started on the same engine's helper.
    let asking = delegate(&hub, "[fake:question]", Some("codex"));
    let id = thread_of(&bench, asking).await;

    bench.until_state(id, ThreadState::Waiting).await;
    hub.answer_on_web(asking, "Twenty.");

    let done = bench.until_state(id, ThreadState::Done).await;

    assert_eq!(done.state, ThreadState::Done);
    assert!(said(&bench, id).await.contains(&"Continuing. You said: Twenty.".to_string()), "{:?}", said(&bench, id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runner_announces_its_engines_and_a_claimed_run_starts_on_its_engine_with_its_provider_kept() {
    let (bench, hub, _repo) = runner("engine-announced", fake_as("default"), &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", Some("codex"));

    {
        let mut state = hub.state();
        let index = state.runs.iter().position(|run| run["id"] == run_id).unwrap();

        state.runs[index]["provider"] = json!("openai");
    }

    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;

    // The server offers it only runs for an engine it announced (docs/agent-runs.md): each one it
    // has a helper for, the default among them. Other TEAM_HUB_SIDECAR_<ENGINE> variables of the
    // shell may add more.
    let engines = hub.state().runners.last().expect("a heartbeat")["engines"].clone();
    let engines: Vec<&str> = engines.as_array().expect("engines").iter().filter_map(|engine| engine.as_str()).collect();

    assert!(engines.contains(&"claude-code") && engines.contains(&"codex"), "{engines:?}");
    // The start names the run's engine, and the thread keeps the provider for every turn.
    assert!(said(&bench, id).await.contains(&"Engine: codex; arguments: --as codex".to_string()), "{:?}", said(&bench, id).await);

    let kept: (Option<String>, Option<String>) = rusqlite::Connection::open(bench.data.path().join("state/desktop.db"))
        .unwrap()
        .query_row("SELECT engine, provider FROM thread WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();

    assert_eq!(kept, (Some("codex".to_string()), Some("openai".to_string())));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_for_an_engine_without_a_helper_goes_back_with_the_reason_and_starts_nothing() {
    let (bench, hub, _repo) = runner("engine-unknown", fake_as("default"), &[]).await;
    let run_id = delegate(&hub, "[fake:engine]", Some(UNHELPED));

    bench.desktop.tick(true).await.unwrap();

    let run = hub.run(run_id);
    let summary = run["run"]["summary"].as_str().unwrap_or_default();

    assert_eq!(run["run"]["state"], "failed");
    assert!(summary.contains("could not start this run"), "{summary}");
    assert!(summary.contains(&format!("no helper for the engine \"{UNHELPED}\"")), "{summary}");
    // Other TEAM_HUB_SIDECAR_<ENGINE> variables of the shell may add engines to the list.
    assert!(summary.contains("it has: ") && summary.contains("claude-code"), "{summary}");
    // Not quietly run with Claude Code instead.
    assert!(bench.desktop.run(|core| core.threads()).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_engine_lost_its_helper_fails_with_the_reason_instead_of_running_elsewhere() {
    let (bench, hub, _repo) = runner("engine-gone", fake_as("default"), &[(UNHELPED, fake_as(UNHELPED))]).await;
    let run_id = delegate(&hub, "[fake:question]", Some(UNHELPED));
    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Waiting).await;

    // The same runner, restarted without a helper for that engine.
    let restarted = TempDir::new("engine-gone-restarted");

    std::fs::create_dir_all(restarted.path().join("state")).unwrap();

    for entry in std::fs::read_dir(bench.data.path().join("state")).unwrap().flatten() {
        std::fs::copy(entry.path(), restarted.path().join("state").join(entry.file_name())).unwrap();
    }

    bench.desktop.shutdown().await;

    let mut options = hub_desktop_core::OpenOptions::new(hub_desktop_core::config::Paths::under(restarted.path()), bench.keychain.clone());

    options.helper = Some(fake_as("default"));
    options.stop_grace = std::time::Duration::from_millis(400);
    options.sandbox = Some(hub_desktop_core::model::SandboxState::Unavailable);
    options.github_cli = Some(false);

    let reopened = hub_desktop_core::Desktop::open(options).unwrap();

    reopened.run(|core| Ok(core.reconnect())).await.unwrap();
    reopened.run(move |core| core.say_to_thread(id, Some("Twenty."))).await.unwrap();
    assert!(reopened.wait_idle(std::time::Duration::from_secs(10)).await);

    let detail = reopened.run(move |core| core.thread(id)).await.unwrap();
    let error = detail.events.iter().rev().find(|event| event.kind == EventKind::Error).map(|event| event.text.clone()).unwrap_or_default();

    assert_eq!(detail.thread.state, ThreadState::Failed);
    assert!(error.starts_with(&format!("This thread cannot start: this runner has no helper for the engine \"{UNHELPED}\"")), "{error}");
    // The default helper never ran a turn of it.
    assert!(!detail.events.iter().any(|event| event.text.starts_with("Continuing.")));
}

/// Said more to after its run ended, a thread gets a new run on the server, and that run is for the
/// thread's own engine and provider (TEAM-113): the thread goes on with Codex, so the server must
/// not take the new run for Claude Code.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_codex_thread_told_more_gets_a_new_run_for_codex_with_its_provider() {
    let (bench, hub, _repo) = runner("engine-follow-up", fake_as("default"), &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", Some("codex"));

    {
        let mut state = hub.state();
        let index = state.runs.iter().position(|run| run["id"] == run_id).unwrap();

        state.runs[index]["provider"] = json!("openai");
    }

    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;
    bench.desktop.tick(true).await.unwrap();
    bench.desktop.run(move |core| core.say_to_thread(id, Some("Also the footer."))).await.unwrap();

    let created: Vec<serde_json::Value> =
        hub.state().writes.iter().filter(|(method, path, _)| method == "POST" && path == "/issues/WEB-2/runs").map(|(_, _, body)| body.clone()).collect();

    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!((&created[0]["engine"], &created[0]["provider"]), (&json!("codex"), &json!("openai")), "{}", created[0]);
    assert_eq!(created[0]["instructions"], "Also the footer.");

    let second = bench.until(id, "the next turn", |thread| thread.state == ThreadState::Done && thread.run_id != Some(run_id)).await;

    assert!(said(&bench, id).await.iter().filter(|line| line.as_str() == "Engine: codex; arguments: --as codex").count() >= 1);
    assert_ne!(second.run_id, Some(run_id));
}

/// A thread of the default engine names none on its new run, as before engines existed.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_thread_of_the_default_engine_told_more_names_no_engine_on_its_new_run() {
    let (bench, hub, _repo) = runner("engine-follow-up-default", fake_as("default"), &[("codex", fake_as("codex"))]).await;
    let run_id = delegate(&hub, "[fake:engine]", None);
    let id = thread_of(&bench, run_id).await;

    bench.until_state(id, ThreadState::Done).await;
    bench.desktop.tick(true).await.unwrap();
    bench.desktop.run(move |core| core.say_to_thread(id, Some("Also the footer."))).await.unwrap();

    let created: Vec<serde_json::Value> =
        hub.state().writes.iter().filter(|(method, path, _)| method == "POST" && path == "/issues/WEB-2/runs").map(|(_, _, body)| body.clone()).collect();

    assert_eq!(created.len(), 1, "{created:?}");
    assert!(created[0].get("engine").is_none() && created[0].get("provider").is_none(), "{}", created[0]);
}

/// TEAM-228: Ubuntu 24.04 lets bubblewrap make its namespaces and Claude Code's sandbox none within
/// them. Claude Code then works without a shell and commits through the runner; Codex, which needs
/// only the first, keeps its confined shell.
#[tokio::test(flavor = "multi_thread")]
async fn where_only_claude_codes_sandbox_does_not_start_its_threads_commit_through_the_runner_and_codex_keeps_its_shell() {
    let refused = |options: &mut OpenOptions| {
        options.sandbox = Some(SandboxState::Available);
        options.claude_code_sandbox = Some(SandboxState::Unavailable);
    };
    let (bench, hub, repo) = runner_with("engine-sandbox", fake_as("default"), &[("codex", fake_as("codex"))], refused).await;

    for (setting, value) in [("commit.gpgsign", "false"), ("user.name", "Ada"), ("user.email", "ada@example.invalid")] {
        git(&repo.clone, &["config", setting, value]);
    }

    let line = |lines: Vec<String>, start: &str| lines.into_iter().find(|line| line.starts_with(start)).unwrap_or_default();

    for engine in [None, Some("claude-code")] {
        let id = thread_of(&bench, delegate(&hub, "[fake:permissions]", engine)).await;

        bench.until_state(id, ThreadState::Done).await;
        assert!(!line(said(&bench, id).await, "Allowed: ").contains("Bash"), "{engine:?}");
        assert_eq!(line(said(&bench, id).await, "Closed to the shell: "), "Closed to the shell: no sandbox");

        let events = bench.desktop.run(move |core| core.thread(id)).await.unwrap().events;
        let why = "Claude Code's sandbox does not start on this system, so this thread works without a shell.";

        assert!(events.iter().any(|event| event.kind == EventKind::Status && event.text == why), "{events:?}");
    }

    let committing = thread_of(&bench, delegate(&hub, "[fake:no-shell]", None)).await;

    bench.until_state(committing, ThreadState::Done).await;

    let committed = line(said(&bench, committing).await, "commit_changes offered: ");

    assert!(committed.starts_with("commit_changes offered: true; answer: Committed"), "{committed}");

    let codex = thread_of(&bench, delegate(&hub, "[fake:permissions]", Some("codex"))).await;

    bench.until_state(codex, ThreadState::Done).await;
    assert!(line(said(&bench, codex).await, "Allowed: ").ends_with(" | Bash"));
    assert_ne!(line(said(&bench, codex).await, "Closed to the shell: "), "Closed to the shell: no sandbox");

    let status = bench.desktop.core().status();

    assert_eq!((status.sandbox, status.claude_code_sandbox), (SandboxState::Available, SandboxState::Unavailable));
}
