//! The core without a person at it (docs/cloud-runner.md): configured from the environment,
//! with clones it makes itself, and with everything that leaves the machine decided on the
//! web. This file reads the configuration and says how the core is opened; what a headless
//! runner then does differently lives where the desktop app does the same thing by hand
//! (`app.rs`), so there is one runner and not two.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::app::OpenOptions;
use crate::config::{self, Paths};
use crate::jobs::JobUser;
use crate::model::Settings;
use crate::repos;
use crate::runs::{CommitAuthor, RunKind, RUNNER_KINDS};
use crate::secrets::{MemoryKeychain, Secret, TOKEN_VARIABLE};

pub const URL_VARIABLE: &str = "TEAM_HUB_URL";
pub const GITHUB_TOKEN_VARIABLE: &str = "GITHUB_TOKEN";
pub const MODEL_KEY_VARIABLE: &str = crate::policy::MODEL_KEY_VARIABLE;
pub const DEFAULT_NAME: &str = "Cloud runner";
pub const DEFAULT_DATA_DIR: &str = "/data";
pub const DEFAULT_JOB_USER: &str = "job";
/// Names the engines the runner announces (docs/cloud-runner.md).
pub const ENGINES_VARIABLE: &str = "RUNNER_ENGINES";
/// The engines a cloud runner can announce: those whose helper the image carries
/// (docs/engines-and-providers.md). `RUNNER_ENGINES` names some of them.
pub const CLOUD_ENGINES: [&str; 2] = [crate::protocol::DEFAULT_ENGINE, crate::policy::CODEX_ENGINE];

/// The variables that hold a secret. The runner reads them once and then removes them from
/// its own environment, so no process it starts can find them there. `GITHUB_TOKEN` is no
/// longer read (git access comes with each piece of work), but one left in a deployment's
/// variables is still taken out of the environment.
pub const SECRET_VARIABLES: [&str; 3] = [TOKEN_VARIABLE, GITHUB_TOKEN_VARIABLE, MODEL_KEY_VARIABLE];

/// Where a headless runner keeps things under its data folder, beside the core's own state
/// and working trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
    /// One clone per repository: `repos/<owner>/<name>`.
    pub repos: PathBuf,
    /// One folder per test job, removed when the job ends.
    pub jobs: PathBuf,
    /// The lock of each job's folder (`jobs::JobLock`), the runner's alone.
    pub job_locks: PathBuf,
    /// The browsers test suites install, kept between jobs.
    pub browsers: PathBuf,
    /// The AI SDK packages an exploration with the organization's model needs and the suite may
    /// lack (docs/e2e-jobs.md → "Exploring the app"): the runner's own, kept between jobs, which
    /// a job run as another user reads and cannot change.
    pub model_packages: PathBuf,
    /// The home of the agent helper: its sessions, so a thread can be resumed.
    pub helper_home: PathBuf,
}

impl Folders {
    pub fn under(root: &Path) -> Self {
        Self {
            repos: root.join("repos"),
            jobs: root.join("jobs"),
            job_locks: root.join("job-locks"),
            browsers: root.join("browsers"),
            model_packages: root.join("model-packages"),
            helper_home: root.join("agent-home"),
        }
    }

    /// Makes the folders. The clones and the helper's home are the runner's alone; the jobs
    /// folder can be passed through, so a job's own user reaches the folder it owns.
    pub fn create(&self) -> std::io::Result<()> {
        for folder in [&self.repos, &self.jobs, &self.job_locks, &self.browsers, &self.helper_home] {
            std::fs::create_dir_all(folder)?;
        }

        config::private_to_owner(&self.repos);
        config::private_to_owner(&self.job_locks);
        config::private_to_owner(&self.helper_home);
        config::passable(&self.jobs);

        Ok(())
    }
}

/// How the core is opened for a runner nobody sits at.
#[derive(Debug, Clone)]
pub struct Headless {
    pub server_url: String,
    pub name: String,
    /// The run kinds it takes; empty when it has no model key and only runs test jobs.
    pub kinds: Vec<RunKind>,
    /// None: every project the person can edit.
    pub projects: Option<Vec<String>>,
    pub max_running: u32,
    pub allow_shell: bool,
    pub model_key: Option<Secret>,
    /// The team's runner: it holds no model key of its own and is given each person's with
    /// their work (docs/runners.md § Shared runners).
    pub shared: bool,
    /// It signs in with a credential of its own, not with a person's API token: the server says
    /// which id it goes by and what it may do.
    pub credential: bool,
    /// Where `owner/name` is cloned from.
    pub git_base: String,
    pub folders: Folders,
    /// The engines `RUNNER_ENGINES` names; none: every engine it can run (`announcement`).
    pub engines: Option<Vec<String>>,
    /// Who git on the runner says makes commits, when its keeper set that up (`git::own_author`).
    pub own_author: Option<CommitAuthor>,
}

impl Headless {
    /// The saved settings with what the environment says laid over them. The runner's id is
    /// the one thing that is kept: the server knows the runner by it across restarts.
    pub fn settings(&self, saved: Settings) -> Settings {
        Settings {
            server_url: Some(self.server_url.clone()),
            runner_id: saved.runner_id.strip_prefix("desktop-").map_or(saved.runner_id.clone(), |id| format!("runner-{id}")),
            runner_name: self.name.clone(),
            runner_enabled: (self.shared || self.model_key.is_some()) && !self.kinds.is_empty(),
            max_running: self.max_running,
            allow_unsandboxed_shell: self.allow_shell,
            ..saved
        }
    }
}

/// The runner's configuration as the environment gives it.
#[derive(Debug, Clone)]
pub struct RunnerEnv {
    pub url: Option<String>,
    pub token: Option<Secret>,
    pub model_key: Option<Secret>,
    pub name: String,
    pub kinds: Vec<RunKind>,
    pub projects: Option<Vec<String>>,
    pub max_running: u32,
    pub test_jobs: bool,
    pub allow_shell: bool,
    /// The team's runner, working with each person's own model key; else its owner's, with its own.
    pub shared: bool,
    pub data_dir: PathBuf,
    pub git_base: String,
    pub job_user: String,
    /// The engines `RUNNER_ENGINES` names, known ones only, each once; none when it is not set.
    pub engines: Option<Vec<String>>,
    /// Values that could not be used as written, each with what is used instead.
    pub remarks: Vec<String>,
    /// Settings that cannot both hold, and what to change: the runner does not start with them.
    pub contradiction: Option<String>,
}

fn list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|part| !part.is_empty()).map(String::from).collect()
}

fn switched_on(text: &str) -> bool {
    matches!(text.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

impl RunnerEnv {
    pub fn from_process() -> Self {
        Self::read(|name| std::env::var(name).ok())
    }

    /// Reads the variables of docs/cloud-runner.md. Nothing here fails: a value that cannot
    /// be used is replaced by its default and remarked on, and what is missing is told by
    /// `missing`, so a half-configured runner can say so instead of dying.
    pub fn read(variable: impl Fn(&str) -> Option<String>) -> Self {
        let text = |name: &str| variable(name).map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
        let secret = |name: &str| text(name).map(Secret::new);
        let mut remarks = Vec::new();

        let url = text(URL_VARIABLE).and_then(|url| match config::normalise_server_url(&url) {
            Ok(url) => Some(url),
            Err(error) => {
                remarks.push(format!("{URL_VARIABLE} is not usable ({error})"));
                None
            }
        });
        let kinds = match text("RUNNER_KINDS") {
            Some(wanted) => {
                let named = list(&wanted);
                let (known, unknown): (Vec<_>, Vec<_>) =
                    named.iter().partition(|name| RUNNER_KINDS.iter().any(|kind| kind.as_str() == name.as_str()));

                if !unknown.is_empty() {
                    remarks.push(format!(
                        "RUNNER_KINDS names kinds a runner does not carry out ({}); it takes implement, review and custom",
                        unknown.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", ")
                    ));
                }

                RUNNER_KINDS.iter().copied().filter(|kind| known.iter().any(|name| name.as_str() == kind.as_str())).collect()
            }
            None => RUNNER_KINDS.to_vec(),
        };
        let projects = text("RUNNER_PROJECTS").map(|keys| list(&keys.to_uppercase())).map(|keys| {
            let (valid, invalid): (Vec<String>, Vec<String>) = keys.into_iter().partition(|key| hub_core::keys::is_project_key(key));

            if !invalid.is_empty() {
                remarks.push(format!("RUNNER_PROJECTS names what is not a project key ({}); those are left out", invalid.join(", ")));
            }

            valid
        });
        let max_running = match text("RUNNER_MAX_RUNNING").map(|value| value.parse::<u32>()) {
            Some(Ok(count)) if (1..=16).contains(&count) => count,
            Some(_) => {
                remarks.push("RUNNER_MAX_RUNNING is a number between 1 and 16; 2 is used".to_string());
                2
            }
            None => 2,
        };

        let engines = text(ENGINES_VARIABLE).map(|wanted| list(&wanted.to_lowercase())).filter(|named| !named.is_empty()).map(|named| {
            let unknown: Vec<&str> = named.iter().map(String::as_str).filter(|name| !CLOUD_ENGINES.contains(name)).collect();

            if !unknown.is_empty() {
                remarks.push(format!(
                    "{ENGINES_VARIABLE} names engines a runner does not have ({}); those are refused and not announced. A runner has {}",
                    unknown.join(", "),
                    CLOUD_ENGINES.join(" and "),
                ));
            }

            CLOUD_ENGINES.iter().filter(|engine| named.iter().any(|name| name == *engine)).map(|engine| engine.to_string()).collect::<Vec<_>>()
        });
        let token = secret(TOKEN_VARIABLE);
        let model_key = secret(MODEL_KEY_VARIABLE);
        let credential = token.as_ref().is_some_and(Secret::is_runner_credential);
        // Shared unless it was given a model key of its own, or told otherwise. A credential is
        // a shared runner's, so it says so by itself.
        let shared = text("RUNNER_SHARED").map_or(credential || model_key.is_none(), |value| switched_on(&value));

        if shared && model_key.is_some() {
            let why = if credential { format!("{TOKEN_VARIABLE} is a shared runner's credential") } else { "RUNNER_SHARED=1".to_string() };

            remarks.push(format!("{why}: {MODEL_KEY_VARIABLE} is not used; a shared runner works with each person's own key"));
        }

        let contradiction = (credential && !shared).then(|| {
            format!(
                "{TOKEN_VARIABLE} is the credential of a shared runner, and RUNNER_SHARED=0 asks for a runner of somebody's own. Remove RUNNER_SHARED, or set {TOKEN_VARIABLE} to the API token of the person whose runner this is (th_…)"
            )
        });

        if secret(GITHUB_TOKEN_VARIABLE).is_some() {
            remarks.push(format!(
                "{GITHUB_TOKEN_VARIABLE} is not used: TeamHub gives git access with each piece of work, through its GitHub App. Remove the variable"
            ));
        }

        Self {
            url,
            token,
            model_key: model_key.filter(|_| !shared),
            shared,
            name: text("RUNNER_NAME").unwrap_or_else(|| DEFAULT_NAME.to_string()),
            kinds,
            projects,
            max_running,
            test_jobs: text("RUNNER_TEST_JOBS").is_none_or(|value| value != "0"),
            allow_shell: text("RUNNER_ALLOW_SHELL").is_some_and(|value| switched_on(&value)),
            data_dir: PathBuf::from(text("RUNNER_DATA_DIR").unwrap_or_else(|| DEFAULT_DATA_DIR.to_string())),
            git_base: text("RUNNER_GIT_BASE").unwrap_or_else(|| repos::GITHUB.to_string()),
            job_user: text("RUNNER_JOB_USER").unwrap_or_else(|| DEFAULT_JOB_USER.to_string()),
            engines,
            remarks,
            contradiction,
        }
    }

    /// The variables without which the runner can do nothing at all.
    pub fn missing(&self) -> Vec<&'static str> {
        [(URL_VARIABLE, self.url.is_none()), (TOKEN_VARIABLE, self.token.is_none())]
            .into_iter()
            .filter(|(_, missing)| *missing)
            .map(|(name, _)| name)
            .collect()
    }

    /// What is switched off by what is not set, in words for the log.
    pub fn limits(&self) -> Vec<String> {
        let mut limits = Vec::new();

        if self.signs_in_as_itself() {
            limits.push(
                "A shared runner with a credential of its own: it takes test jobs, and agent runs when the instance's administrator lets the credential take them (Runners page), each with the model key its person stores in TeamHub (Settings → My keys)".to_string(),
            );
        } else if self.shared {
            limits.push(format!(
                "A shared runner: it takes agent runs, each with the model key its person stores in TeamHub (Settings → My keys), only when {TOKEN_VARIABLE} is of the instance's administrator; with an organization owner's it takes test jobs alone. A runner of your own takes agent runs with RUNNER_SHARED=0 and a model key of its own ({MODEL_KEY_VARIABLE})"
            ));
        } else if self.model_key.is_none() {
            limits.push(format!("{MODEL_KEY_VARIABLE} is not set: this runner takes test jobs only, no agent runs"));
        }

        if !self.test_jobs {
            limits.push("RUNNER_TEST_JOBS=0: this runner takes no test jobs".to_string());
        }

        limits
    }

    /// Whether the token is a shared runner's own credential (`thr_…`), not a person's API token.
    pub fn signs_in_as_itself(&self) -> bool {
        self.token.as_ref().is_some_and(Secret::is_runner_credential)
    }

    pub fn paths(&self) -> Paths {
        Paths::under(&self.data_dir)
    }

    pub fn folders(&self) -> Folders {
        Folders::under(&self.data_dir)
    }

    /// How to open the core, once the address and the token are there and nothing contradicts them.
    pub fn open_options(&self) -> Option<OpenOptions> {
        if self.contradiction.is_some() {
            return None;
        }

        let (url, token) = (self.url.clone()?, self.token.clone()?);
        let mut options = OpenOptions::new(self.paths(), Arc::new(MemoryKeychain::with_token(token.expose())));

        // A redeploy gives the process ten seconds: a helper that does not end when asked is
        // killed well inside them.
        options.stop_grace = Duration::from_secs(3);
        options.headless = Some(Headless {
            server_url: url,
            name: self.name.clone(),
            kinds: if self.shared || self.model_key.is_some() { self.kinds.clone() } else { Vec::new() },
            projects: self.projects.clone(),
            max_running: self.max_running,
            allow_shell: self.allow_shell,
            model_key: self.model_key.clone(),
            shared: self.shared,
            credential: self.signs_in_as_itself(),
            git_base: self.git_base.clone(),
            folders: self.folders(),
            engines: self.engines.clone(),
            own_author: crate::git::own_author(),
        });

        Some(options)
    }

    /// Who a test job's processes run as: see `JobUser::for_runner`.
    pub fn job_user(&self) -> JobUser {
        JobUser::for_runner(&self.job_user)
    }
}

/// What a headless runner announces, and what it says about the engines it leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    /// The engines it announces, in the order of `present`.
    pub engines: Vec<String>,
    /// Lines for the log: why an engine it could run, or one `RUNNER_ENGINES` names, is not announced.
    pub remarks: Vec<String>,
}

/// Why an engine a runner is meant to have has no helper here; none for one that has.
#[derive(Debug, Clone, Default)]
pub struct Notes {
    /// `helpers::bundled_codex`.
    pub codex: Option<String>,
    /// `claude_code`: the image does not carry it and it is not fetched (yet).
    pub claude_code: Option<String>,
}

/// The engines a headless runner announces: of those it has a helper for (`present`), the ones
/// whose key it can give the helper, narrowed to what `RUNNER_ENGINES` names (`wanted`).
///
/// A shared runner is handed each requester's key for the run's provider, so it announces
/// Claude Code and Codex; one of somebody's own has only its own Anthropic key, which only
/// Claude Code takes. `wanted` only ever narrows that: it never adds an engine the runner has
/// no helper for, nor one it could not key.
pub fn announcement(present: &[String], shared: bool, wanted: Option<&[String]>, notes: &Notes) -> Announcement {
    use crate::policy::CODEX_ENGINE;
    use crate::protocol::DEFAULT_ENGINE;

    let keyable = |engine: &str| engine == DEFAULT_ENGINE || (shared && engine == CODEX_ENGINE);
    let is_wanted = |engine: &str| wanted.is_none_or(|wanted| wanted.iter().any(|name| name == engine));
    let engines: Vec<String> = present.iter().filter(|engine| keyable(engine) && is_wanted(engine)).cloned().collect();
    let mut remarks = Vec::new();
    let codex_missing = || {
        let why = notes.codex.as_deref().unwrap_or("no helper for it was found");

        format!("Codex is not announced: {why}")
    };

    if let Some(why) = notes.claude_code.as_ref().filter(|_| is_wanted(DEFAULT_ENGINE)) {
        remarks.push(format!("Claude Code is not announced: {why}"));
    }

    match wanted {
        Some(wanted) => {
            let explained = |engine: &str| engine == DEFAULT_ENGINE && notes.claude_code.is_some();

            for engine in wanted.iter().filter(|engine| !engines.contains(engine) && !explained(engine)) {
                remarks.push(match engine.as_str() {
                    _ if present.contains(engine) => format!(
                        "{ENGINES_VARIABLE} names {engine}, but this runner is not shared: it works with its own Anthropic key, which only {DEFAULT_ENGINE} takes, so {engine} is not announced"
                    ),
                    CODEX_ENGINE => format!("{ENGINES_VARIABLE} names {CODEX_ENGINE}, but {}", codex_missing()),
                    _ => format!("{ENGINES_VARIABLE} names {engine}, but this runner has no helper for it, so it is not announced"),
                });
            }
        }
        // Without RUNNER_ENGINES a shared runner announces Codex wherever it can: say why it cannot.
        None if shared && !present.iter().any(|engine| engine == CODEX_ENGINE) => remarks.push(codex_missing()),
        None => {}
    }

    if engines.is_empty() {
        remarks.push("This runner announces no engine, so it is offered no agent runs".to_string());
    }

    Announcement { engines, remarks }
}

/// Takes the secrets out of this process's environment once they have been read: out of
/// what later code and child processes inherit, and, on Linux, out of the block the kernel
/// shows as `/proc/<pid>/environ`, which a process of the same user could otherwise read.
/// The process is also closed to being inspected by its children. Call it at the very start,
/// before any other thread runs: changing the environment is not safe beside one.
pub fn forget_secrets_in_environment() {
    #[cfg(target_os = "linux")]
    // SAFETY: `environ` is the process's own null-terminated list of NUL-terminated strings,
    // nothing else runs yet, and each write stays inside the string it was measured from.
    unsafe {
        extern "C" {
            static environ: *const *mut libc::c_char;
        }

        let mut entry = environ;

        while !entry.is_null() && !(*entry).is_null() {
            let bytes = std::ffi::CStr::from_ptr(*entry).to_bytes();
            let name_length = bytes.iter().position(|byte| *byte == b'=').unwrap_or(bytes.len());
            let is_secret = SECRET_VARIABLES.iter().any(|name| name.as_bytes() == &bytes[..name_length]);

            if is_secret && name_length < bytes.len() {
                std::ptr::write_bytes((*entry).add(name_length + 1), 0, bytes.len() - name_length - 1);
            }

            entry = entry.add(1);
        }

        libc::prctl(libc::PR_SET_DUMPABLE, 0);
    }

    for name in SECRET_VARIABLES {
        // SAFETY: as above, no other thread exists yet.
        unsafe { std::env::remove_var(name) };
    }
}

/// The certificate settings a runner is given, and the names git reads them under: its libcurl does not
/// read OpenSSL's own (TEAM-233).
const GIT_CERTIFICATES: [(&str, &str); 2] = [("SSL_CERT_FILE", "GIT_SSL_CAINFO"), ("SSL_CERT_DIR", "GIT_SSL_CAPATH")];

/// What git has to be told, so that a company's own certificate authority named for the runner counts for
/// its clones and pushes too: git's variable takes the value of the one the runner has. One that is set for
/// git by hand stays as it is.
fn certificates_for_git(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    let set = |name: &str| get(name).filter(|value| !value.trim().is_empty());

    GIT_CERTIFICATES.iter().filter(|(_, for_git)| set(for_git).is_none()).filter_map(|(given, for_git)| Some((*for_git, set(given)?))).collect()
}

/// Gives this process's git, and what else reads git's variables, the runner's certificate settings
/// (`certificates_for_git`). Call it at the very start, before any other thread runs, as
/// `forget_secrets_in_environment`.
pub fn give_git_the_certificates() {
    for (name, value) in certificates_for_git(|name| std::env::var(name).ok()) {
        // SAFETY: no other thread exists yet.
        unsafe { std::env::set_var(name, value) };
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> RunnerEnv {
        let map: HashMap<String, String> = pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();

        RunnerEnv::read(|name| map.get(name).cloned())
    }

    #[test]
    fn git_is_told_of_the_companys_certificates_unless_it_was_told_by_hand() {
        let told = |pairs: &[(&str, &str)]| {
            let map: HashMap<String, String> = pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();

            certificates_for_git(|name| map.get(name).cloned())
        };

        assert_eq!(told(&[]), vec![]);
        assert_eq!(told(&[("SSL_CERT_FILE", " ")]), vec![]);
        assert_eq!(told(&[("SSL_CERT_FILE", "/company.pem")]), vec![("GIT_SSL_CAINFO", "/company.pem".to_string())]);
        assert_eq!(
            told(&[("SSL_CERT_FILE", "/company.pem"), ("SSL_CERT_DIR", "/certs")]),
            vec![("GIT_SSL_CAINFO", "/company.pem".to_string()), ("GIT_SSL_CAPATH", "/certs".to_string())]
        );
        assert_eq!(told(&[("SSL_CERT_FILE", "/company.pem"), ("GIT_SSL_CAINFO", "/git.pem")]), vec![]);
    }

    #[test]
    fn with_nothing_set_the_defaults_hold_and_the_two_needed_variables_are_named() {
        let empty = env(&[]);

        assert_eq!(empty.missing(), vec!["TEAM_HUB_URL", "TEAM_HUB_TOKEN"]);
        assert!(empty.open_options().is_none());
        assert_eq!((empty.name.as_str(), empty.max_running, empty.test_jobs, empty.allow_shell), ("Cloud runner", 2, true, false));
        assert_eq!(empty.kinds, RUNNER_KINDS.to_vec());
        assert_eq!((empty.projects.clone(), empty.data_dir.clone()), (None, PathBuf::from("/data")));
        assert_eq!((empty.git_base.as_str(), empty.job_user.as_str(), empty.shared), ("https://github.com", "job", true));
        assert_eq!(env(&[("TEAM_HUB_URL", "https://hub.example.com/")]).missing(), vec!["TEAM_HUB_TOKEN"]);
    }

    #[test]
    fn every_variable_of_the_table_is_read() {
        let full = env(&[
            ("TEAM_HUB_URL", "http://team-hub.railway.internal:8080/"),
            ("TEAM_HUB_TOKEN", " th_abc "),
            ("ANTHROPIC_API_KEY", "sk-ant-x"),
            ("RUNNER_NAME", "Railway"),
            ("RUNNER_KINDS", "review, implement"),
            ("RUNNER_PROJECTS", "web, API"),
            ("RUNNER_MAX_RUNNING", "4"),
            ("RUNNER_TEST_JOBS", "0"),
            ("RUNNER_ALLOW_SHELL", "1"),
            ("RUNNER_DATA_DIR", "/srv/runner"),
            ("RUNNER_ENGINES", "codex"),
        ]);

        assert!(full.missing().is_empty() && full.remarks.is_empty());
        assert_eq!(full.engines, Some(vec!["codex".to_string()]));
        assert_eq!(full.url.as_deref(), Some("http://team-hub.railway.internal:8080"));
        assert_eq!(full.token.as_ref().map(Secret::expose), Some("th_abc"));
        assert_eq!(full.kinds, vec![RunKind::Implement, RunKind::Review]);
        assert_eq!(full.projects, Some(vec!["WEB".to_string(), "API".to_string()]));
        assert_eq!((full.max_running, full.test_jobs, full.allow_shell), (4, false, true));
        assert_eq!(full.folders().repos, PathBuf::from("/srv/runner/repos"));

        let headless = full.open_options().unwrap().headless.unwrap();

        assert_eq!((headless.name.as_str(), headless.max_running, headless.allow_shell), ("Railway", 4, true));
        assert_eq!(headless.engines, Some(vec!["codex".to_string()]));
        assert!(!format!("{full:?} {headless:?}").contains("th_abc") && !format!("{full:?} {headless:?}").contains("sk-ant-x"));
    }

    #[test]
    fn a_value_that_cannot_be_used_is_remarked_on_and_replaced() {
        let odd = env(&[
            ("TEAM_HUB_URL", "hub.example.com"),
            ("RUNNER_KINDS", "implement,refine"),
            ("RUNNER_PROJECTS", "WEB,not a key"),
            ("RUNNER_MAX_RUNNING", "many"),
            ("RUNNER_ALLOW_SHELL", "0"),
        ]);

        assert_eq!(odd.remarks.len(), 4, "{:?}", odd.remarks);
        assert_eq!((odd.url.clone(), odd.kinds.clone(), odd.max_running, odd.allow_shell), (None, vec![RunKind::Implement], 2, false));
        assert_eq!(odd.projects, Some(vec!["WEB".to_string()]));
    }

    #[test]
    fn a_runner_is_shared_unless_it_is_given_a_model_key_of_its_own_or_told_otherwise() {
        let base = [("TEAM_HUB_URL", "https://hub.example.com"), ("TEAM_HUB_TOKEN", "th_abc")];
        let with = |more: &[(&'static str, &'static str)]| env(&[&base[..], more].concat());

        // Nothing of its own: shared, and it takes agent runs without a key in its environment.
        let shared = with(&[]);
        let headless = shared.open_options().unwrap().headless.unwrap();

        assert!(shared.shared && headless.shared && headless.model_key.is_none());
        assert_eq!(headless.kinds, RUNNER_KINDS.to_vec());
        assert!(headless.settings(config::default_settings()).runner_enabled);
        // Its log says whose token that takes, and what to set with anybody else's.
        assert!(shared.limits()[0].contains("the instance's administrator") && shared.limits()[0].contains("RUNNER_SHARED=0"), "{:?}", shared.limits());

        // A model key makes it its owner's; RUNNER_SHARED says it outright, both ways.
        assert!(!with(&[("ANTHROPIC_API_KEY", "sk-ant-x")]).shared);
        assert!(!with(&[("RUNNER_SHARED", "0")]).shared);

        let told = with(&[("RUNNER_SHARED", "1"), ("ANTHROPIC_API_KEY", "sk-ant-x")]);

        assert!(told.shared && told.model_key.is_none());
        assert_eq!(told.remarks.len(), 1);

        // A GitHub token of its own is read by nothing: it does not make the runner anybody's,
        // and the log says to remove it.
        let old = with(&[("GITHUB_TOKEN", "ghp_x")]);

        assert!(old.shared);
        assert!(old.remarks.len() == 1 && old.remarks[0].contains("GITHUB_TOKEN is not used"), "{:?}", old.remarks);
        assert!(!format!("{old:?}").contains("ghp_x"));
    }

    #[test]
    fn a_credential_of_its_own_makes_the_runner_shared_and_nothing_else() {
        let base = [("TEAM_HUB_URL", "https://hub.example.com"), ("TEAM_HUB_TOKEN", "thr_abc")];
        let with = |more: &[(&'static str, &'static str)]| env(&[&base[..], more].concat());
        let plain = with(&[]);
        let headless = plain.open_options().unwrap().headless.unwrap();

        assert!(plain.signs_in_as_itself() && headless.credential && headless.shared);
        assert!(plain.contradiction.is_none() && plain.remarks.is_empty());
        // What it may do is said where that is decided, not by whose API token it is.
        assert!(plain.limits()[0].contains("Runners page") && !plain.limits()[0].contains("RUNNER_SHARED"), "{:?}", plain.limits());
        assert!(!format!("{plain:?} {headless:?}").contains("thr_abc"));

        // A model key left in the environment does not make it somebody's, and is said to be useless.
        let key = with(&[("ANTHROPIC_API_KEY", "sk-ant-x")]);

        assert!(key.shared && key.model_key.is_none() && key.contradiction.is_none());
        assert!(key.remarks.len() == 1 && key.remarks[0].contains("ANTHROPIC_API_KEY is not used"), "{:?}", key.remarks);
        assert!(with(&[("RUNNER_SHARED", "1")]).open_options().is_some());

        // Told to be somebody's own, it is told what to change instead of starting.
        for more in [&[("RUNNER_SHARED", "0")][..], &[("RUNNER_SHARED", "0"), ("ANTHROPIC_API_KEY", "sk-ant-x")]] {
            let contradicted = with(more);
            let why = contradicted.contradiction.clone().unwrap();

            assert!(contradicted.open_options().is_none() && contradicted.missing().is_empty());
            assert!(why.contains("Remove RUNNER_SHARED") && why.contains("API token of the person") && !why.contains("thr_abc"), "{why}");
        }

        // A person's token is what it was.
        let person = env(&[("TEAM_HUB_URL", "https://hub.example.com"), ("TEAM_HUB_TOKEN", "th_abc"), ("RUNNER_SHARED", "0")]);

        assert!(!person.signs_in_as_itself() && person.contradiction.is_none());
        assert!(!person.open_options().unwrap().headless.unwrap().credential);
    }

    #[test]
    fn without_a_model_key_the_runner_takes_no_agent_runs() {
        let jobs_only = env(&[("TEAM_HUB_URL", "https://hub.example.com"), ("TEAM_HUB_TOKEN", "th_abc"), ("RUNNER_SHARED", "0")]);
        let headless = jobs_only.open_options().unwrap().headless.unwrap();

        assert!(headless.kinds.is_empty());
        assert!(!headless.settings(config::default_settings()).runner_enabled);
        assert!(headless.settings(config::default_settings()).runner_id.starts_with("runner-"));
        assert_eq!(jobs_only.limits().len(), 1);
    }

    fn names(engines: &[&str]) -> Vec<String> {
        engines.iter().map(|engine| engine.to_string()).collect()
    }

    #[test]
    fn runner_engines_keeps_the_engines_a_runner_has_each_once_and_refuses_the_others_with_a_remark() {
        // Not set, blank, or naming nothing: every engine the runner can run, as before TEAM-40.
        for unset in [&[][..], &[("RUNNER_ENGINES", "  ")][..], &[("RUNNER_ENGINES", " , ,")][..]] {
            let read = env(unset);

            assert_eq!(read.engines, None);
            assert!(read.remarks.is_empty(), "{:?}", read.remarks);
        }

        // Any case and spacing, repeated: each engine once, in the order a runner has them.
        let both = env(&[("RUNNER_ENGINES", " Codex , CLAUDE-CODE,codex ")]);

        assert_eq!(both.engines, Some(names(&["claude-code", "codex"])));
        assert!(both.remarks.is_empty(), "{:?}", both.remarks);

        // A name it does not know is refused and said so; the known ones are kept.
        let odd = env(&[("RUNNER_ENGINES", "claude-code, gemini,cursor")]);

        assert_eq!(odd.engines, Some(names(&["claude-code"])));
        assert_eq!(odd.remarks.len(), 1, "{:?}", odd.remarks);
        assert!(odd.remarks[0].starts_with("RUNNER_ENGINES names engines a runner does not have (gemini, cursor)"), "{:?}", odd.remarks);
        assert!(odd.remarks[0].contains("claude-code and codex"), "{:?}", odd.remarks);

        // Only unknown names: nothing is announced, never every engine (a typo does not widen it).
        let typo = env(&[("RUNNER_ENGINES", "codx")]);

        assert_eq!(typo.engines, Some(vec![]));
        assert_eq!(typo.remarks.len(), 1);
    }

    #[test]
    fn the_announcement_narrows_what_the_runner_can_run_and_never_widens_it() {
        let present = names(&["claude-code", "codex", "gemini"]);
        let wanted = |engines: &[&str]| Some(names(engines));
        let announced = |present: &[String], shared: bool, wanted: Option<Vec<String>>, note: Option<&str>| {
            announcement(present, shared, wanted.as_deref(), &Notes { codex: note.map(String::from), claude_code: None })
        };

        // Without RUNNER_ENGINES: a shared runner announces Claude Code and Codex (the engines it
        // can key), one of somebody's own Claude Code alone; the third engine is never announced.
        assert_eq!(announced(&present, true, None, None), Announcement { engines: names(&["claude-code", "codex"]), remarks: vec![] });
        assert_eq!(announced(&present, false, None, None), Announcement { engines: names(&["claude-code"]), remarks: vec![] });

        // RUNNER_ENGINES picks among them.
        assert_eq!(announced(&present, true, wanted(&["codex"]), None).engines, names(&["codex"]));
        assert_eq!(announced(&present, true, wanted(&["claude-code"]), None), Announcement { engines: names(&["claude-code"]), remarks: vec![] });

        // An engine it could not key is not announced for being named, and the log says why.
        let own = announced(&present, false, wanted(&["claude-code", "codex"]), None);

        assert_eq!(own.engines, names(&["claude-code"]));
        assert_eq!(own.remarks.len(), 1, "{:?}", own.remarks);
        assert!(own.remarks[0].contains("RUNNER_ENGINES names codex, but this runner is not shared"), "{:?}", own.remarks);

        // Nor one it has no helper for: Codex without its CLI or a sandbox, with the reason.
        let without_codex = names(&["claude-code"]);
        let note = Some("there is no working sandbox here, and Codex reads and writes only through one");
        let named = announced(&without_codex, true, wanted(&["codex"]), note);

        assert!(named.engines.is_empty());
        assert_eq!(
            named.remarks,
            [
                "RUNNER_ENGINES names codex, but Codex is not announced: there is no working sandbox here, and Codex reads and writes only through one",
                "This runner announces no engine, so it is offered no agent runs",
            ]
        );

        // A shared runner without RUNNER_ENGINES says why it does not announce Codex; one of
        // somebody's own would not announce it anyway and says nothing.
        let shared = announced(&without_codex, true, None, note);

        assert_eq!(shared.engines, names(&["claude-code"]));
        assert_eq!(shared.remarks, [format!("Codex is not announced: {}", note.unwrap())]);
        assert!(announced(&without_codex, false, None, note).remarks.is_empty());

        // RUNNER_ENGINES that kept no name: nothing is announced.
        let none = announced(&present, true, Some(vec![]), None);

        assert!(none.engines.is_empty());
        assert_eq!(none.remarks, ["This runner announces no engine, so it is offered no agent runs"]);
    }

    #[test]
    fn claude_code_that_is_not_here_is_left_out_with_the_reason_and_only_where_it_was_wanted() {
        let notes = Notes { codex: None, claude_code: Some("it is being fetched from the npm registry".into()) };
        let codex = names(&["codex"]);
        let why = "Claude Code is not announced: it is being fetched from the npm registry";
        let nothing = "This runner announces no engine, so it is offered no agent runs";

        // A shared runner goes on with Codex; one of somebody's own has nothing to announce yet.
        assert_eq!(announcement(&codex, true, None, &notes), Announcement { engines: codex.clone(), remarks: vec![why.into()] });
        assert_eq!(announcement(&codex, false, None, &notes), Announcement { engines: vec![], remarks: vec![why.into(), nothing.into()] });

        // Named in RUNNER_ENGINES it is said once; not named, nobody is told.
        assert_eq!(announcement(&codex, true, Some(&names(&["claude-code", "codex"])), &notes), Announcement { engines: codex.clone(), remarks: vec![why.into()] });
        assert_eq!(announcement(&codex, true, Some(&codex), &notes), Announcement { engines: codex.clone(), remarks: vec![] });
    }
}
