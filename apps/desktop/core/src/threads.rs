//! Runs agent threads: a few at a time, each in its own working tree and its own helper
//! process, so that stopping one or a crash of one touches nothing else.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, watch, Notify};

use crate::error::{CoreError, CoreResult};
use crate::git;
use crate::helpers::Helpers;
use crate::model::{AppEvent, EventKind, SandboxState, Thread, ThreadEvent, ThreadState};
use crate::policy;
use crate::protocol::{AgentEvent, FromSidecar, HubTool, SandboxPolicy, StartThread, ToSidecar};
use crate::providers;
use crate::runs::{CommitAuthor, ModelKey};
use crate::secrets::Secret;
use crate::store::{Store, ThreadSeed};

const INTERRUPTED: &str = "Interrupted: the app was closed while this thread was working. Resume it to continue.";
const STOPPED: &str = "Stopped.";
const CONTINUE: &str = "Continue where you stopped.";
const KEPT_ERROR_LINES: usize = 12;

/// What the runtime needs from whoever owns the connection to the server. Both calls block.
pub trait Host: Send + Sync + 'static {
    /// The server's read-only tools this thread may call; empty when there is no connection.
    fn hub_tools(&self, thread: &Thread) -> Vec<HubTool>;
    /// Answers a tool call the agent made: a read of the server, a proposal, a question.
    fn call_tool(&self, thread: &Thread, tool: &str, input: &Value) -> Result<Value, String>;
    /// The model provider's key for this thread's helper, with its provider and address, where
    /// each thread works with the key of the person it works for (a shared runner). None: the
    /// helper works with the runner's own key, or the person's own sign-in, which are Anthropic's.
    /// An error when it should have one and has none, or when the thread's provider is one this
    /// runner has no key for: the thread then does not start.
    fn model_key(&self, _thread: &Thread) -> Result<Option<ModelKey>, String> {
        Ok(None)
    }
    /// Who the commits of this thread are by: on somebody's computer whom git names there for the thread's
    /// clone. None when nobody is named, and git is left to itself.
    fn commit_author(&self, _thread: &Thread) -> Option<CommitAuthor> {
        None
    }
    /// Fetches origin into the thread's clone (`thread.repo_path`) before its working tree is
    /// made or taken over, so the thread continues its branch as origin has it (TEAM-126). Run
    /// by the core, outside the sandbox and before the agent's turn, with the git credentials of
    /// whoever owns the clone; it fetches origin's own refspecs, and nothing of the thread is
    /// passed to it. An error is said in the thread, which carries on with what the clone has.
    fn refresh_clone(&self, _thread: &Thread) -> Result<(), String> {
        Ok(())
    }
    /// The language the interface is in now (`Settings::language`): notifications are in it.
    fn language(&self) -> Option<String>;
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// The helper process of each engine: the program and its arguments. These are the helpers
    /// the runtime starts with; `Runtime::set_helpers` changes them for threads started later.
    pub helpers: Helpers,
    pub max_running: usize,
    pub max_turns: u32,
    /// How long a helper gets to end by itself after `stop` or after its result.
    pub stop_grace: Duration,
    pub worktrees_root: PathBuf,
    /// Folders no thread may read: credentials, and the app's own state.
    pub private_paths: Vec<PathBuf>,
    pub sandbox: SandboxState,
    /// Whether Claude Code's own sandbox starts, which takes more than `sandbox` says.
    pub claude_code_sandbox: SandboxState,
    pub allow_unsandboxed_shell: bool,
    /// Added to the helper's environment.
    pub env: BTreeMap<String, String>,
    /// Set for a runner nobody sits at.
    pub unattended: Option<Unattended>,
    /// The person's Codex sign-in, on the desktop app where Codex can run (TEAM-100): a
    /// `codex-login` thread gets a copy of it for each turn. None elsewhere, and such a thread
    /// then does not start.
    pub codex_sign_in: Option<Arc<crate::codex_login::CodexSignIn>>,
}

impl RuntimeConfig {
    /// Whether the shell of a thread of `engine` (none: the default one) can be confined here.
    fn sandbox_of(&self, engine: Option<&str>) -> SandboxState {
        if crate::helpers::engine_or_default(engine) == crate::protocol::DEFAULT_ENGINE {
            self.claude_code_sandbox
        } else {
            self.sandbox
        }
    }
}

/// How threads are held where nobody watches them (docs/cloud-runner.md § Safety): their
/// file tools read and write only the working tree, and the helper's environment is made
/// from nothing, so it holds the model provider's key and none of the runner's own.
#[derive(Debug, Clone)]
pub struct Unattended {
    /// The helper's home: where the agent keeps its sessions between turns.
    pub helper_home: PathBuf,
    pub model_key: Option<Secret>,
    /// Folders shared by all work, with how deep one piece of work sits in them: the clones
    /// and the working trees. A confined shell is shown its own and none of the others.
    pub shared_roots: Vec<(PathBuf, usize)>,
}

struct Running {
    to_helper: mpsc::UnboundedSender<ToSidecar>,
    /// The process the core started: on Linux the helper's keeper (`process_tree`), elsewhere
    /// the helper itself.
    pid: Option<u32>,
    /// Ends that process and the helper's own process group, once.
    ending: Option<Arc<crate::process_tree::Ending>>,
    stopping: Arc<AtomicBool>,
    exited: watch::Receiver<bool>,
}

struct Inner {
    store: Arc<Store>,
    config: RuntimeConfig,
    /// The helper of each engine now: `config.helpers`, until Codex is found after the app opened
    /// (TEAM-117).
    helpers: std::sync::RwLock<Helpers>,
    max_running: AtomicUsize,
    host: Arc<dyn Host>,
    events: broadcast::Sender<AppEvent>,
    running: Mutex<HashMap<i64, Running>>,
    pump_lock: tokio::sync::Mutex<()>,
    /// Threads the pump moved to `Running` whose helper is not running yet: their clone is
    /// fetched, then their tree made (`Inner::start`).
    starting: Mutex<HashSet<i64>>,
    /// Held while a thread's working tree is made or taken over and its helper started: one
    /// thread at a time, as when the pump started them in turn.
    start_lock: tokio::sync::Mutex<()>,
    /// One fetch of a clone at a time, by its path: two at once trip over each other's ref locks.
    /// Each holds when the last one ended and how.
    fetches: Mutex<HashMap<String, Arc<Mutex<LastFetch>>>>,
    /// Poked whenever a thread said or became something, for whoever mirrors threads elsewhere.
    activity: Arc<Notify>,
}

/// When the last fetch of a clone ended, and its outcome.
type LastFetch = Option<(Instant, Result<(), String>)>;

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}

#[cfg(unix)]
pub(crate) fn kill_group(pid: u32) {
    // The helper leads its own process group, so this reaches the agent process and
    // whatever its shell commands started.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
pub(crate) fn kill_group(pid: u32) {
    let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
}

/// The process the core started for a turn (on Linux the helper's keeper), owned by the turn's
/// task. Should that task be dropped before it ended the turn, as when the runtime ends with a
/// helper still winding down (the `hub` CLI returning from `main`), the turn is ended as on a
/// stop: the keeper is asked and ends every process below it. The SIGKILL of `kill_on_drop`
/// killed only the keeper, and left the rest to the system (TEAM-94).
struct Started {
    child: tokio::process::Child,
    ending: Option<Arc<crate::process_tree::Ending>>,
}

impl Drop for Started {
    fn drop(&mut self) {
        // Elsewhere the command's `kill_on_drop` does it, with no `taskkill` run from a drop.
        if cfg!(unix) {
            if let Some(ending) = &self.ending {
                ending.end();
            }
        }
    }
}

/// The title that says a thread on `key` failed, in English and in Polish.
fn failed(key: &str) -> [String; 2] {
    [format!("{key} failed"), format!("{key}: wątek nieudany")]
}

/// What became of the branch of a tree at rest that a thread starts in, against origin's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestingTree {
    /// Left as it was (kept, behind with changes, or diverged in the thread's own tree).
    Kept,
    /// Fast-forwarded to origin's.
    CaughtUp,
    /// Diverged, backed up and reset to origin's, on a runner nobody sits at.
    ResetToOrigin,
}

/// The fork point of a branch just fast-forwarded to origin's, whose branch may have taken in
/// its base meanwhile; the one it had when that cannot be told.
fn base_after_catch_up(repo: &Path, branch: &str, base: Option<&str>, base_commit: Option<String>) -> Option<String> {
    match base {
        Some(base) => git::fork_point(repo, branch, base).ok().or(base_commit),
        None => base_commit,
    }
}

fn repo_folder_name(repo: &Path) -> String {
    repo.file_name().map(|name| name.to_string_lossy().into_owned()).filter(|name| !name.is_empty()).unwrap_or_else(|| "repository".to_string())
}

impl Inner {
    fn emit(&self, event: AppEvent) {
        let _ = self.events.send(event);
        self.activity.notify_one();
    }

    fn changed(&self, thread_id: i64) {
        self.emit(AppEvent::ThreadChanged { thread_id });
    }

    fn say(&self, thread_id: i64, kind: EventKind, text: &str, data: Value) -> Option<ThreadEvent> {
        let event = self.store.add_event(thread_id, kind, text, &data, false).ok()?;

        self.emit(AppEvent::ThreadEvent { thread_id, event: event.clone() });

        Some(event)
    }

    /// The words in the interface's language, out of the English and the Polish ones.
    fn in_language<T>(&self, words: [T; 2]) -> T {
        crate::config::in_language(self.host.language().as_deref(), words)
    }

    fn notify(&self, thread: &Thread, titles: [String; 2], body: &str) {
        self.emit(AppEvent::Notify {
            title: self.in_language(titles),
            body: hub_core::text::truncate(body, 200),
            thread_id: Some(thread.id),
            issue_key: Some(thread.issue_key.clone()),
        });
    }

    fn running(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Running>> {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn starting(&self) -> std::sync::MutexGuard<'_, HashSet<i64>> {
        self.starting.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the thread is still meant to work: a person may have stopped it meanwhile.
    fn is_running(&self, thread_id: i64) -> bool {
        self.store.thread(thread_id).is_ok_and(|thread| thread.state == ThreadState::Running)
    }

    /// A turn on the person's Codex sign-in that failed for its usage limit ("You've hit your usage
    /// limit … try again at Dec 19th, 2026 9:20 AM", TEAM-156) pauses the sign-in until then: the
    /// runner offers no Codex runs and no explorations on it meanwhile. The turn fails as it did.
    fn note_usage_limit(&self, thread_id: i64, message: &str) {
        let Some(sign_in) = &self.config.codex_sign_in else { return };
        let on_the_sign_in =
            self.store.thread_private(thread_id).is_ok_and(|private| crate::helpers::engine_or_default(private.engine.as_deref()) == crate::codex_login::ENGINE);

        if !on_the_sign_in {
            return;
        }

        // The server hears it with the next heartbeat; Settings → Codex shows it now.
        if let Some(resets_at) = crate::codex_login::usage_limit_reset(message, &chrono::Local::now()) {
            sign_in.pause_until(resets_at);
            self.emit(AppEvent::DataChanged { scope: "codex".to_string(), issue_key: None });
        }
    }

    /// The reason is in English and in Polish. The thread, and with it the server, keeps the English.
    fn fail(&self, thread_id: i64, reason: [&str; 2]) {
        self.say(thread_id, EventKind::Error, reason[0], Value::Null);

        if self.store.move_thread(thread_id, &[ThreadState::Queued, ThreadState::Running], ThreadState::Failed).unwrap_or(false) {
            if let Ok(thread) = self.store.thread(thread_id) {
                self.notify(&thread, failed(&thread.issue_key), self.in_language(reason));
            }
        }

        self.changed(thread_id);
    }

    /// Fetches the thread's clone through the host before its tree is made, taken over, or (for
    /// a thread resumed in a tree of its own) brought up to date with origin. A fetch that fails
    /// or cannot reach origin does not stop the thread: it says so and carries on. Threads of one
    /// clone that start together share
    /// one fetch: one that waited for another's takes that one's outcome, so an origin that does
    /// not answer holds them up once, not once each. A thread stopped while it waited fetches
    /// nothing.
    fn fetch_first(&self, thread_id: i64) {
        let Ok(thread) = self.store.thread(thread_id) else { return };
        let asked = Instant::now();
        let gate = Arc::clone(self.fetches.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(thread.repo_path.clone()).or_default());
        let mut last = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if !self.is_running(thread_id) {
            return;
        }

        let outcome = match &*last {
            Some((ended, outcome)) if *ended >= asked => outcome.clone(),
            _ => {
                let outcome = self.host.refresh_clone(&thread);

                *last = Some((Instant::now(), outcome.clone()));
                outcome
            }
        };

        if let Err(reason) = outcome {
            let text = format!(
                "Could not fetch origin, so this thread works with the branches as the clone last fetched them: {}",
                hub_core::text::truncate(reason.trim(), 300)
            );

            self.say(thread.id, EventKind::Status, &text, json!({ "fetched": false }));
        }
    }

    /// What is done with a branch that has diverged from origin's when a thread takes it over or
    /// makes a tree for it: the desktop app refuses it, so the person brings the two together; a
    /// headless runner has nobody to do that, so it backs the local branch up and goes on from
    /// origin's (TEAM-129).
    fn on_diverged(&self) -> git::OnDiverged {
        if self.config.unattended.is_some() {
            git::OnDiverged::BackUpAndReset
        } else {
            git::OnDiverged::Refuse
        }
    }

    /// Tells the thread that its branch had diverged from origin's and was reset to it, and
    /// where what it held is kept; also the untracked files that could not be removed, if any.
    fn say_reset(&self, thread_id: i64, branch: &str, reset: &git::ResetToOrigin) {
        let changes = reset.changes.as_ref().map(|changes| format!(", the tree's uncommitted changes at {changes},")).unwrap_or_default();
        let left = reset
            .clean_failed
            .as_ref()
            .map(|said| format!("; not every untracked file could be removed, so some stay in the tree ({said})"))
            .unwrap_or_default();
        let said = format!(
            "Branch {branch} had diverged from origin/{branch} (the local branch was at {}, origin's at {}); nobody is at this runner to bring them together, so the local tip is kept at {}{changes} and the branch now continues from origin's{left}",
            git::short_commit(&reset.ours),
            git::short_commit(&reset.theirs),
            reset.backup
        );

        self.say(
            thread_id,
            EventKind::Status,
            &said,
            json!({ "caughtUp": true, "diverged": true, "backup": reset.backup, "changes": reset.changes }),
        );
    }

    /// Brings the branch of a tree at rest that the thread starts in up to origin's
    /// ([`git::catch_up_tree`]). A tree behind origin that could not be fast-forwarded is left as
    /// it is and the thread says so. A branch that has diverged from origin's is refused for a
    /// tree that changes hands (`own_tree` false), or on a headless runner backed up and reset to
    /// origin's, which the thread says; in the thread's own tree it is left as it is and the
    /// thread says so, with both commits named, so the next turn (or the person) can bring the
    /// two together from inside the thread.
    fn catch_up_resting_tree(&self, thread_id: i64, repo: &Path, tree: &Path, branch: &str, own_tree: bool) -> CoreResult<RestingTree> {
        let on_diverged = if own_tree { git::OnDiverged::Refuse } else { self.on_diverged() };

        match git::catch_up_tree(repo, tree, branch, on_diverged)? {
            git::TreeCatchUp::Kept => Ok(RestingTree::Kept),
            git::TreeCatchUp::Moved => Ok(RestingTree::CaughtUp),
            git::TreeCatchUp::ResetToOrigin(reset) => {
                self.say_reset(thread_id, branch, &reset);
                Ok(RestingTree::ResetToOrigin)
            }
            git::TreeCatchUp::Behind(said) => {
                self.say(thread_id, EventKind::Status, &said, json!({ "caughtUp": false }));
                Ok(RestingTree::Kept)
            }
            git::TreeCatchUp::Diverged(ours, theirs) if own_tree => {
                let said = format!(
                    "Branch {branch} has diverged from origin/{branch} (the tree is at {}, origin's at {}); nothing was reset, and this thread continues from the tree as it is. Bring the two together (merge or rebase) before the branch is pushed",
                    git::short_commit(&ours),
                    git::short_commit(&theirs)
                );

                self.say(thread_id, EventKind::Status, &said, json!({ "caughtUp": false, "diverged": true }));
                Ok(RestingTree::Kept)
            }
            git::TreeCatchUp::Diverged(ours, theirs) => Err(git::diverged_refusal(branch, &ours, &theirs)),
        }
    }

    /// The working tree of the thread, made on first use, and what the helper is told.
    fn prepare(&self, thread_id: i64) -> CoreResult<StartThread> {
        let thread = self.store.thread(thread_id)?;
        let private = self.store.thread_private(thread_id)?;
        let repo = PathBuf::from(&thread.repo_path);
        let existing = thread.worktree.as_ref().map(PathBuf::from).filter(|path| path.exists()).zip(thread.branch.clone());
        let (worktree, branch) = match existing {
            // Its own tree, at rest: the thread is started only from the queue, never while a
            // turn of it is under way. Brought up to origin's branch as a tree taken over is,
            // except that a branch that has diverged is not refused: the thread goes on from it.
            Some((worktree, branch)) => {
                if self.catch_up_resting_tree(thread.id, &repo, &worktree, &branch, true)? == RestingTree::CaughtUp {
                    let base_commit = base_after_catch_up(&repo, &branch, thread.base.as_deref(), thread.base_commit.clone());
                    let place = worktree.to_string_lossy().into_owned();

                    self.store.set_worktree(thread.id, Some(&place), Some(&branch), thread.base.as_deref(), base_commit.as_deref())?;
                    self.say(
                        thread.id,
                        EventKind::Status,
                        &format!("Working tree brought up to date with origin/{branch}"),
                        json!({ "worktree": place, "branch": branch, "continued": true, "caughtUp": true }),
                    );
                }

                (worktree, branch)
            }
            None => {
                let suggested = || hub_core::keys::suggest_branch_name(&thread.issue_key, &thread.issue_summary, &private.issue_type);
                let branch = thread.branch.clone().or(private.wanted_branch.clone()).unwrap_or_else(suggested);
                let holder = self.store.threads()?.into_iter().find(|other| {
                    other.id != thread.id
                        && other.repo_path == thread.repo_path
                        && other.branch.as_deref() == Some(branch.as_str())
                        && other.worktree.as_deref().is_some_and(|tree| Path::new(tree).exists())
                });

                match holder {
                    // One branch has one working tree. An earlier thread that is at rest hands
                    // its tree over; one that is working keeps it.
                    Some(other) if other.state.is_active() => {
                        return Err(CoreError::not_possible(format!(
                            "Thread #{} is already working on branch {branch}; stop it or wait for it",
                            other.id
                        )));
                    }
                    Some(other) => {
                        let place = other.worktree.clone().unwrap_or_default();
                        // The tree's branch as origin has it, as for a tree that is made (TEAM-126),
                        // before the tree changes hands: one that has diverged is refused, and the
                        // tree stays with the thread that had it; on a headless runner it is
                        // backed up and reset to origin's instead (TEAM-129).
                        let resting = self.catch_up_resting_tree(thread.id, &repo, Path::new(&place), &branch, false)?;
                        let caught_up = resting != RestingTree::Kept;
                        let base_commit = if caught_up {
                            base_after_catch_up(&repo, &branch, other.base.as_deref(), other.base_commit.clone())
                        } else {
                            other.base_commit.clone()
                        };

                        self.store.set_worktree(other.id, None, None, None, None)?;
                        self.store.set_worktree(thread.id, Some(&place), Some(&branch), other.base.as_deref(), base_commit.as_deref())?;
                        self.say(
                            other.id,
                            EventKind::Status,
                            &format!("Thread #{} continues in this thread's working tree.", thread.id),
                            Value::Null,
                        );
                        self.changed(other.id);

                        let caught_up_said = match resting {
                            RestingTree::Kept => String::new(),
                            RestingTree::CaughtUp => format!(", brought up to date with origin/{branch}"),
                            RestingTree::ResetToOrigin => format!(", reset to origin/{branch}"),
                        };

                        self.say(
                            thread.id,
                            EventKind::Status,
                            &format!("Working tree ready: continuing branch {branch} in the tree of thread #{}{caught_up_said}", other.id),
                            json!({ "worktree": place, "branch": branch, "continued": true, "caughtUp": caught_up }),
                        );

                        (PathBuf::from(place), branch)
                    }
                    None => {
                        let folder = self.config.worktrees_root.join(repo_folder_name(&repo)).join(format!(
                            "{}-t{}",
                            thread.issue_key.to_lowercase(),
                            thread.id
                        ));
                        let made = git::create_worktree_from(&repo, &folder, &branch, private.wanted_base.as_deref(), self.on_diverged())?;
                        let place = made.path.to_string_lossy().into_owned();
                        let how = if made.continued { "continuing branch" } else { "new branch" };
                        let caught_up = match &made.reset {
                            Some(_) => format!(", reset to origin/{}", made.branch),
                            None if made.caught_up => format!(", brought up to date with origin/{}", made.branch),
                            None => String::new(),
                        };

                        // Said first, so the backup is named even if the tree cannot be recorded.
                        if let Some(reset) = &made.reset {
                            self.say_reset(thread.id, &made.branch, reset);
                        }

                        self.store.set_worktree(thread.id, Some(&place), Some(&made.branch), Some(&made.base), Some(&made.base_commit))?;

                        self.say(
                            thread.id,
                            EventKind::Status,
                            &format!("Working tree ready: {how} {} from {}{caught_up}", made.branch, made.base),
                            json!({
                                "worktree": place,
                                "branch": made.branch,
                                "base": made.base,
                                "continued": made.continued,
                                "caughtUp": made.caught_up || made.reset.is_some(),
                            }),
                        );

                        (made.path, made.branch)
                    }
                }
            }
        };
        let access = git::write_access(&repo, &worktree, &branch)?;
        let cwd = std::fs::canonicalize(&worktree)?.to_string_lossy().into_owned();
        let sandboxed = self.config.sandbox_of(private.engine.as_deref()) == SandboxState::Available;
        let shell = sandboxed || self.config.allow_unsandboxed_shell;
        let excludes_file = policy::sandbox_excludes_file(&self.config.worktrees_root);
        let own = [repo.as_path(), worktree.as_path(), excludes_file.as_path()];
        let of_others = self.config.unattended.iter().flat_map(|unattended| {
            unattended.shared_roots.iter().flat_map(|(root, depth)| policy::others_under(root, *depth, &own)).collect::<Vec<_>>()
        });
        let unreadable: Vec<String> =
            self.config.private_paths.iter().cloned().chain(of_others).map(|path| path.to_string_lossy().into_owned()).collect();
        let mut denied: Vec<String> = policy::DENIED_TOOLS.iter().map(|tool| (*tool).to_string()).collect();

        denied.extend(policy::read_denials(&unreadable));

        if !sandboxed {
            // Bubblewrap works, and Claude Code's sandbox needs more than it.
            let its_own = self.config.sandbox == SandboxState::Available;
            let note = match (its_own, shell) {
                (false, true) => "This system has no sandbox for shell commands; the shell runs unconfined because the settings allow it.",
                (false, false) => "This system has no sandbox for shell commands, so this thread works without a shell.",
                (true, true) => "Claude Code's sandbox does not start on this system; the shell runs unconfined because the settings allow it.",
                (true, false) => "Claude Code's sandbox does not start on this system, so this thread works without a shell.",
            };

            self.say(thread.id, EventKind::Status, note, Value::Null);
        }

        let thread = self.store.thread(thread_id)?;
        let prompt = match (&thread.session_id, private.next_prompt) {
            (Some(_), Some(said)) => said,
            (Some(_), None) => CONTINUE.to_string(),
            (None, Some(said)) => format!("{}\n\n{said}", private.first_prompt),
            (None, None) => private.first_prompt,
        };
        let rules = match policy::repository_instructions(&worktree) {
            Some(own) => format!("{}\n\n# The repository's own instructions (CLAUDE.md)\n\n{own}", policy::rules(thread.kind, shell)),
            None => policy::rules(thread.kind, shell),
        };
        let mut env = BTreeMap::new();

        // The thread's git must not take the sandbox's placeholder files for its own work.
        if let Some(excludes) = sandboxed.then(|| policy::sandbox_excludes(&self.config.worktrees_root, git::global_excludes().as_deref())).flatten()
        {
            env.insert("GIT_CONFIG_COUNT".to_string(), "2".to_string());
            env.insert("GIT_CONFIG_KEY_0".to_string(), "core.excludesFile".to_string());
            env.insert("GIT_CONFIG_VALUE_0".to_string(), excludes.to_string_lossy().into_owned());
            // The packs are closed to the thread, so git must not try to repack on its own.
            env.insert("GIT_CONFIG_KEY_1".to_string(), "gc.auto".to_string());
            env.insert("GIT_CONFIG_VALUE_1".to_string(), "0".to_string());
        }

        if let Some(author) = self.host.commit_author(&thread) {
            env.extend(author.variables().map(|(name, value)| (name.to_string(), value.to_string())));
        }

        Ok(StartThread {
            engine: private.engine.clone(),
            thread: thread.id,
            prompt,
            cwd: cwd.clone(),
            model: thread.model.clone(),
            resume: thread.session_id.clone(),
            max_turns: self.config.max_turns,
            rules,
            allowed_tools: match self.config.unattended {
                Some(_) => policy::confined_tools(thread.kind, &cwd, shell),
                None => policy::allowed_tools(thread.kind, &cwd, shell),
            },
            denied_tools: denied,
            sandbox: sandboxed.then_some(SandboxPolicy { writable: access.writable, protected: access.protected, unreadable }),
            hub_tools: self.host.hub_tools(&thread),
            commit_tool: !shell && policy::writes_files(thread.kind),
            env,
        })
    }

    async fn launch(self: &Arc<Self>, thread_id: i64) -> CoreResult<()> {
        // Picked before the working tree is made: a thread no helper here can run starts nothing.
        let engine = self.store.thread_private(thread_id)?.engine;
        let helper = self
            .helpers()
            .for_engine(engine.as_deref())
            .map_err(|error| CoreError::not_possible(format!("This thread cannot start: {error}")))?
            .clone();
        let inner = Arc::clone(self);

        // Outside the turn below: the fetch waits on the network, and other threads start meanwhile.
        tokio::task::spawn_blocking(move || inner.fetch_first(thread_id)).await?;

        // One thread at a time from here: a tree at rest is handed to one thread only, and the
        // Codex sign-in is lent to one turn at a time.
        let _turn = self.start_lock.lock().await;

        // Stopped while its clone was fetched: nothing is made and nothing starts.
        if !self.is_running(thread_id) {
            return Ok(());
        }

        let inner = Arc::clone(self);
        let mut start = tokio::task::spawn_blocking(move || inner.prepare(thread_id)).await??;

        if !self.is_running(thread_id) {
            return Ok(());
        }

        let thread = self.store.thread(thread_id)?;
        let own_key = self.host.model_key(&thread).map_err(CoreError::not_possible)?;
        // The run's provider, key, address and model, as the helper's variables (TEAM-36; Codex's
        // OpenAI key, TEAM-37). Worked out before anything starts: a run the engine's helper
        // cannot do with that key fails here, and no key goes to a helper of another provider.
        let engine_id = crate::helpers::engine_or_default(engine.as_deref());
        let for_the_run = own_key
            .as_ref()
            .map(|key| match engine_id {
                crate::protocol::DEFAULT_ENGINE => {
                    let env = providers::claude_code_env(key, &thread.model)?;

                    // A gateway's thread asks for the model every alias was pointed at, never for
                    // an alias or a spelling Claude Code might pass on as it is. The thread keeps
                    // that model, so that its run tells the server the model the gateway was
                    // really asked for, not the alias (TEAM-99); mapping it again is a no-op.
                    if key.provider != providers::ANTHROPIC {
                        start.model = providers::provider_model(&key.provider, &thread.model)?;

                        if start.model != thread.model {
                            self.store.set_model(thread_id, &start.model).map_err(|error| error.to_string())?;
                        }
                    }

                    Ok(env)
                }
                policy::CODEX_ENGINE => providers::codex_env(key),
                other => Err(format!("This runner hands a model key only to the Claude Code and Codex helpers, and this run is for {other}.")),
            })
            .transpose()
            .map_err(CoreError::not_possible)?;
        // Codex on the person's own sign-in gets a copy of it for this turn alone, wiped once the
        // helper has exited (TEAM-100, `codex_login`).
        let sign_in = crate::codex_login::lease_for(self.config.codex_sign_in.as_ref(), engine_id, thread_id).map_err(CoreError::not_possible)?;
        let mut command = Command::new(&helper.program);

        // On unix a turn task that is dropped ends the turn through `Started` instead: a killed
        // keeper would leave the turn's processes to the system (TEAM-94).
        command.args(&helper.arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(cfg!(not(unix)));

        // The agent and its shell inherit the helper's environment. Beside a person, that is
        // theirs without the app's own token and the usual tokens of code hosts and clouds.
        // Where nobody watches, it is made from nothing: a short list of names, the helper's
        // own home and the model provider's key.
        match &self.config.unattended {
            Some(unattended) => {
                command.env_clear();

                for name in policy::PASSED_TO_A_HEADLESS_HELPER {
                    if let Some(value) = std::env::var_os(name) {
                        command.env(name, value);
                    }
                }

                command.env("HOME", &unattended.helper_home);
                command.envs(&self.config.env);

                // Last, so that neither the runner's own `ANTHROPIC_BASE_URL` nor anything added
                // above sends a run's key elsewhere than the run's provider.
                match for_the_run {
                    Some(variables) => {
                        command.envs(variables);
                    }
                    // The runner's own key is an Anthropic one: it is never given to another
                    // engine's helper, under its variable or any other.
                    None => {
                        if let Some(key) = unattended.model_key.as_ref().filter(|_| engine_id == crate::protocol::DEFAULT_ENGINE) {
                            command.env(policy::MODEL_KEY_VARIABLE, key.expose());
                        }
                    }
                }
            }
            None => {
                command.envs(&self.config.env);

                for name in policy::WITHHELD_VARIABLES {
                    command.env_remove(name);
                }

                // Never so far: the desktop app is given no key and works with the person's own
                // Claude sign-in (`Core::model_key_of`).
                command.envs(for_the_run.into_iter().flatten());
            }
        }

        if let Some(lease) = &sign_in {
            lease.apply(&mut command);
        }

        #[cfg(unix)]
        command.process_group(0);

        // Whatever the turn starts stays below the keeper, wherever its session or group, and
        // ends with the turn (TEAM-94).
        let keeper = crate::process_tree::keep_the_tree(&mut command)
            .map_err(|error| CoreError::not_possible(format!("The agent helper could not be started ({}): {error}", helper.program)))?;
        let child = command
            .spawn()
            .map_err(|error| CoreError::not_possible(format!("The agent helper could not be started ({}): {error}", helper.program)))?;
        let pid = child.id();
        let group = tokio::task::spawn_blocking(move || keeper.helper()).await.ok().flatten().or(pid);
        let ending = pid.map(|pid| Arc::new(crate::process_tree::Ending::new(pid, group.unwrap_or(pid))));
        let mut started = Started { child, ending: ending.clone() };
        let mut stdin = started.child.stdin.take().ok_or_else(|| CoreError::not_possible("The agent helper has no input"))?;
        let stdout = started.child.stdout.take().ok_or_else(|| CoreError::not_possible("The agent helper has no output"))?;
        let stderr = started.child.stderr.take();
        let (to_helper, mut outbox) = mpsc::unbounded_channel::<ToSidecar>();
        let (exited_tx, exited) = watch::channel(false);
        let stopping = Arc::new(AtomicBool::new(false));
        let complaints = Arc::new(Mutex::new(VecDeque::<String>::new()));

        tokio::spawn(async move {
            while let Some(message) = outbox.recv().await {
                let Ok(mut line) = serde_json::to_string(&message) else { continue };

                line.push('\n');

                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let complaining = stderr.map(|stderr| {
            let kept = Arc::clone(&complaints);

            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();

                while let Ok(Some(line)) = lines.next_line().await {
                    let mut kept = kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

                    if kept.len() == KEPT_ERROR_LINES {
                        kept.pop_front();
                    }

                    kept.push_back(line);
                }
            })
        });

        let _ = to_helper.send(ToSidecar::Start(Box::new(start)));
        let _ = self.store.set_next_prompt(thread_id, None);
        self.running().insert(thread_id, Running { to_helper: to_helper.clone(), pid, ending, stopping: Arc::clone(&stopping), exited });

        let inner = Arc::clone(self);

        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut finished = false;

            loop {
                let line = if finished {
                    // The turn is over; a helper that lingers is not waited for.
                    match tokio::time::timeout(inner.config.stop_grace, lines.next_line()).await {
                        Ok(line) => line,
                        Err(_) => break,
                    }
                } else {
                    lines.next_line().await
                };
                let Ok(Some(line)) = line else { break };
                let Ok(message) = serde_json::from_str::<FromSidecar>(&line) else { continue };

                match message {
                    FromSidecar::Ready { .. } => {}
                    FromSidecar::Event { event } => finished |= inner.on_event(thread_id, event),
                    FromSidecar::Request { request, tool, input } => inner.answer(thread_id, request, tool, input, to_helper.clone()),
                }
            }

            if let Some(ending) = &started.ending {
                ending.end();
            }

            // The keeper ends what is left of the turn and exits; one that does not is killed.
            let status = match tokio::time::timeout(crate::process_tree::KEEPER_WAIT, started.child.wait()).await {
                Ok(status) => status.ok(),
                Err(_) => {
                    if let Some(pid) = pid {
                        kill_group(pid);
                    }

                    started.child.wait().await.ok()
                }
            };

            // Nothing of the turn runs any more: its copy of the sign-in is handed back and wiped.
            drop(sign_in);

            // What the helper wrote last is still on its way through the pipe.
            if let Some(complaining) = complaining {
                let _ = tokio::time::timeout(Duration::from_millis(500), complaining).await;
            }

            let complaint = complaints.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().cloned().collect::<Vec<_>>().join("\n");

            // Before the thread may start again (`may_start`): its state is still the one this turn left.
            inner.on_exit(thread_id, stopping.load(Ordering::SeqCst), status.and_then(|status| status.code()), &complaint);
            inner.running().remove(&thread_id);

            let _ = exited_tx.send(true);

            inner.pump().await;
        });

        Ok(())
    }

    fn answer(self: &Arc<Self>, thread_id: i64, request: u64, tool: String, input: Value, to_helper: mpsc::UnboundedSender<ToSidecar>) {
        let inner = Arc::clone(self);

        tokio::spawn(async move {
            let outcome = tokio::task::spawn_blocking(move || {
                let thread = inner.store.thread(thread_id).map_err(|error| error.to_string())?;
                let result = inner.host.call_tool(&thread, &tool, &input);

                inner.changed(thread_id);
                result
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
            let (ok, result) = match outcome {
                Ok(result) => (true, result),
                Err(reason) => (false, Value::String(reason)),
            };

            let _ = to_helper.send(ToSidecar::Reply { request, ok, result });
        });
    }

    /// Records what the agent did. True when the turn is over.
    fn on_event(&self, thread_id: i64, event: AgentEvent) -> bool {
        match event {
            AgentEvent::Session { session_id } => {
                let _ = self.store.set_session(thread_id, &session_id);

                false
            }
            AgentEvent::Assistant { text } => {
                self.say(thread_id, EventKind::Message, &text, Value::Null);

                false
            }
            AgentEvent::Tool { name, detail } => {
                self.say(thread_id, EventKind::Tool, format!("{name} {detail}").trim(), json!({ "name": name, "detail": detail }));

                false
            }
            AgentEvent::Notice { text } => {
                self.say(thread_id, EventKind::Status, &text, Value::Null);

                false
            }
            AgentEvent::Error { message } => {
                self.note_usage_limit(thread_id, &message);
                self.fail(thread_id, [&message; 2]);

                true
            }
            AgentEvent::Result { ok, summary, cost_usd, turns, input_tokens, output_tokens } => {
                let _ = self.store.record_result(
                    thread_id,
                    &summary,
                    input_tokens.unwrap_or(0),
                    output_tokens.unwrap_or(0),
                    cost_usd.unwrap_or(0.0),
                    i64::from(turns.unwrap_or(0)),
                );
                let Ok(thread) = self.store.thread(thread_id) else { return true };
                let said_meanwhile = self.store.thread_private(thread_id).is_ok_and(|private| private.next_prompt.is_some());
                let next = match (said_meanwhile, thread.pending_question, ok) {
                    // The person answered while the agent was still finishing its turn.
                    (true, _, _) => ThreadState::Queued,
                    (false, true, _) => ThreadState::Waiting,
                    (false, false, true) => ThreadState::Done,
                    (false, false, false) => ThreadState::Failed,
                };

                if !ok {
                    self.note_usage_limit(thread_id, &summary);
                    self.say(thread_id, EventKind::Error, &summary, Value::Null);
                }

                if self.store.move_thread(thread_id, &[ThreadState::Running], next).unwrap_or(false) {
                    let key = &thread.issue_key;

                    match next {
                        ThreadState::Waiting => {
                            self.notify(&thread, [format!("{key} is waiting for your answer"), format!("{key} czeka na Twoją odpowiedź")], &summary)
                        }
                        ThreadState::Failed => self.notify(&thread, failed(key), &summary),
                        ThreadState::Queued => {}
                        _ if thread.pending_proposals > 0 => {
                            self.notify(&thread, [format!("{key} has proposals to decide"), format!("{key} ma propozycje do decyzji")], &summary)
                        }
                        _ => self.notify(&thread, [format!("{key} is done"), format!("{key}: wątek gotowy")], &summary),
                    }
                }

                self.changed(thread_id);

                true
            }
        }
    }

    fn on_exit(&self, thread_id: i64, stopped: bool, code: Option<i32>, complaint: &str) {
        if stopped {
            // Waiting too: stopped after the agent asked and before its helper was gone.
            if self
                .store
                .move_thread(thread_id, &[ThreadState::Running, ThreadState::Queued, ThreadState::Waiting], ThreadState::Stopped)
                .unwrap_or(false)
            {
                self.say(thread_id, EventKind::Status, STOPPED, Value::Null);
            }

            self.changed(thread_id);

            return;
        }

        let still_running = self.store.thread(thread_id).is_ok_and(|thread| thread.state == ThreadState::Running);

        if still_running {
            let [code, polish_code] = match code {
                Some(code) => [format!("exit code {code}"), format!("kod wyjścia {code}")],
                None => ["killed".to_string(), "przerwany".to_string()],
            };
            let detail = if complaint.is_empty() { String::new() } else { format!("\n{complaint}") };

            self.fail(
                thread_id,
                [
                    &format!("The agent process ended without a result ({code}).{detail}"),
                    &format!("Proces agenta zakończył się bez wyniku ({polish_code}).{detail}"),
                ],
            );
        }
    }

    /// Boxed on purpose: a thread that ends starts the next one, and starting one spawns the
    /// task that will run this again, so the future's type has to be closed somewhere.
    fn pump(self: &Arc<Self>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let inner = Arc::clone(self);

        Box::pin(async move { inner.pump_now().await })
    }

    fn helpers(&self) -> Helpers {
        self.helpers.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// A thread waits while the helper of its last turn is still ending: a person may answer the
    /// moment the agent has asked, and the end of that helper would be taken for the end of the new
    /// turn (TEAM-226). A turn on the person's Codex sign-in waits while another turn holds a copy of
    /// it, also one of the same thread: a renewal in one would spend the refresh token the other holds
    /// (TEAM-100). The turn that ends, and gives its copy back, starts the queue again.
    fn may_start(&self, thread_id: i64) -> bool {
        if self.running().contains_key(&thread_id) {
            return false;
        }

        // A thread left by the runner's last start waits for the helper being fetched (TEAM-222).
        if self.store.thread_private(thread_id).is_ok_and(|private| self.helpers().is_coming(private.engine.as_deref())) {
            return false;
        }

        let on_the_sign_in =
            |id: i64| self.store.thread_private(id).is_ok_and(|private| crate::helpers::engine_or_default(private.engine.as_deref()) == crate::codex_login::ENGINE);
        // A thread still starting takes its copy only once its tree is made.
        let lent = |sign_in: &Arc<crate::codex_login::CodexSignIn>| {
            let starting: Vec<i64> = self.starting().iter().copied().collect();

            sign_in.lent() || starting.into_iter().any(on_the_sign_in)
        };

        !(self.config.codex_sign_in.as_ref().is_some_and(lent) && on_the_sign_in(thread_id))
    }

    /// Starts a thread the pump moved to `Running`, on a task of its own: the fetch of its clone
    /// can take a minute and a half, and the pump does not wait for it (TEAM-126). The thread is
    /// `starting` until its helper runs or its start ended otherwise, so that the pump neither
    /// starts it twice (stopped and resumed meanwhile) nor misses a Codex turn on the sign-in.
    /// Either way the queue is looked at again.
    fn start(self: &Arc<Self>, thread_id: i64) {
        let inner = Arc::clone(self);

        tokio::spawn(async move {
            let launched = inner.launch(thread_id).await;

            if let Err(error) = launched {
                // A thread stopped meanwhile is not failed: the person ended it.
                if inner.is_running(thread_id) {
                    inner.fail(thread_id, [&error.to_string(); 2]);
                }
            }

            inner.starting().remove(&thread_id);
            inner.pump().await;
        });
    }

    async fn pump_now(self: &Arc<Self>) {
        let _turn = self.pump_lock.lock().await;

        loop {
            let working = self.store.threads_in(ThreadState::Running).map(|threads| threads.len()).unwrap_or(usize::MAX);

            if working >= self.max_running.load(Ordering::SeqCst) {
                break;
            }

            let starting: HashSet<i64> = self.starting().clone();
            let Some(next) = self
                .store
                .threads_in(ThreadState::Queued)
                .ok()
                .and_then(|queued| queued.into_iter().find(|thread| !starting.contains(&thread.id) && self.may_start(thread.id)))
            else {
                break;
            };

            if !self.store.move_thread(next.id, &[ThreadState::Queued], ThreadState::Running).unwrap_or(false) {
                break;
            }

            self.starting().insert(next.id);
            self.changed(next.id);
            self.start(next.id);
        }
    }
}

impl Runtime {
    pub fn new(store: Arc<Store>, config: RuntimeConfig, host: Arc<dyn Host>, events: broadcast::Sender<AppEvent>) -> Self {
        let max_running = AtomicUsize::new(config.max_running.max(1));
        let helpers = std::sync::RwLock::new(config.helpers.clone());

        Self {
            inner: Arc::new(Inner {
                store,
                config,
                helpers,
                max_running,
                host,
                events,
                running: Mutex::new(HashMap::new()),
                pump_lock: tokio::sync::Mutex::new(()),
                starting: Mutex::new(HashSet::new()),
                start_lock: tokio::sync::Mutex::new(()),
                fetches: Mutex::new(HashMap::new()),
                activity: Arc::new(Notify::new()),
            }),
        }
    }

    pub fn activity(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.activity)
    }

    pub fn set_max_running(&self, limit: usize) {
        self.inner.max_running.store(limit.max(1), Ordering::SeqCst);
        self.kick();
    }

    /// Threads the last run of the app left working have no process any more.
    pub fn recover(&self) -> CoreResult<()> {
        for thread in self.inner.store.threads_in(ThreadState::Running)? {
            self.inner.store.move_thread(thread.id, &[ThreadState::Running], ThreadState::Stopped)?;
            self.inner.say(thread.id, EventKind::Status, INTERRUPTED, Value::Null);
        }

        self.kick();

        Ok(())
    }

    /// Starts whatever is queued and has a free slot, without waiting for it.
    pub fn kick(&self) {
        let inner = Arc::clone(&self.inner);

        tokio::spawn(async move { inner.pump().await });
    }

    /// The helper that runs `engine` here (none: the default engine), or why there is none.
    pub fn helper_for(&self, engine: Option<&str>) -> CoreResult<crate::helpers::Helper> {
        self.inner.helpers().for_engine(engine).cloned()
    }

    /// The engines this runner has a helper for, the default one among them.
    pub fn engines(&self) -> Vec<String> {
        self.inner.helpers().engines().into_iter().map(String::from).collect()
    }

    /// The helper of each engine now.
    pub fn helpers(&self) -> Helpers {
        self.inner.helpers()
    }

    /// Changes the helpers threads start with from now on (TEAM-117: Codex found once the agent
    /// runtime's helper folder is placed). A thread working now keeps the process it has.
    pub fn set_helpers(&self, helpers: Helpers) {
        *self.inner.helpers.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = helpers;
    }

    /// A new thread, queued. It starts as soon as a slot is free.
    pub fn enqueue(&self, seed: &ThreadSeed) -> CoreResult<Thread> {
        let thread = self.inner.store.add_thread(seed)?;

        self.inner.changed(thread.id);
        self.kick();

        Ok(thread)
    }

    /// The process id of the thread's helper while it works: on Linux its keeper, which leads
    /// a process group of its own and ends only once every process of the turn is gone
    /// (`process_tree`); elsewhere the helper, which leads a process group of its own.
    pub fn helper_pid(&self, thread_id: i64) -> Option<u32> {
        self.inner.running().get(&thread_id).and_then(|running| running.pid)
    }

    pub fn is_working(&self, thread_id: i64) -> bool {
        self.inner.running().contains_key(&thread_id)
    }

    /// Stops a thread. Returns once its process is gone: asked first, killed after the grace
    /// period, together with everything it started (on Linux: everything below its keeper).
    pub async fn stop(&self, thread_id: i64) -> CoreResult<Thread> {
        let inner = &self.inner;
        let handle = inner
            .running()
            .get(&thread_id)
            .map(|running| (running.to_helper.clone(), running.ending.clone(), Arc::clone(&running.stopping), running.exited.clone()));

        match handle {
            Some((to_helper, ending, stopping, mut exited)) => {
                stopping.store(true, Ordering::SeqCst);

                let _ = to_helper.send(ToSidecar::Stop);
                let ended = tokio::time::timeout(inner.config.stop_grace, exited.wait_for(|gone| *gone)).await.is_ok();

                if !ended {
                    // Nothing, should the turn's task have ended the processes itself: it may
                    // have collected the keeper since, and its pid be another process's.
                    if let Some(ending) = ending {
                        ending.end();
                    }

                    let _ = tokio::time::timeout(Duration::from_secs(10), exited.wait_for(|gone| *gone)).await;
                }
            }
            None => {
                if inner.store.move_thread(thread_id, &[ThreadState::Queued, ThreadState::Running, ThreadState::Waiting], ThreadState::Stopped)? {
                    inner.say(thread_id, EventKind::Status, STOPPED, Value::Null);
                    inner.changed(thread_id);
                }
            }
        }

        inner.store.thread(thread_id)
    }

    /// Puts a thread that is not working back in the queue, in the same session. `message` is
    /// what the person says to it; `mirrored` tells whether the server already has that text.
    pub fn resume(&self, thread_id: i64, message: Option<&str>, mirrored: bool) -> CoreResult<Thread> {
        let inner = &self.inner;
        let message = message.map(str::trim).filter(|message| !message.is_empty());

        if let Some(message) = message {
            if let Ok(event) = inner.store.add_event(thread_id, EventKind::Answer, message, &Value::Null, mirrored) {
                inner.emit(AppEvent::ThreadEvent { thread_id, event });
            }

            inner.store.set_next_prompt(thread_id, Some(message))?;
        }

        // A working thread hears it when its turn ends; a queued one when it starts.
        if inner.store.thread(thread_id)?.state.is_active() {
            return inner.store.thread(thread_id);
        }

        let from = [ThreadState::Waiting, ThreadState::Done, ThreadState::Failed, ThreadState::Stopped];

        if inner.store.move_thread(thread_id, &from, ThreadState::Queued)? {
            inner.say(thread_id, EventKind::Status, "Resumed.", Value::Null);
            inner.changed(thread_id);
            self.kick();
        }

        inner.store.thread(thread_id)
    }

    /// Removes the thread's working tree; the branch and the thread's record stay. Git refuses
    /// while the tree holds uncommitted changes, and that refusal is passed on.
    pub async fn remove_worktree(&self, thread_id: i64) -> CoreResult<Thread> {
        let thread = self.inner.store.thread(thread_id)?;

        if thread.state.is_active() || self.is_working(thread_id) {
            return Err(CoreError::not_possible("Stop the thread before removing its working tree"));
        }

        if let Some(worktree) = thread.worktree.clone() {
            let repo = PathBuf::from(&thread.repo_path);

            tokio::task::spawn_blocking(
                move || if Path::new(&worktree).exists() { git::remove_worktree(&repo, Path::new(&worktree)) } else { Ok(()) },
            )
            .await??;
            self.inner.store.set_worktree(thread_id, None, None, None, None)?;
            self.inner.say(thread_id, EventKind::Status, "Working tree removed; the branch is kept.", Value::Null);
            self.inner.changed(thread_id);
        }

        self.inner.store.thread(thread_id)
    }

    /// Waits until no thread is working or queued.
    pub async fn wait_idle(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;

        loop {
            let busy = [ThreadState::Queued, ThreadState::Running]
                .iter()
                .any(|state| self.inner.store.threads_in(*state).map(|threads| !threads.is_empty()).unwrap_or(false));

            if !busy && self.inner.running().is_empty() && self.inner.starting().is_empty() {
                return true;
            }

            if tokio::time::Instant::now() >= deadline {
                return false;
            }

            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
}
