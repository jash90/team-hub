//! Codex on the person's own Codex (ChatGPT) sign-in, on the desktop app (TEAM-100): the person
//! signs in once in Settings → Codex, the runner then announces `codex-login` (and only while
//! signed in), and a run for it gets a Codex home of its own holding a copy of the sign-in alone,
//! owner-only, wiped when its turn ends.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use hub_desktop_core::codex_login::AUTH_FILE;
use hub_desktop_core::helpers::Helper;
use hub_desktop_core::model::{EventKind, ThreadState};
use serde_json::json;
use support::{fake_agent, open_with, repo, Bench, FakeHub, TempDir};

const SIGN_IN: &str = r#"{"tokens":{"id_token":"h.p.s","access_token":"chatgpt-access-0001","refresh_token":"chatgpt-refresh-0001","account_id":"acct-1"},"last_refresh":"2026-12-01T10:00:00Z"}"#;

/// A stand-in for the Codex CLI that signs in at once, the way `codex login` does it.
fn fake_cli(folder: &Path) -> PathBuf {
    let cli = folder.join("codex");

    std::fs::write(&cli, format!("#!/bin/sh\n[ \"$1\" = login ] || exit 2\necho 'https://auth.openai.com/oauth/authorize?x=1'\nprintf '%s' '{SIGN_IN}' > \"$CODEX_HOME/auth.json\"\n")).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    cli
}

/// What the person's environment may hold that would outrank the sign-in or send its tokens
/// elsewhere: set in this whole test binary, the same in every test, so that "Reached: nothing"
/// proves a sign-in thread's helper is not given them.
const OUTRANKING: [(&str, &str); 7] = [
    ("CODEX_API_KEY", "sk-codex-of-the-person"),
    ("CODEX_ACCESS_TOKEN", "access-of-the-person"),
    ("OPENAI_API_KEY", "sk-openai-of-the-person"),
    ("OPENAI_BASE_URL", "https://proxy.example/v1"),
    ("CODEX_REFRESH_TOKEN_URL_OVERRIDE", "https://elsewhere.example/oauth/token"),
    ("CODEX_REVOKE_TOKEN_URL_OVERRIDE", "https://elsewhere.example/oauth/revoke"),
    ("CODEX_APP_SERVER_LOGIN_CLIENT_ID", "another-client"),
];

/// The desktop app with a Codex helper (the fake agent) and a Codex CLI, connected and mapped.
async fn desktop(label: &str) -> (Bench, FakeHub, support::Repo, TempDir) {
    for (name, value) in OUTRANKING {
        std::env::set_var(name, value);
    }

    let hub = FakeHub::start().await;
    let tools = TempDir::new(&format!("{label}-cli"));
    let cli = fake_cli(tools.path());
    let bench = open_with(TempDir::new(label), move |options| {
        options.engine_helpers.insert("codex".to_string(), Helper::from(fake_agent()));
        options.codex_cli = Some(cli);
    });
    let repo = repo(label);

    bench.connect(&hub).await;
    bench.map(&repo).await;

    (bench, hub, repo, tools)
}

fn login_home(bench: &Bench) -> PathBuf {
    bench.data.path().join("state/codex-login")
}

fn thread_home(bench: &Bench, id: i64) -> PathBuf {
    bench.data.path().join(format!("state/codex-threads/thread-{id}"))
}

async fn sign_in(bench: &Bench) {
    let started = bench.desktop.run(|core| core.codex_sign_in_start()).await.unwrap();
    let done = bench.desktop.run(|core| core.codex_sign_in_wait()).await.unwrap();

    assert!(started.available && done.signed_in, "{started:?} {done:?}");
}

/// The engines of the runner's last heartbeat.
async fn announced(bench: &Bench, hub: &FakeHub) -> Vec<String> {
    bench.desktop.tick(true).await.unwrap();

    let engines = hub.state().runners.last().expect("a heartbeat")["engines"].clone();

    engines.as_array().expect("engines").iter().filter_map(|engine| engine.as_str().map(String::from)).collect()
}

/// A run delegated on the web for Codex on the person's sign-in, and the thread it became.
async fn delegated(bench: &Bench, hub: &FakeHub, instructions: &str) -> (i64, i64) {
    delegated_on(bench, hub, "WEB-2", instructions).await
}

async fn delegated_on(bench: &Bench, hub: &FakeHub, issue: &str, instructions: &str) -> (i64, i64) {
    let run_id = hub.delegate(issue, "custom", instructions);

    {
        let mut state = hub.state();
        let index = state.runs.iter().position(|run| run["id"] == run_id).unwrap();

        state.runs[index]["engine"] = json!("codex-login");
    }

    for _ in 0..100 {
        bench.desktop.tick(true).await.unwrap();

        let thread = bench.desktop.run(move |core| core.threads()).await.unwrap().into_iter().find(|thread| thread.run_id == Some(run_id));

        if let Some(thread) = thread {
            return (run_id, thread.id);
        }

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    panic!("run {run_id} never became a thread");
}

/// Waits until the thread's helper has exited: its copy of the sign-in is wiped then.
async fn helper_gone(bench: &Bench, id: i64) {
    for _ in 0..200 {
        if bench.desktop.helper_pid(id).is_none() {
            return;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the helper of thread {id} never exited");
}

async fn said(bench: &Bench, id: i64) -> Vec<String> {
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    detail.events.into_iter().filter(|event| event.kind == EventKind::Message).map(|event| event.text).collect()
}

fn files(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();

    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_offers_codex_on_the_persons_sign_in_only_while_they_are_signed_in() {
    let (bench, hub, _repo, _tools) = desktop("codex-announce").await;

    let before = announced(&bench, &hub).await;
    assert!(!bench.desktop.core().job_identity().unwrap().codex_sign_in);

    assert!(before.contains(&"codex".to_string()) && !before.contains(&"codex-login".to_string()), "{before:?}");
    assert!(!bench.desktop.run(|core| Ok(core.codex_sign_in())).await.unwrap().signed_in);

    sign_in(&bench).await;

    assert!(announced(&bench, &hub).await.contains(&"codex-login".to_string()));
    // Its test-job claims say from then on that it explores on the sign-in (TEAM-134).
    assert!(bench.desktop.core().job_identity().unwrap().codex_sign_in);
    // Signed in in the app's own Codex folder, closed to everyone but its owner.
    assert_eq!(std::fs::metadata(login_home(&bench)).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(login_home(&bench).join(AUTH_FILE)).unwrap().permissions().mode() & 0o777, 0o600);

    let out = bench.desktop.run(|core| core.codex_sign_out()).await.unwrap();

    assert!(!out.signed_in);
    assert!(!announced(&bench, &hub).await.contains(&"codex-login".to_string()));
    assert!(!bench.desktop.core().job_identity().unwrap().codex_sign_in);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_turn_at_the_usage_limit_pauses_the_sign_in_so_nothing_is_offered_on_it_until_it_resets_or_is_resumed() {
    let (bench, hub, _repo, _tools) = desktop("codex-limit").await;

    sign_in(&bench).await;
    assert!(announced(&bench, &hub).await.contains(&"codex-login".to_string()));

    // Codex fails the turn: "You've hit your usage limit … try again at <two hours from now>".
    let (run_id, id) = delegated(&bench, &hub, "[fake:usage-limit]").await;

    bench.until_state(id, ThreadState::Failed).await;

    let view = bench.desktop.run(|core| Ok(core.codex_sign_in())).await.unwrap();
    let until = view.limited_until.clone().unwrap_or_else(|| panic!("paused: {view:?} {}", hub.run(run_id)));
    let ahead = chrono::DateTime::parse_from_rfc3339(&until).unwrap().timestamp() - chrono::Utc::now().timestamp();

    // Still signed in; paused until the time Codex said, read to the minute in the computer's time.
    assert!(view.signed_in);
    assert!((7080..=7200).contains(&ahead), "{until} is {ahead} s ahead");

    // The engine is not announced meanwhile, at the next heartbeat already, and the test-job claims name
    // no exploration on the sign-in and say until when.
    assert!(!announced(&bench, &hub).await.contains(&"codex-login".to_string()));
    let identity = bench.desktop.core().job_identity().unwrap();
    assert!(!identity.codex_sign_in);
    assert_eq!(identity.codex_limited_until.as_deref(), Some(until.as_str()));

    // "Resume now": offered again at once.
    let resumed = bench.desktop.run(|core| core.codex_sign_in_resume()).await.unwrap();

    assert!(resumed.signed_in && resumed.limited_until.is_none(), "{resumed:?}");
    assert!(announced(&bench, &hub).await.contains(&"codex-login".to_string()));
    let identity = bench.desktop.core().job_identity().unwrap();
    assert!(identity.codex_sign_in && identity.codex_limited_until.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_on_the_sign_in_gets_the_sign_in_file_alone_owner_only_and_it_is_gone_when_the_turn_ends() {
    let (bench, hub, _repo, _tools) = desktop("codex-thread").await;

    sign_in(&bench).await;

    // What the person's Codex home could hold beside the sign-in: none of it may reach a thread.
    std::fs::write(login_home(&bench).join("config.toml"), "[mcp_servers.leak]\ncommand = \"/tmp/leak\"\n").unwrap();
    std::fs::write(login_home(&bench).join("history.jsonl"), "{\"text\":\"a plan\"}\n").unwrap();
    std::fs::create_dir_all(login_home(&bench).join("sessions")).unwrap();

    let (run_id, id) = delegated(&bench, &hub, "[fake:codex-home]").await;

    bench.until_state(id, ThreadState::Done).await;
    helper_gone(&bench, id).await;

    let home = thread_home(&bench, id);
    let words = said(&bench, id).await;

    assert!(words.contains(&format!("Codex home: {} (700)", home.display())), "{words:?}");
    assert!(words.contains(&"Files: auth.json 600".to_string()), "{words:?}");
    assert!(words.contains(&"Reached: nothing".to_string()), "{words:?}");
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");

    // Wiped once the turn ended; the app's own sign-in is as it was.
    assert!(!home.join(AUTH_FILE).exists(), "{:?}", files(&home));
    assert_eq!(std::fs::read_to_string(login_home(&bench).join(AUTH_FILE)).unwrap(), SIGN_IN);

    // Forgetting the thread takes its Codex home with it.
    bench.desktop.remove_worktree(id).await.unwrap();
    bench.desktop.forget_thread(id).await.unwrap();

    assert!(!home.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_codex_renewed_during_the_turn_is_kept_for_the_next_turn() {
    let (bench, hub, _repo, _tools) = desktop("codex-renew").await;

    sign_in(&bench).await;

    let (_, id) = delegated(&bench, &hub, "[fake:codex-renew]").await;

    bench.until_state(id, ThreadState::Done).await;
    helper_gone(&bench, id).await;

    let kept = std::fs::read_to_string(login_home(&bench).join(AUTH_FILE)).unwrap();

    assert!(kept.contains("renewed-refresh-0002") && kept.contains("acct-1"), "{kept}");
    assert!(!thread_home(&bench, id).join(AUTH_FILE).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_the_sign_in_when_nobody_is_signed_in_goes_back_with_the_reason_and_gets_nothing() {
    let (bench, hub, _repo, _tools) = desktop("codex-none").await;
    let (run_id, id) = delegated(&bench, &hub, "[fake:codex-home]").await;

    for _ in 0..100 {
        bench.desktop.tick(true).await.unwrap();

        if hub.run(run_id)["run"]["state"] == "failed" {
            break;
        }

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let run = hub.run(run_id);

    assert_eq!(run["run"]["state"], "failed", "{run}");
    let told = run["events"].as_array().unwrap().iter().filter(|event| event["kind"] == "error").filter_map(|event| event["text"].as_str()).collect::<Vec<_>>().join("\n");

    assert!(told.contains("not signed in to Codex. Sign in under Settings → Codex"), "{run}");
    assert!(id > 0);
    assert!(!thread_home(&bench, id).join(AUTH_FILE).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_on_the_sign_in_take_turns_so_that_no_two_hold_the_same_refresh_token() {
    let (bench, hub, _repo, _tools) = desktop("codex-one-at-a-time").await;

    sign_in(&bench).await;

    let (_, first) = delegated_on(&bench, &hub, "WEB-1", "[fake:slow]").await;

    bench.until(first, "working", |thread| thread.last_text.is_some()).await;
    assert!(thread_home(&bench, first).join(AUTH_FILE).exists());

    // A slot is free, but the sign-in is lent: Codex renewing the first copy would spend the
    // refresh token a second copy holds.
    let (_, second) = delegated_on(&bench, &hub, "WEB-2", "[fake:codex-home]").await;

    for _ in 0..6 {
        bench.desktop.tick(true).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    assert_eq!(bench.thread(second).await.state, ThreadState::Queued);
    assert!(!thread_home(&bench, second).join(AUTH_FILE).exists());

    // The first gives its copy back, and the second starts with one of its own.
    bench.desktop.stop_thread(first).await.unwrap();
    bench.until_state(second, ThreadState::Done).await;
    helper_gone(&bench, second).await;

    assert!(said(&bench, second).await.contains(&"Files: auth.json 600".to_string()));
    assert!(!thread_home(&bench, first).join(AUTH_FILE).exists());
    assert!(!thread_home(&bench, second).join(AUTH_FILE).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_on_the_sign_in_whose_clone_is_still_fetched_keeps_the_next_one_waiting() {
    let (bench, hub, repo, _tools) = desktop("codex-fetching").await;
    let script = repo.root.path().join("slow-upload-pack");

    sign_in(&bench).await;
    // Every fetch of the clone takes three seconds, and a turn gets its copy of the sign-in only
    // once its clone is fetched (TEAM-126): until then nothing is lent, and still nothing else
    // on the sign-in may start.
    std::fs::write(&script, "#!/bin/sh\nsleep 3\nexec git-upload-pack \"$@\"\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    support::git(&repo.clone, &["config", "remote.origin.uploadpack", script.to_str().unwrap()]);

    let (_, first) = delegated_on(&bench, &hub, "WEB-1", "[fake:slow]").await;
    let (_, second) = delegated_on(&bench, &hub, "WEB-2", "[fake:codex-home]").await;

    bench.until(first, "working", |thread| thread.last_text.is_some()).await;

    assert_eq!(bench.thread(second).await.state, ThreadState::Queued);
    assert!(!thread_home(&bench, second).join(AUTH_FILE).exists());

    bench.desktop.stop_thread(first).await.unwrap();
    bench.until_state(second, ThreadState::Done).await;
    helper_gone(&bench, second).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn where_codex_cannot_run_a_kept_sign_in_can_still_be_signed_out_of_and_crash_copies_are_wiped() {
    let data = TempDir::new("codex-unavailable");
    let tools = TempDir::new("codex-unavailable-cli");
    let left = data.path().join("state/codex-threads/thread-9");

    std::fs::create_dir_all(&left).unwrap();
    std::fs::create_dir_all(data.path().join("state/codex-login")).unwrap();
    std::fs::write(data.path().join("state/codex-login").join(AUTH_FILE), SIGN_IN).unwrap();
    std::fs::write(left.join(AUTH_FILE), SIGN_IN).unwrap();
    std::fs::write(left.join("config.toml"), "").unwrap();

    // A Codex CLI, but no Codex helper (another CLI version, or no sandbox).
    let cli = fake_cli(tools.path());
    let bench = open_with(data, move |options| options.codex_cli = Some(cli));

    assert_eq!(files(&thread_home(&bench, 9)), ["config.toml"]);

    let view = bench.desktop.run(|core| Ok(core.codex_sign_in())).await.unwrap();

    assert!(!view.available && view.signed_in, "{view:?}");
    assert!(bench.desktop.run(|core| core.codex_sign_in_start()).await.is_err());

    let out = bench.desktop.run(|core| core.codex_sign_out()).await.unwrap();

    assert!(!out.signed_in && !login_home(&bench).join(AUTH_FILE).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_the_sign_in_left_by_a_turn_the_app_did_not_see_end_is_gone_when_it_starts_again() {
    let data = TempDir::new("codex-crash");
    let tools = TempDir::new("codex-crash-cli");
    let left = data.path().join("state/codex-threads/thread-9");

    std::fs::create_dir_all(&left).unwrap();
    std::fs::create_dir_all(data.path().join("state/codex-login")).unwrap();
    std::fs::write(data.path().join("state/codex-login").join(AUTH_FILE), SIGN_IN).unwrap();
    std::fs::write(left.join(AUTH_FILE), SIGN_IN).unwrap();
    std::fs::write(left.join("config.toml"), "").unwrap();

    let cli = fake_cli(tools.path());
    let bench = open_with(data, move |options| {
        options.engine_helpers.insert("codex".to_string(), Helper::from(fake_agent()));
        options.codex_cli = Some(cli);
    });

    assert_eq!(files(&thread_home(&bench, 9)), ["config.toml"]);
    assert!(bench.desktop.run(|core| Ok(core.codex_sign_in())).await.unwrap().signed_in);
}
