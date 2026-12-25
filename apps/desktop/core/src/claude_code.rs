//! Claude Code on a cloud runner whose image does not carry it (TEAM-222). The published image
//! has the helper's source and its lock file, not the Claude Agent SDK, whose licence says nothing
//! about passing it on. The runner fetches the locked version from npm on its first start, into
//! its data folder (`agent_runtime`), and announces Claude Code once all of it is there. It takes
//! Codex runs and test jobs meanwhile. An image that carries the SDK has nothing to fetch.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::agent_runtime::{Failure, Npm, Plan, SDK};
use crate::app::{Core, OpenOptions};
use crate::config;
use crate::helpers::{Absent, Helper};
use crate::protocol::DEFAULT_ENGINE;
use crate::runner::say;

/// Why Claude Code is not announced while npm works on it.
const COMING: &str = "it is being fetched from the npm registry";
/// The same on a runner that would never start it.
const NOT_NEEDED: &str = "this image does not carry it, and this runner takes no runs for it, so it was not fetched";

/// How long npm gets: a slow line, not a registry that never answers.
const WITHIN: Duration = Duration::from_secs(20 * 60);
/// How long until a failed download is tried again.
const AGAIN_AFTER: Duration = Duration::from_secs(15 * 60);

/// Opens the core with the Claude Code an earlier start fetched, or without it. Returns what is
/// still to be brought (`Fetched::bring`).
pub fn prepare(options: &mut OpenOptions, data: &Path) -> Option<Fetched> {
    let headless = options.headless.as_ref()?;
    let is_needed = !headless.kinds.is_empty() && headless.engines.as_ref().is_none_or(|engines| engines.iter().any(|engine| engine == DEFAULT_ENGINE));
    let named = || Helper::from_command_line(&std::env::var(config::SIDECAR_VARIABLE).ok()?);
    let fetched = Fetched::needed_by(&options.helper.clone().map(Helper::from).or_else(named)?, data)?;

    if !is_needed {
        options.claude_code_absent = Some(Absent { why: NOT_NEEDED.to_string(), coming: false });

        return None;
    }

    if let Some(helper) = fetched.here() {
        say(&format!("Claude Code was fetched by an earlier start and is in {}: nothing to download.", fetched.plan.folder().display()));
        options.helper = Some((helper.program, helper.arguments));

        return None;
    }

    options.claude_code_absent = Some(Absent { why: COMING.to_string(), coming: true });

    Some(fetched)
}

/// The agent's helper of an image without the Claude Agent SDK, and where the SDK goes.
#[derive(Debug, Clone)]
pub struct Fetched {
    plan: Plan,
    npm: Npm,
    helper: Helper,
}

impl Fetched {
    /// None when there is nothing to fetch: the SDK is installed beside the script `helper` runs,
    /// or the helper is something else than `<folder>/src/main.ts` with its lock file.
    fn needed_by(helper: &Helper, data: &Path) -> Option<Self> {
        let script = helper.arguments.iter().position(|argument| argument.ends_with("/src/main.ts"))?;
        let folder = Path::new(&helper.arguments[script]).parent()?.parent()?;

        if folder.join(SDK).is_file() {
            return None;
        }

        let plan = Plan::new(folder, data).ok()?;
        let mut helper = helper.clone();

        helper.arguments[script] = plan.script().display().to_string();

        Some(Self { npm: Npm::for_node(&helper.program).with_a_cache_of_its_own(), plan, helper })
    }

    /// The helper to start threads with, when an earlier start fetched all of it: it takes this
    /// image's own source with it and needs no network.
    fn here(&self) -> Option<Helper> {
        self.close_to_others();

        (self.plan.is_complete() && self.plan.place_helper().is_ok()).then(|| self.helper.clone())
    }

    /// Only the runner gets into the folder: a test job runs a repository's own code as another
    /// user, and what is here is what the runner executes next.
    fn close_to_others(&self) {
        let _ = std::fs::create_dir_all(self.plan.root());

        config::private_to_owner(self.plan.root());
    }

    fn fetch(&self, given_up: &dyn Fn() -> Option<String>) -> Result<Helper, Failure> {
        self.close_to_others();
        self.plan.install_unless(&self.npm, given_up, &mut |_| {})?;

        Ok(self.helper.clone())
    }

    /// Fetches it beside everything else the runner does, again and again until it is there, and
    /// tells the core how it went. Ends npm and itself when the runner is asked to stop.
    pub async fn bring(self, core: Arc<Core>, mut stopped: watch::Receiver<bool>) {
        while !*stopped.borrow() {
            say(&format!(
                "Claude Code is not in this image: fetching the version its lock file names from the npm registry into {}. The next starts need no download while the volume is kept.",
                self.plan.folder().display()
            ));

            let (fetched, asked, began) = (self.clone(), stopped.clone(), Instant::now());
            let outcome = tokio::task::spawn_blocking(move || {
                fetched.fetch(&|| match () {
                    () if *asked.borrow() => Some("the runner was asked to stop.".to_string()),
                    () if began.elapsed() > WITHIN => Some(format!("npm did not finish within {} minutes.", WITHIN.as_secs() / 60)),
                    () => None,
                })
            })
            .await;

            if *stopped.borrow() {
                return;
            }

            let failure = match outcome {
                Ok(Ok(helper)) => {
                    core.claude_code_here(helper);
                    say(&format!("Claude Code is here after {} s and is announced from now on.", began.elapsed().as_secs()));

                    return;
                }
                Ok(Err(failure)) => failure,
                Err(error) => Failure { reason: [error.to_string(), error.to_string()], detail: String::new() },
            };
            let why = format!("it could not be fetched: {}", failure.reason[0]);

            core.claude_code_missing(&why);
            say(&format!("Claude Code is not announced: {why} Everything else goes on; the next try is in {} minutes.", AGAIN_AFTER.as_secs() / 60));
            failure.detail.lines().for_each(|line| say(&format!("  npm: {line}")));

            tokio::select! {
                _ = stopped.changed() => return,
                () = tokio::time::sleep(AGAIN_AFTER) => {}
            }
        }
    }
}
