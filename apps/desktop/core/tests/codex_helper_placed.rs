//! Codex on an installed desktop app whose agent runtime is fetched after the app opened
//! (TEAM-117): the Codex helper (`codex-main.ts`) is placed beside the agent helper's script only
//! when the fetch ends. The app then looks for Codex again, offers Codex and Codex (ChatGPT)
//! without a restart, and announces them on its next heartbeat. Until then, and wherever Codex
//! cannot run, Settings → Codex is told why.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use hub_desktop_core::helpers::CODEX_CLI_VERSION;
use hub_desktop_core::model::{AppEvent, CodexSignInView, CodexUnavailable, SandboxState};
use support::{fake_agent, open_with, repo, Bench, FakeHub, TempDir};

const SIGN_IN: &str = r#"{"tokens":{"id_token":"h.p.s","access_token":"chatgpt-access-0001","refresh_token":"chatgpt-refresh-0001","account_id":"acct-1"},"last_refresh":"2026-12-01T10:00:00Z"}"#;

/// A stand-in for the Codex CLI: `--version` says `version` (or fails when it is none), and
/// `login` signs in at once, the way `codex login` does it.
fn fake_cli(folder: &Path, version: Option<&str>) -> PathBuf {
    let cli = folder.join("codex");
    let answer = match version {
        Some(version) => format!("echo 'codex-cli {version}'; exit 0"),
        None => "exit 3".to_string(),
    };

    std::fs::write(
        &cli,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then {answer}; fi\n[ \"$1\" = login ] || exit 2\necho 'https://auth.openai.com/oauth/authorize?x=1'\nprintf '%s' '{SIGN_IN}' > \"$CODEX_HOME/auth.json\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    cli
}

/// What an installed app has: the agent helper's script in the runtime's helper folder, which
/// gets `codex-main.ts` beside it when the runtime is placed, and no Codex helper anywhere else
/// (a packaged sidecar script without one, so the source tree this test was built from is not
/// looked in).
struct Installed {
    tools: TempDir,
    helper_folder: PathBuf,
}

impl Installed {
    fn new(label: &str, placed: bool) -> Self {
        let tools = TempDir::new(&format!("{label}-tools"));
        let helper_folder = tools.path().join("agent-runtime/1/helper-1");
        let packaged = tools.path().join("resources/sidecar/src");

        std::fs::create_dir_all(&helper_folder).unwrap();
        std::fs::create_dir_all(&packaged).unwrap();
        std::fs::write(helper_folder.join("main.ts"), "").unwrap();
        std::fs::write(packaged.join("main.ts"), "").unwrap();

        let installed = Self { tools, helper_folder };

        if placed {
            installed.place_codex_helper();
        }

        installed
    }

    fn place_codex_helper(&self) {
        std::fs::write(self.helper_folder.join("codex-main.ts"), "").unwrap();
    }

    fn open(&self, label: &str, sandbox: SandboxState, cli: Option<PathBuf>) -> Bench {
        self.open_fetching(label, sandbox, cli, true)
    }

    /// `fetches`: whether the window's shell fetches the agent runtime (an installed app), or
    /// the helper comes from `TEAM_HUB_SIDECAR` or the source tree.
    fn open_fetching(&self, label: &str, sandbox: SandboxState, cli: Option<PathBuf>, fetches: bool) -> Bench {
        let script = self.helper_folder.join("main.ts").to_string_lossy().into_owned();
        let packaged = self.tools.path().join("resources/sidecar/src/main.ts");

        open_with(TempDir::new(label), move |options| {
            options.helper = Some((fake_agent().0, vec![script]));
            options.sidecar_script = Some(packaged);
            options.sandbox = Some(sandbox);
            options.codex_cli = cli;
            options.fetches_agent_runtime = fetches;
        })
    }
}

/// The engines of the runner's last heartbeat.
async fn announced(bench: &Bench, hub: &FakeHub) -> Vec<String> {
    bench.desktop.tick(true).await.unwrap();

    let engines = hub.state().runners.last().expect("a heartbeat")["engines"].clone();

    engines.as_array().expect("engines").iter().filter_map(|engine| engine.as_str().map(String::from)).collect()
}

async fn status(bench: &Bench) -> CodexSignInView {
    bench.desktop.run(|core| Ok(core.codex_sign_in())).await.unwrap()
}

/// Whether the core told the window that what Settings → Codex shows has changed.
fn told_codex_changed(bench: &mut Bench) -> bool {
    let mut told = false;

    while let Ok(event) = bench.events.try_recv() {
        told |= matches!(event, AppEvent::DataChanged { ref scope, .. } if scope == "codex");
    }

    told
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_is_offered_and_announced_once_its_helper_is_placed_without_reopening_the_app() {
    let hub = FakeHub::start().await;
    let installed = Installed::new("codex-placed", false);
    let cli = fake_cli(installed.tools.path(), Some(CODEX_CLI_VERSION));
    let mut bench = installed.open("codex-placed", SandboxState::Available, Some(cli));

    bench.connect(&hub).await;
    bench.map(&repo("codex-placed")).await;

    // Opened before the runtime's helper folder was placed: no Codex, and Settings says why.
    let before = announced(&bench, &hub).await;
    let view = status(&bench).await;

    assert!(!before.contains(&"codex".to_string()) && !before.contains(&"codex-login".to_string()), "{before:?}");
    assert!(!view.available, "{view:?}");
    assert_eq!(view.unavailable, Some(CodexUnavailable::NoHelper), "{view:?}");
    assert!(bench.desktop.run(|core| core.codex_sign_in_start()).await.is_err());

    // While the runtime is fetched, Codex is said to come with it.
    bench.desktop.run(|core| Ok(core.agent_runtime_fetching())).await.unwrap();

    assert_eq!(status(&bench).await.unavailable, Some(CodexUnavailable::RuntimePending));

    // The fetch placed the helper folder, with the Codex helper in it.
    installed.place_codex_helper();
    told_codex_changed(&mut bench);

    assert!(bench.desktop.run(|core| Ok(core.agent_runtime_settled())).await.unwrap());
    assert!(told_codex_changed(&mut bench), "the window is told to read the Codex status again");

    let view = status(&bench).await;

    assert!(view.available && view.unavailable.is_none(), "{view:?}");

    let after = announced(&bench, &hub).await;

    assert!(after.contains(&"codex".to_string()) && !after.contains(&"codex-login".to_string()), "{after:?}");

    // Codex (ChatGPT): the person can sign in now, and the runner then announces it.
    let started = bench.desktop.run(|core| core.codex_sign_in_start()).await.unwrap();
    let done = bench.desktop.run(|core| core.codex_sign_in_wait()).await.unwrap();

    assert!(started.available && done.signed_in, "{started:?} {done:?}");
    assert!(announced(&bench, &hub).await.contains(&"codex-login".to_string()));

    // Looking again changes nothing.
    assert!(bench.desktop.run(|core| Ok(core.agent_runtime_settled())).await.unwrap());

    let again = announced(&bench, &hub).await;

    assert_eq!(again.iter().filter(|engine| engine.starts_with("codex")).count(), 2, "{again:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_that_placed_no_codex_helper_offers_no_codex_and_says_the_helper_is_missing() {
    let hub = FakeHub::start().await;
    let installed = Installed::new("codex-not-placed", false);
    let cli = fake_cli(installed.tools.path(), Some(CODEX_CLI_VERSION));
    let bench = installed.open("codex-not-placed", SandboxState::Available, Some(cli));

    bench.connect(&hub).await;
    bench.map(&repo("codex-not-placed")).await;
    bench.desktop.run(|core| Ok(core.agent_runtime_fetching())).await.unwrap();

    assert!(!bench.desktop.run(|core| Ok(core.agent_runtime_settled())).await.unwrap());
    assert_eq!(status(&bench).await.unavailable, Some(CodexUnavailable::NoHelper));
    assert!(!announced(&bench, &hub).await.contains(&"codex".to_string()));
}

/// An app that fetches no agent runtime (`TEAM_HUB_SIDECAR`, or the source tree) has no tray item
/// to download one: Settings does not point the person to it.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_fetched_runtime_a_missing_codex_helper_is_not_blamed_on_the_runtime() {
    let installed = Installed::new("codex-no-fetch", false);
    let cli = fake_cli(installed.tools.path(), Some(CODEX_CLI_VERSION));
    let bench = installed.open_fetching("codex-no-fetch", SandboxState::Available, Some(cli), false);

    assert_eq!(status(&bench).await.unavailable, Some(CodexUnavailable::NoHelperBesideScript));
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_is_told_the_real_reason_codex_cannot_run() {
    let reason = |installed: &Installed, label: &str, sandbox: SandboxState, cli: Option<PathBuf>| {
        let bench = installed.open(label, sandbox, cli);
        let view = bench.desktop.core().codex_sign_in();

        assert!(!view.available, "{label}: {view:?}");
        view
    };

    let installed = Installed::new("codex-reasons", true);
    let pinned = fake_cli(installed.tools.path(), Some(CODEX_CLI_VERSION));

    // No sandbox: the first reason, whatever else is here.
    assert_eq!(reason(&installed, "codex-no-sandbox", SandboxState::Unavailable, Some(pinned.clone())).unavailable, Some(CodexUnavailable::NoSandbox));

    // No CLI: none named, and none on PATH (the variable names a file that is not there).
    std::env::set_var("TEAM_HUB_CODEX_CLI", installed.tools.path().join("not-here/codex"));
    assert_eq!(reason(&installed, "codex-no-cli", SandboxState::Available, None).unavailable, Some(CodexUnavailable::NoCli));

    // Another version: which one, and of which CLI.
    let numbers: Vec<u64> = CODEX_CLI_VERSION.split('.').map(|part| part.parse().unwrap()).collect();
    let next_minor = format!("{}.{}.0", numbers[0], numbers[1] + 1);
    let other_folder = TempDir::new("codex-other-version-cli");
    let other = fake_cli(other_folder.path(), Some(&next_minor));
    let view = reason(&installed, "codex-other-version", SandboxState::Available, Some(other.clone()));

    assert_eq!(view.unavailable, Some(CodexUnavailable::OtherVersion), "{view:?}");
    assert_eq!(view.detail.as_deref(), Some(next_minor.as_str()));
    assert_eq!(view.cli.as_deref(), Some(other.to_string_lossy().as_ref()));
    assert_eq!(view.codex_version, CODEX_CLI_VERSION);

    // A CLI whose answer has no version number: no detail, and the window says so in its words.
    let unnumbered_folder = TempDir::new("codex-unnumbered-cli");
    let view = reason(&installed, "codex-unnumbered", SandboxState::Available, Some(fake_cli(unnumbered_folder.path(), Some("dev"))));

    assert_eq!(view.unavailable, Some(CodexUnavailable::OtherVersion), "{view:?}");
    assert_eq!(view.detail, None, "{view:?}");

    // A CLI that cannot say its version: what went wrong.
    let silent_folder = TempDir::new("codex-no-version-cli");
    let view = reason(&installed, "codex-no-version", SandboxState::Available, Some(fake_cli(silent_folder.path(), None)));

    assert_eq!(view.unavailable, Some(CodexUnavailable::NoVersion), "{view:?}");
    assert!(view.detail.as_deref().is_some_and(|detail| detail.contains("--version")), "{view:?}");
}
