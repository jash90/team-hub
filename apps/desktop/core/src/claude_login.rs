//! Explorations on the person's own Claude subscription (TEAM-157): the Claude Code login of the
//! computer the desktop app runs on.
//!
//! The login never reaches a test job. A job's environment is emptied and its home is the job's
//! folder (`jobs.rs`, `environment`), so Claude Code started there would not find the login, and a
//! token of it handed to the job would be handed to the repository's code. Instead the app starts a
//! helper of its own, `claude-explore-main.ts` beside the agent's helper (`apps/desktop/sidecar`), with
//! the person's own environment minus every variable that would put a key, a token or another
//! provider in the login's place. The helper runs the model on a loopback address; only `e2e
//! explore` is given that address and a bearer token of its own (`BRIDGE_VARIABLE`), masked in the
//! log, and the helper ends with the job.
//!
//! The runner names `KIND` in its claims only while a probe of the helper finds a subscription, not
//! an API key (at start and every `PROBE_EVERY`), and while the subscription is not paused at its usage
//! limit (`SignInPause`, kept in `<state>/claude-login/limited-until`). A runner nobody sits at, and
//! the team's runner, never have one.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::helpers::Helper;
use crate::model::ClaudeLoginView;
use crate::sign_in_pause::{rfc3339, SignInPause};

/// The model source of an exploration on the requester's own Claude subscription.
pub const MODEL_SOURCE: &str = "claude-login";
/// The kind a claim names while this computer explores on its person's Claude subscription.
pub const KIND: &str = "explore-claude-login";
/// The kind a claim names beside it while this computer verifies the tests made from an exploration on
/// that subscription too (TEAM-163). An app from before names `KIND` alone, and would verify them with
/// no model, so the server hands such tests only to an app that names this.
pub const SCENARIOS_KIND: &str = "scenarios-claude-login";
/// The model of such an exploration when the job names none (the server's default too).
pub const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
/// The variable of `e2e explore` that holds the helper's address and token, `<url>|<token>`.
pub const BRIDGE_VARIABLE: &str = "TEAM_HUB_CLAUDE_BRIDGE";
/// The helper's script, beside the agent helper's `main.ts`.
pub const SCRIPT: &str = "claude-explore-main.ts";
/// How often the login is looked at again.
pub const PROBE_EVERY: Duration = Duration::from_secs(30 * 60);
/// Why an exploration on the subscription could not start here.
pub const NOT_AVAILABLE_TO_EXPLORE: &str = "This computer's Claude Code is not signed in with a Claude subscription (or the desktop app's agent runtime is not ready): sign in with `claude` and your Claude account, then start the exploration again, or start it on the organization's key.";
/// Why an exploration on the subscription waits: it reached its usage limit.
pub const LIMITED_TO_EXPLORE: &str = "Your Claude subscription is at its usage limit on this computer: the exploration is taken once it resets.";

/// The probe gives up after this long.
const PROBE_TIMEOUT: Duration = Duration::from_secs(90);
/// The helper must say where it listens within this long.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// The helper is given this long to end once its input closes, then killed.
const END_GRACE: Duration = Duration::from_secs(5);
const PAUSE_FILE: &str = "limited-until";
/// The most of the helper's standard error kept, for why it did not start.
const MAX_ERROR_BYTES: usize = 4000;

/// What the last probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probed {
    /// Not looked at yet.
    NotYet,
    /// Signed in with a Claude subscription, of this kind ("Claude Max", …).
    Subscription(String),
    /// No subscription, and why: not signed in, an API key, no helper here.
    Not(String),
}

/// A line the helper says (`Said` in `claude-explore.ts`).
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Said {
    Probe {
        subscription: bool,
        #[serde(rename = "subscriptionType")]
        subscription_type: Option<String>,
        why: Option<String>,
    },
    Listening {
        url: String,
    },
    Limited {
        #[serde(rename = "resetsAt")]
        resets_at: Option<i64>,
    },
}

/// The person's Claude Code login, as the runner offers it for explorations.
#[derive(Debug)]
pub struct ClaudeLogin {
    /// The helper this login is always run by (tests, a runner given one); else the core finds it.
    helper: Option<Helper>,
    probed: Mutex<(Probed, Option<Instant>)>,
    probing: AtomicBool,
    pause: SignInPause,
}

impl ClaudeLogin {
    /// The login of the desktop app keeping its state in `state`; run by `helper` when given.
    pub fn new(state: &Path, helper: Option<Helper>) -> Self {
        Self { helper, probed: Mutex::new((Probed::NotYet, None)), probing: AtomicBool::new(false), pause: SignInPause::new(&state.join("claude-login").join(PAUSE_FILE)) }
    }

    /// The helper given at the start, if any.
    pub fn helper(&self) -> Option<&Helper> {
        self.helper.as_ref()
    }

    /// Whether the login is due to be looked at: never yet, or `PROBE_EVERY` ago; not while it is.
    pub fn probe_due(&self) -> bool {
        !self.probing.load(Ordering::SeqCst) && lock(&self.probed).1.is_none_or(|at| at.elapsed() >= PROBE_EVERY)
    }

    /// Looks at the login with `helper` (blocking: it starts Claude Code, a second or so). Returns
    /// what it found, and whether that changed what the runner offers.
    pub fn probe(&self, helper: Option<&Helper>) -> (Probed, bool) {
        if self.probing.swap(true, Ordering::SeqCst) {
            return (self.probed(), false);
        }

        // Without a helper yet (the agent runtime is still on its way) nothing is stamped: the login is
        // looked at again as soon as the runtime is here, not 30 minutes later.
        let (found, stamped) = match helper.or(self.helper.as_ref()) {
            Some(helper) => (run_probe(helper), true),
            None => (Probed::Not("the agent runtime, which brings Claude Code, is not on this computer yet".to_string()), false),
        };

        self.probing.store(false, Ordering::SeqCst);
        (found.clone(), self.keep(found, stamped))
    }

    /// Keeps what a probe found; returns whether that changed whether there is a subscription.
    pub fn record(&self, found: Probed) -> bool {
        self.keep(found, true)
    }

    fn keep(&self, found: Probed, stamped: bool) -> bool {
        let mut probed = lock(&self.probed);
        let before = matches!(probed.0, Probed::Subscription(_));
        let after = matches!(found, Probed::Subscription(_));

        if probed.0 != found {
            match &found {
                Probed::Subscription(kind) => tracing::info!("Claude Code here is signed in with a Claude subscription ({kind}): explorations can run on it"),
                Probed::Not(why) => tracing::info!("No Claude subscription for explorations here: {why}"),
                Probed::NotYet => {}
            }
        }

        *probed = (found, if stamped { Some(Instant::now()) } else { probed.1 });

        before != after
    }

    pub fn probed(&self) -> Probed {
        lock(&self.probed).0.clone()
    }

    /// Whether the last probe found a subscription.
    pub fn subscription(&self) -> bool {
        matches!(self.probed(), Probed::Subscription(_))
    }

    /// Whether the runner explores on it now: a subscription, not at its usage limit.
    pub fn usable(&self) -> bool {
        self.subscription() && self.pause.until().is_none()
    }

    /// Until when the subscription is at its usage limit (seconds since the epoch), while it is.
    pub fn limited_until(&self) -> Option<i64> {
        self.pause.until()
    }

    /// The subscription reached its usage limit, which resets at `resets_at` when Claude said.
    /// Returns until when it is paused.
    pub fn pause_until(&self, resets_at: Option<i64>) -> i64 {
        let until = self.pause.pause(resets_at);

        tracing::info!("The Claude subscription reached its usage limit: paused until {}", rfc3339(until));

        until
    }

    /// Ends the pause at once ("Resume now").
    pub fn resume(&self) {
        self.pause.resume();
    }

    /// An exploration on it did its work without reaching the limit.
    pub fn worked(&self) {
        self.pause.worked();
    }

    /// What Settings shows of it.
    pub fn view(&self) -> ClaudeLoginView {
        let (subscription, why) = match self.probed() {
            Probed::Subscription(kind) => (Some(kind), None),
            Probed::Not(why) => (None, Some(why)),
            Probed::NotYet => (None, None),
        };

        ClaudeLoginView { checked: !matches!(self.probed(), Probed::NotYet), subscription, why, limited_until: self.pause.until().map(rfc3339) }
    }
}

/// The helper's script beside the script the agent's helper runs (`…/main.ts` → `…/claude-explore-main.ts`),
/// run the same way: by the same program, through the same launcher when there is one.
pub fn helper_beside(agent: &Helper) -> Option<Helper> {
    let at = agent.arguments.iter().position(|argument| Path::new(argument).file_name().is_some_and(|name| name == "main.ts"))?;
    let script = Path::new(&agent.arguments[at]).with_file_name(SCRIPT);

    if !script.is_file() {
        return None;
    }

    let mut arguments = agent.arguments[..at].to_vec();

    arguments.push(script.to_string_lossy().into_owned());

    Some(Helper::new(agent.program.clone(), arguments))
}

fn command(helper: &Helper, extra: &[&str]) -> Command {
    let mut command = Command::new(&helper.program);

    command.args(&helper.arguments).args(extra);

    // Its own process group, so that ending it ends the Claude Code it started.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        command.process_group(0);
    }

    command
}

/// Lines of a child's output, as they come, on a channel.
fn lines_of(output: impl Read + Send + 'static) -> (mpsc::Receiver<String>, JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };

            if sender.send(line).is_err() {
                break;
            }
        }
    });

    (receiver, reader)
}

/// The end of a child's standard error, kept for why it failed.
fn error_of(output: impl Read + Send + 'static) -> (Arc<Mutex<String>>, JoinHandle<()>) {
    let kept = Arc::new(Mutex::new(String::new()));
    let into = Arc::clone(&kept);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            let mut kept = lock(&into);

            kept.push_str(&line);
            kept.push('\n');

            if kept.len() > MAX_ERROR_BYTES {
                let cut = kept.len() - MAX_ERROR_BYTES;
                let cut = (cut..kept.len()).find(|at| kept.is_char_boundary(*at)).unwrap_or(kept.len());

                kept.drain(..cut);
            }
        }
    });

    (kept, reader)
}

fn end(child: &mut Child) {
    #[cfg(unix)]
    crate::threads::kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn run_probe(helper: &Helper) -> Probed {
    let spawned = command(helper, &["--probe"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return Probed::Not(format!("the Claude helper could not be started ({}: {error})", helper.program)),
    };
    let (lines, reader) = lines_of(child.stdout.take().expect("stdout is piped"));
    let (errors, error_reader) = error_of(child.stderr.take().expect("stderr is piped"));
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut found = None;

    while found.is_none() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        let Ok(line) = lines.recv_timeout(left) else { break };

        if let Ok(Said::Probe { subscription, subscription_type, why }) = serde_json::from_str::<Said>(&line) {
            found = Some(match (subscription, subscription_type) {
                (true, Some(kind)) if !kind.trim().is_empty() => Probed::Subscription(kind.trim().to_string()),
                _ => Probed::Not(why.unwrap_or_else(|| "Claude Code is not signed in with a Claude subscription".to_string())),
            });
        }
    }

    end(&mut child);
    let _ = reader.join();
    let _ = error_reader.join();

    found.unwrap_or_else(|| {
        let said = lock(&errors).trim().lines().last().unwrap_or_default().to_string();

        Probed::Not(if said.is_empty() { "the Claude helper did not answer".to_string() } else { format!("the Claude helper did not answer: {said}") })
    })
}

/// The helper of one exploration, from its start to the job's end.
#[derive(Debug)]
pub struct ClaudeBridge {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    /// Where the helper listens, `http://127.0.0.1:<port>`.
    pub url: String,
    /// The bearer token the job sends; random, for this job alone.
    pub token: String,
    /// Whether the helper said the usage limit was reached, and when it resets when Claude said.
    limited: Arc<Mutex<Option<Option<i64>>>>,
    readers: Vec<JoinHandle<()>>,
}

impl ClaudeBridge {
    /// Starts `helper` for an exploration on `model`, and waits until it listens.
    pub fn start(helper: &Helper, model: &str) -> Result<Self, String> {
        let token = random_token()?;
        let mut child = command(helper, &[])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("The Claude helper could not be started ({}: {error})", helper.program))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let (lines, reader) = lines_of(child.stdout.take().expect("stdout is piped"));
        let (errors, error_reader) = error_of(child.stderr.take().expect("stderr is piped"));
        let start = serde_json::json!({ "token": token, "model": model }).to_string();

        if let Err(error) = writeln!(stdin, "{start}").and_then(|()| stdin.flush()) {
            end(&mut child);

            return Err(format!("The Claude helper could not be started: {error}"));
        }

        let deadline = Instant::now() + START_TIMEOUT;
        let mut url = None;

        while url.is_none() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            let Ok(line) = lines.recv_timeout(left) else { break };

            if let Ok(Said::Listening { url: listening }) = serde_json::from_str::<Said>(&line) {
                url = Some(listening);
            }
        }

        let Some(url) = url.filter(|url| url.starts_with("http://127.0.0.1:")) else {
            end(&mut child);
            let _ = reader.join();
            let _ = error_reader.join();
            let said = lock(&errors).trim().to_string();

            return Err(if said.is_empty() { "The Claude helper did not start.".to_string() } else { format!("The Claude helper did not start: {said}") });
        };

        // What it says from now on: only the usage limit matters.
        let limited = Arc::new(Mutex::new(None));
        let heard = Arc::clone(&limited);
        let listener = std::thread::spawn(move || {
            for line in lines {
                if let Ok(Said::Limited { resets_at }) = serde_json::from_str::<Said>(&line) {
                    let mut heard = lock(&heard);

                    *heard = Some(heard.flatten().or(resets_at.filter(|at| *at > 0)));
                }
            }

            let _ = reader.join();
        });

        Ok(Self { child: Some(child), stdin: Some(stdin), url, token, limited, readers: vec![listener, error_reader] })
    }

    /// Whether the helper said so far that the usage limit was reached, with when it resets when Claude said.
    pub fn limited(&self) -> Option<Option<i64>> {
        *lock(&self.limited)
    }

    /// The value of `BRIDGE_VARIABLE`.
    pub fn variable(&self) -> String {
        format!("{}|{}", self.url, self.token)
    }

    /// Ends the helper (its input closes; killed after `END_GRACE`) and says whether the usage limit
    /// was reached, with when it resets when Claude said.
    pub fn finish(mut self) -> Option<Option<i64>> {
        self.stop();
        self.limited()
    }

    fn stop(&mut self) {
        drop(self.stdin.take());

        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + END_GRACE;

            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }

                std::thread::sleep(Duration::from_millis(50));
            }

            end(&mut child);
        }

        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}

impl Drop for ClaudeBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];

    getrandom::fill(&mut bytes).map_err(|error| format!("No random numbers for the Claude helper's token: {error}"))?;

    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Where the helper is looked for in the source tree this was built from (development).
pub fn source_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sidecar/src").join(SCRIPT)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(label: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("hub-claude-login-{label}-{}", std::process::id()));

        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn only_a_probe_that_found_a_subscription_makes_it_usable_and_a_pause_takes_it_away() {
        let state = folder("usable");
        let login = ClaudeLogin::new(&state, None);

        assert!(login.probe_due() && !login.usable());
        assert!(!login.record(Probed::Not("Claude Code on this computer signs in with ANTHROPIC_API_KEY, not with a Claude subscription".into())));
        assert!(!login.usable() && !login.probe_due());
        assert!(login.record(Probed::Subscription("Claude Max".into())), "a subscription found changes what is offered");
        assert!(login.usable());

        let until = login.pause_until(Some(chrono::Utc::now().timestamp() + 600));
        assert!(!login.usable() && login.subscription());
        assert_eq!(login.limited_until(), Some(until));
        assert_eq!(login.view().limited_until, Some(rfc3339(until)));
        // Kept for the app started again.
        assert_eq!(ClaudeLogin::new(&state, None).limited_until(), Some(until));

        login.resume();
        assert!(login.usable());
        assert!(login.record(Probed::Not("not signed in".into())));
        assert!(!login.usable());
        let _ = std::fs::remove_dir_all(state);
    }

    #[test]
    fn without_a_helper_the_probe_finds_no_subscription() {
        let state = folder("no-helper");
        let login = ClaudeLogin::new(&state, None);
        let (found, changed) = login.probe(None);

        assert!(matches!(found, Probed::Not(why) if why.contains("agent runtime")));
        assert!(!changed && !login.usable());
        // Looked at again at once when the runtime comes, not 30 minutes later.
        assert!(login.probe_due());
        let _ = std::fs::remove_dir_all(state);
    }

    #[test]
    fn the_helper_is_found_beside_the_agents_helper_and_run_the_same_way() {
        let state = folder("beside");
        let runtime = state.join("helper-abc");

        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("main.ts"), "").unwrap();
        let main = runtime.join("main.ts").to_string_lossy().into_owned();
        let launched = Helper::new("node", vec!["/app/launch.mjs".into(), main.clone()]);

        assert_eq!(helper_beside(&launched), None, "not there yet");
        std::fs::write(runtime.join(SCRIPT), "").unwrap();
        let script = runtime.join(SCRIPT).to_string_lossy().into_owned();
        assert_eq!(helper_beside(&launched), Some(Helper::new("node", vec!["/app/launch.mjs".into(), script.clone()])));
        assert_eq!(helper_beside(&Helper::new("node", vec![main, "--quiet".into()])), Some(Helper::new("node", vec![script])));
        assert_eq!(helper_beside(&Helper::new("hub-fake-agent", vec![])), None);
        let _ = std::fs::remove_dir_all(state);
    }
}
