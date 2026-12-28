//! `hub-runner` as a process, the way a container runs it: configured by its environment
//! alone, up while half-configured, gone within seconds of SIGTERM, and back where it was.
#![cfg(unix)]

mod support;

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// What only the Linux-only check of the process's memory looks for.
#[cfg(target_os = "linux")]
use support::cloud::MODEL_KEY;
use support::cloud::{github, runner_variables, GITHUB_TOKEN};
#[cfg(target_os = "linux")]
use support::TOKEN;
use support::{group_alive, write_program, FakeHub, TempDir};

struct Runner {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

fn start(variables: &[(String, String)]) -> Runner {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hub-runner"))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .envs(variables.iter().map(|(name, value)| (name.as_str(), value.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let (output, kept) = (child.stdout.take().unwrap(), Arc::clone(&lines));

    std::thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).for_each(|line| kept.lock().unwrap().push(line)));

    Runner { child, lines }
}

impl Runner {
    fn said(&self, text: &str) -> bool {
        self.lines.lock().unwrap().iter().any(|line| line.contains(text))
    }

    /// Sends SIGTERM and waits; how long the process took to leave, and its exit code.
    fn terminate(mut self) -> (Duration, Option<i32>) {
        let asked = Instant::now();

        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }

        while self.child.try_wait().unwrap().is_none() {
            assert!(asked.elapsed() < Duration::from_secs(20), "the runner ignores SIGTERM: {:#?}", self.lines.lock().unwrap());
            std::thread::sleep(Duration::from_millis(50));
        }

        (asked.elapsed(), self.child.wait().unwrap().code())
    }
}

async fn eventually(what: &str, runner: &Runner, holds: impl Fn() -> bool) {
    for _ in 0..600 {
        if holds() {
            return;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("never: {what}\n{:#?}", runner.lines.lock().unwrap());
}

/// The keeper of a turn is `hub-runner` itself, executed again (`process_tree`, TEAM-98): the
/// entry that makes it one runs before `main`, and is in the binary. Given the keeper's variable
/// without being a keeper the core executed, the runner leaves at once instead of starting up.
#[cfg(target_os = "linux")]
#[test]
fn the_runner_binary_holds_the_keepers_entry() {
    let mut runner = start(&[("TEAM_HUB_KEEPER".to_string(), "1 1 0".to_string())]);
    let asked = Instant::now();

    while runner.child.try_wait().unwrap().is_none() {
        if asked.elapsed() > Duration::from_secs(5) {
            let _ = runner.child.kill();

            panic!("the runner started up as itself: {:#?}", runner.lines.lock().unwrap());
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(runner.child.wait().unwrap().code(), Some(1));
    assert!(runner.lines.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_configured_runner_stays_up_says_what_is_missing_and_leaves_when_asked() {
    let runner =
        start(&[
            ("TEAM_HUB_URL".to_string(), "https://hub.example.com".to_string()),
            ("RUNNER_MAX_RUNNING".to_string(), "lots".to_string()),
            ("RUNNER_ENGINES".to_string(), "claude-code,gemini".to_string()),
        ]);

    eventually("the runner says what is missing", &runner, || runner.said("Not configured: set TEAM_HUB_TOKEN.")).await;
    assert!(runner.said("RUNNER_MAX_RUNNING is a number between 1 and 16"));
    // A name RUNNER_ENGINES has no engine for is refused at start, and the log says so.
    assert!(runner.said("RUNNER_ENGINES names engines a runner does not have (gemini)"));

    let nothing = start(&[]);

    eventually("both are named", &nothing, || nothing.said("Not configured: set TEAM_HUB_URL and TEAM_HUB_TOKEN.")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut nothing = nothing;

    assert!(nothing.child.try_wait().unwrap().is_none(), "it stays up instead of crash-looping");

    let (took, code) = nothing.terminate();

    assert!(took < Duration::from_secs(2) && code == Some(0), "{took:?} {code:?}");
    runner.terminate();
}

/// A platform may take a container back before it has connected: the stop counts from the start on.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_told_to_stop_while_it_starts_leaves_at_once() {
    // A server that takes the connection and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let data = TempDir::new("binary-silent");
    let runner = start(&[
        ("TEAM_HUB_URL".to_string(), format!("http://{}", silent.local_addr().unwrap())),
        ("TEAM_HUB_TOKEN".to_string(), "th_silent".to_string()),
        ("RUNNER_DATA_DIR".to_string(), data.path().display().to_string()),
    ]);
    let _asking = tokio::time::timeout(Duration::from_secs(20), silent.accept()).await.expect("it asks the server").unwrap();
    let (took, code) = runner.terminate();

    assert!(took < Duration::from_secs(5) && code == Some(0), "{took:?} {code:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runner_leaves_within_seconds_of_sigterm_keeps_its_run_and_continues_it_when_it_is_back() {
    let hub = FakeHub::start().await;
    let host = github("binary").await;
    let data = TempDir::new("binary");
    let mut variables = runner_variables(&hub, &host, data.path());

    variables.push(("TEAM_HUB_SIDECAR".to_string(), env!("CARGO_BIN_EXE_hub-fake-agent").to_string()));
    // Left over from before runners took git access from TeamHub: read by nothing, still taken out.
    variables.push(("GITHUB_TOKEN".to_string(), GITHUB_TOKEN.to_string()));
    variables.push(("RUNNER_NAME".to_string(), "Test container".to_string()));

    let runner = start(&variables);

    eventually("a heartbeat", &runner, || !hub.state().runners.is_empty()).await;
    let announced = hub.state().runners[0].clone();

    assert_eq!((&announced["interactive"], &announced["name"]), (&serde_json::json!(false), &serde_json::json!("Test container")));
    assert!(runner.said("Connected to") && runner.said("as Ada Nowak"));
    // A runner with an Anthropic key of its own announces Claude Code, and says so.
    eventually("the engines it announces", &runner, || runner.said("Engines announced: claude-code.")).await;

    // The secrets were read and are gone from what the kernel shows of the process's
    // environment: a process of the same user that looks there finds names without values.
    #[cfg(target_os = "linux")]
    {
        let shown = std::fs::read(format!("/proc/{}/environ", runner.child.id())).unwrap_or_default();
        let shown = String::from_utf8_lossy(&shown);

        for secret in [TOKEN, GITHUB_TOKEN, MODEL_KEY] {
            assert!(!shown.contains(secret), "{secret} is readable in /proc/<pid>/environ");
        }
    }

    // A run that takes long is being worked on when the platform replaces the container.
    let run_id = hub.delegate_in("WEB-1", "implement", "[fake:slow]", Some("acme/web"));

    eventually("the run is being worked on", &runner, || {
        hub.run(run_id)["events"].as_array().unwrap().iter().any(|event| event["text"] == "This will take a while.")
    })
    .await;

    // pgrep, not `ps --ppid`: that flag is GNU's, and macOS's ps has none like it.
    let children = Command::new("pgrep").args(["-P", &runner.child.id().to_string()]).output().unwrap();
    let helpers: Vec<u32> = String::from_utf8_lossy(&children.stdout).lines().filter_map(|pid| pid.trim().parse().ok()).collect();

    assert!(helpers.iter().any(|pid| group_alive(*pid)), "{helpers:?}");

    let (took, code) = runner.terminate();

    assert!(took < Duration::from_secs(10), "it took {took:?} to stop");
    assert_eq!(code, Some(0));
    assert!(helpers.iter().all(|pid| !group_alive(*pid)), "the helper and what it started are gone");
    // The server was not told the run is over: it is still this runner's.
    assert_eq!(hub.run(run_id)["run"]["state"], "running");
    assert_eq!(hub.run(run_id)["run"]["cancelRequested"], false);

    // The container comes back on the same volume and takes the thread up where it was.
    let runner = start(&variables);

    eventually("the run is finished by the runner that came back", &runner, || hub.run(run_id)["run"]["state"] == "succeeded").await;

    let events: Vec<String> =
        hub.run(run_id)["events"].as_array().unwrap().iter().map(|event| event["text"].as_str().unwrap_or_default().to_string()).collect();

    assert!(events.iter().any(|text| text == "Resumed."), "{events:#?}");
    assert!(events.iter().any(|text| text.starts_with("Continuing.")), "{events:#?}");
    assert_eq!(hub.state().runners.len(), 1, "the same runner id after the restart");

    let (took, _) = runner.terminate();

    assert!(took < Duration::from_secs(10));
}

/// A container of the published image (TEAM-222): the helper's source and lock file without the
/// Claude Agent SDK, and an npm that does what a test says.
struct Container {
    folder: TempDir,
    data: TempDir,
}

/// What a working npm leaves in the folder it is started in, as far as the runner looks.
const INSTALLS: &str = "for name in claude-agent-sdk claude-agent-sdk-linux-x64; do mkdir -p node_modules/@anthropic-ai/$name; done
echo '{}' > node_modules/@anthropic-ai/claude-agent-sdk/package.json
echo program > node_modules/@anthropic-ai/claude-agent-sdk-linux-x64/claude";

impl Container {
    fn new(label: &str) -> Self {
        let container = Self { folder: TempDir::new(&format!("{label}-image")), data: TempDir::new(label) };

        container.image("lock 1", "source 1");
        container
    }

    /// The image it is started from next: another one has another lock file or another source.
    fn image(&self, lock: &str, source: &str) {
        let sidecar = self.folder.path().join("app/sidecar");

        std::fs::create_dir_all(sidecar.join("src")).unwrap();
        std::fs::create_dir_all(self.folder.path().join("bin")).unwrap();
        std::fs::write(sidecar.join("package.json"), "{}").unwrap();
        std::fs::write(sidecar.join("package-lock.json"), lock).unwrap();
        std::fs::write(sidecar.join("src/main.ts"), source).unwrap();
    }

    /// `script` runs with `$OUT`, a folder for what the test wants to know, in the environment npm
    /// was given.
    fn npm(&self, script: &str) {
        write_program(&self.folder.path().join("bin/npm"), &format!("#!/bin/sh\nOUT='{}'\necho called >> \"$OUT/calls\"\n{script}\n", self.folder.path().display()));
    }

    fn calls(&self) -> usize {
        std::fs::read_to_string(self.folder.path().join("calls")).unwrap_or_default().lines().count()
    }

    /// Lets an npm go on that waits for it (`WAITS`).
    fn release(&self) {
        std::fs::write(self.folder.path().join("go"), "").unwrap();
    }

    fn runtime(&self) -> PathBuf {
        self.data.path().join("agent-runtime")
    }

    /// The folders in the runner's `agent-runtime`.
    fn runtimes(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.runtime()).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect()
    }

    /// The source of the helper that runs from the only runtime there is.
    fn placed_source(&self) -> String {
        let runtimes = self.runtimes();

        assert_eq!(runtimes.len(), 1, "{runtimes:?}");

        let helpers: Vec<PathBuf> = std::fs::read_dir(&runtimes[0])
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("helper-"))
            .collect();

        assert_eq!(helpers.len(), 1, "{helpers:?}");
        std::fs::read_to_string(helpers[0].join("main.ts")).unwrap()
    }

    fn start(&self, hub: &FakeHub, host: &support::cloud::GitHost, more: &[(&str, &str)]) -> Runner {
        let mut variables = runner_variables(hub, host, self.data.path());
        let path = format!("{}:{}", self.folder.path().join("bin").display(), std::env::var("PATH").unwrap());
        let helper = format!("{} {}", env!("CARGO_BIN_EXE_hub-fake-agent"), self.folder.path().join("app/sidecar/src/main.ts").display());

        variables.extend([("PATH".to_string(), path), ("TEAM_HUB_SIDECAR".to_string(), helper)]);
        variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));

        start(&variables)
    }
}

const WAITS: &str = "while [ ! -e \"$OUT/go\" ]; do sleep 0.05; done; rm \"$OUT/go\"";

fn announced(hub: &FakeHub) -> Vec<String> {
    let runners = hub.state().runners.clone();
    let engines = runners.first().and_then(|runner| runner["engines"].as_array().cloned()).unwrap_or_default();

    // A shared runner says the providers of each engine, any other the engine alone.
    engines.iter().map(|engine| engine["id"].as_str().or(engine.as_str()).unwrap().to_string()).collect()
}

/// The team's runner, with a Codex helper of its own so that no sandbox is needed.
const SHARED: [(&str, &str); 2] = [("RUNNER_SHARED", "1"), ("TEAM_HUB_SIDECAR_CODEX", env!("CARGO_BIN_EXE_hub-fake-agent"))];

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_without_claude_code_in_its_image_fetches_it_once_and_announces_it_then() {
    let hub = FakeHub::start().await;
    let host = github("fetch").await;
    let container = Container::new("fetch");

    // Its first start: Codex is announced at once, Claude Code only when all of it is there.
    container.npm(&format!("env > \"$OUT/environment\"\necho \"$@\" > \"$OUT/arguments\"\n{WAITS}\n{INSTALLS}"));

    let runner = container.start(&hub, &host, &SHARED);

    eventually("Codex alone is announced", &runner, || announced(&hub) == ["codex"]).await;
    assert!(runner.said("Claude Code is not announced: it is being fetched from the npm registry"));
    eventually("npm is called", &runner, || container.folder.path().join("arguments").exists()).await;
    container.release();
    eventually("Claude Code is announced too", &runner, || announced(&hub) == ["claude-code", "codex"]).await;
    assert!(runner.said("Claude Code is here after"));

    let arguments = std::fs::read_to_string(container.folder.path().join("arguments")).unwrap();
    let environment = std::fs::read_to_string(container.folder.path().join("environment")).unwrap();

    assert!(arguments.starts_with("ci ") && arguments.contains("--ignore-scripts"), "{arguments}");

    for secret in [support::TOKEN, support::cloud::MODEL_KEY] {
        assert!(!environment.contains(secret), "npm was given {secret}");
    }

    // A job's user can neither read nor change what the runner starts threads from.
    assert_eq!(std::fs::metadata(container.runtime()).unwrap().permissions().mode() & 0o777, 0o700);
    runner.terminate();

    // The next start, and a new image with the same dependencies, ask npm for nothing.
    container.npm("exit 1");

    for source in ["source 1", "source 2"] {
        container.image("lock 1", source);

        let runner = container.start(&hub, &host, &SHARED);

        eventually("both are announced at once", &runner, || runner.said("Engines announced: claude-code, codex.")).await;
        assert!(runner.said("nothing to download"));
        assert_eq!((container.calls(), container.placed_source()), (1, source.to_string()));
        runner.terminate();
    }

    // Other dependencies are fetched, and what they replace goes once they are there.
    let before = container.runtimes();

    container.npm(INSTALLS);
    container.image("lock 2", "source 3");

    let runner = container.start(&hub, &host, &SHARED);

    eventually("the new one is here", &runner, || runner.said("Claude Code is here after")).await;
    assert_eq!((container.calls(), container.placed_source()), (2, "source 3".to_string()));
    assert_ne!(container.runtimes(), before);
    runner.terminate();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_that_cannot_reach_npm_says_so_and_does_everything_else() {
    let hub = FakeHub::start().await;
    let host = github("no-npm").await;
    let container = Container::new("no-npm");

    container.npm("echo 'npm error code ENOTFOUND' >&2\nexit 1");

    let mut runner = container.start(&hub, &host, &SHARED);

    eventually("the reason is said", &runner, || {
        runner.said("Claude Code is not announced: it could not be fetched: the npm registry could not be reached") && runner.said("npm: npm error code ENOTFOUND")
    })
    .await;
    eventually("Codex is announced", &runner, || announced(&hub) == ["codex"]).await;
    assert!(runner.child.try_wait().unwrap().is_none(), "it stays up");
    assert_eq!(container.runtimes(), Vec::<PathBuf>::new());
    runner.terminate();

    // Nothing is fetched for a runner that would not start it.
    let calls = container.calls();
    let runner = container.start(&hub, &host, &[SHARED[0], SHARED[1], ("RUNNER_ENGINES", "codex")]);

    eventually("it is connected", &runner, || runner.said("Engines announced: codex.") && runner.said("Connected to")).await;
    assert!(!runner.said("Claude Code"), "{:#?}", runner.lines.lock().unwrap());
    runner.terminate();
    assert_eq!(container.calls(), calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_stopped_while_it_fetches_leaves_at_once_and_its_next_start_begins_again() {
    let hub = FakeHub::start().await;
    let host = github("half-fetched").await;
    let container = Container::new("half-fetched");

    container.npm("mkdir -p node_modules/half\necho $$ > \"$OUT/pid\"\nexec sleep 60");

    let runner = container.start(&hub, &host, &SHARED);
    let pid = container.folder.path().join("pid");

    eventually("npm works", &runner, || std::fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'))).await;

    let npm: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    let (took, code) = runner.terminate();

    assert!(took < Duration::from_secs(5) && code == Some(0), "{took:?} {code:?}");
    assert_ne!(unsafe { libc::kill(npm, 0) }, 0, "npm is gone");
    assert_eq!(container.runtimes(), Vec::<PathBuf>::new());

    // A runner that was killed had no time to clear up.
    std::fs::create_dir_all(container.runtime().join("0123.partial-1/node_modules/half")).unwrap();
    container.npm(INSTALLS);

    let runner = container.start(&hub, &host, &SHARED);

    eventually("Claude Code is announced", &runner, || announced(&hub) == ["claude-code", "codex"]).await;
    assert_eq!(container.placed_source(), "source 1");
    runner.terminate();
}

/// A run left by the last start is not failed because a new image has yet to fetch its Claude Code.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_interrupted_by_a_new_image_waits_for_claude_code_and_fails_plainly_without_it() {
    let hub = FakeHub::start().await;
    let host = github("fetch-run").await;
    let container = Container::new("fetch-run");

    container.npm(INSTALLS);

    let interrupted = |runner: Runner| async {
        eventually("Claude Code is announced", &runner, || announced(&hub) == ["claude-code"]).await;

        let run_id = hub.delegate_in("WEB-1", "implement", "[fake:slow]", Some("acme/web"));

        eventually("the run is being worked on", &runner, || {
            hub.run(run_id)["events"].as_array().unwrap().iter().any(|event| event["text"] == "This will take a while.")
        })
        .await;
        runner.terminate();

        run_id
    };
    let run_id = interrupted(container.start(&hub, &host, &[])).await;

    container.npm(&format!("{WAITS}\n{INSTALLS}"));
    container.image("lock 2", "source 1");

    let runner = container.start(&hub, &host, &[]);

    eventually("npm is called", &runner, || container.calls() == 2).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(hub.run(run_id)["run"]["state"], "running");
    container.release();
    eventually("the run goes on", &runner, || hub.run(run_id)["run"]["state"] == "succeeded").await;

    let run_id = interrupted(runner).await;

    container.npm("echo 'npm error code ENOTFOUND' >&2\nexit 1");
    container.image("lock 3", "source 1");

    let runner = container.start(&hub, &host, &[]);

    eventually("the run ends with the reason", &runner, || hub.run(run_id)["run"]["state"] == "failed").await;
    assert!(hub.run(run_id).to_string().contains("the npm registry could not be reached"), "{}", hub.run(run_id));
    runner.terminate();
}

/// With a credential of its own (`thr_…`, docs/runners.md) the log says which runner it is, what it may do
/// and, once, that the server does not take it any more; the credential itself is nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_with_a_credential_says_who_it_is_and_once_that_it_is_refused() {
    let credential = "thr_binary_0123456789abcdef";
    let id = "runner-00c0ffee00c0ffee";
    let hub = FakeHub::start().await;
    let host = github("binary-signed").await;
    let data = TempDir::new("binary-signed");
    let mut variables: Vec<(String, String)> = runner_variables(&hub, &host, data.path()).into_iter().filter(|(name, _)| name != "ANTHROPIC_API_KEY").collect();

    variables.iter_mut().filter(|(name, _)| name == "TEAM_HUB_TOKEN").for_each(|(_, value)| *value = credential.to_string());
    variables.push(("TEAM_HUB_SIDECAR".to_string(), env!("CARGO_BIN_EXE_hub-fake-agent").to_string()));

    {
        let mut state = hub.state();

        state.token = credential.to_string();
        state.signed_runner = serde_json::json!({ "id": id, "name": "Build server", "agentRuns": true, "organization": { "id": 1, "name": "Acme" } });
    }

    // Two settings that cannot both hold: it says what to change, and stays up.
    let contradicted = start(&[&variables[..], &[("RUNNER_SHARED".to_string(), "0".to_string())]].concat());

    eventually("the contradiction is said", &contradicted, || contradicted.said("Not started: TEAM_HUB_TOKEN is the credential of a shared runner")).await;
    assert!(contradicted.said("Remove RUNNER_SHARED"));
    assert_eq!(hub.state().requests, 0);
    assert_eq!(contradicted.terminate().1, Some(0));

    let runner = start(&variables);

    eventually("a heartbeat", &runner, || !hub.state().runners.is_empty()).await;
    assert_eq!(hub.state().runners[0]["runnerId"], id);
    eventually("who it is", &runner, || {
        runner.said(&format!("Connected to {} as runner {id} of Acme. It takes test jobs and agent runs.", hub.url)) && runner.said(&format!("Runner \"Cloud runner\" ({id})"))
    })
    .await;

    #[cfg(target_os = "linux")]
    {
        let shown = std::fs::read(format!("/proc/{}/environ", runner.child.id())).unwrap_or_default();

        assert!(!String::from_utf8_lossy(&shown).contains(credential));
    }

    hub.state().token = "somebody else's".to_string();

    let refused = || runner.lines.lock().unwrap().iter().filter(|line| line.contains("does not accept this runner's credential")).count();

    eventually("it is refused", &runner, || refused() > 0).await;

    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(refused(), 1, "{:#?}", runner.lines.lock().unwrap());
    assert!(!runner.said("Sign in first") && !runner.said(credential), "{:#?}", runner.lines.lock().unwrap());
    assert_eq!(runner.terminate().1, Some(0));
}

/// The published image's Claude Code comes after the start (TEAM-222): a runner with a credential offers it
/// then, under the id the server gave it, and npm never sees the credential.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_with_a_credential_announces_claude_code_once_it_is_fetched() {
    let credential = "thr_fetching_0123456789abcdef";
    let id = "runner-00c0ffee00c0ffee";
    let hub = FakeHub::start().await;
    let host = github("fetch-signed").await;
    let container = Container::new("fetch-signed");

    {
        let mut state = hub.state();

        state.token = credential.to_string();
        state.signed_runner = serde_json::json!({ "id": id, "name": "Build server", "agentRuns": true, "organization": { "id": 1, "name": "Acme" } });
    }

    container.npm(&format!("env > \"$OUT/environment\"\n{WAITS}\n{INSTALLS}"));

    let runner = container.start(&hub, &host, &[("TEAM_HUB_TOKEN", credential), SHARED[1]]);

    eventually("Codex alone is announced", &runner, || announced(&hub) == ["codex"]).await;
    eventually("npm is called", &runner, || container.calls() == 1).await;
    container.release();
    eventually("Claude Code is announced too", &runner, || announced(&hub) == ["claude-code", "codex"]).await;
    assert!(hub.state().runners.iter().all(|runner| runner["runnerId"] == id));
    assert!(!std::fs::read_to_string(container.folder.path().join("environment")).unwrap().contains(credential));
    runner.terminate();
}
