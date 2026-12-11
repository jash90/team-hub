//! The clones a runner keeps by itself (docs/cloud-runner.md § Repositories): one per
//! repository under its data folder, cloned the first time a run or a job names it and
//! fetched before each use. A runner has no GitHub token of its own: each piece of work comes
//! with one from TeamHub. It goes to git for one command at a time (`git::RemoteAuth`) and is
//! in no config, no remote address and no child process's environment.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::{CoreError, CoreResult};
use crate::git::{self, RemoteAuth};
use crate::secrets::Secret;

pub const GITHUB: &str = "https://github.com";

/// What a piece of work came with for git on a headless runner: where its repository is cloned
/// from, as the server said, and the token for it.
#[derive(Debug, Clone)]
pub struct WorkGit {
    /// None when the server says no address (one older than this runner, or one without a
    /// GitHub App) or one that is not a web address (a path, another transport of git's): the
    /// runner's own address is used, as it was before servers said one.
    pub base: Option<String>,
    pub token: Option<Secret>,
}

impl WorkGit {
    pub fn new(base: Option<&str>, token: Option<Secret>) -> Self {
        Self { base: web_base(base), token }
    }
}

/// A code host's address the server gave, when it is a web address; None otherwise (a path,
/// another transport of git's), so that the caller keeps to its own.
pub fn web_base(base: Option<&str>) -> Option<String> {
    let base = base.map(str::trim).filter(|base| base.starts_with("https://") || base.starts_with("http://"));

    base.map(|base| base.trim_end_matches('/').to_string())
}

pub struct Repos {
    root: PathBuf,
    /// Where `owner/name` is cloned from (`RUNNER_GIT_BASE`), unless the work says otherwise.
    base: String,
    /// The desktop app's clones, made with the person's own git sign-in; else a headless
    /// runner's, which have only what each piece of work comes with.
    persons_own: bool,
    /// One at a time per clone: git does not like two fetches into the same repository.
    busy: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

fn is_name_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && !part.starts_with(['.', '-'])
        && !part.ends_with(".git")
        && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// `Acme/Web` → (`acme`, `web`). Anything that is not exactly an owner and a name is refused,
/// because the two become folders and a part of an address.
pub fn parse_name(name: &str) -> CoreResult<(String, String)> {
    let lower = name.trim().to_lowercase();

    match lower.split('/').collect::<Vec<_>>()[..] {
        [owner, repo] if is_name_part(owner) && is_name_part(repo) => Ok((owner.to_string(), repo.to_string())),
        _ => Err(CoreError::not_possible(format!("\"{}\" is not a repository name: it looks like owner/name", name.trim()))),
    }
}

/// Where `owner/name` is cloned from under `base`: `https://github.com/acme/web.git`.
pub fn clone_url(base: &str, owner: &str, repo: &str) -> String {
    format!("{}/{owner}/{repo}.git", base.trim().trim_end_matches('/'))
}

/// What git says when it may not read a repository: nobody signed in, a sign-in it does not
/// take, or a private repository GitHub hides from whoever asked.
fn is_refused_access(reason: &str) -> bool {
    let reason = reason.to_lowercase();

    [
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "authentication failed",
        "invalid username or password",
        "repository not found",
        "permission denied",
        "access denied",
        "returned error: 401",
        "returned error: 403",
    ]
    .iter()
    .any(|sign| reason.contains(sign))
}

/// A clone the person asked for that did not work, said so they know what to do next. The
/// app has no GitHub token of its own: git reads the repository with the person's sign-in, as
/// their own git config gives it, a credential helper of git's system-wide config included.
pub fn clone_failure(name: &str, error: CoreError) -> CoreError {
    match error {
        CoreError::Git { command, reason } if is_refused_access(&reason) => CoreError::not_possible(format!(
            "Git on this computer could not read {name} with your own git sign-in (git {command}: {reason}). Sign git in to GitHub, with the GitHub CLI (gh auth login, then gh auth setup-git) or a credential helper (git config --global credential.helper …), and try again; or clone it yourself and choose the folder of your clone"
        )),
        CoreError::Git { command, reason } => CoreError::not_possible(format!("{name} could not be cloned (git {command}: {reason})")),
        error => error,
    }
}

impl Repos {
    /// A headless runner's clones, under `root`, of repositories at `base` unless the work says
    /// another address.
    pub fn new(root: PathBuf, base: &str) -> Self {
        let base = base.trim().trim_end_matches('/').to_string();

        Self { persons_own: false, root, base, busy: Mutex::new(HashMap::new()) }
    }

    /// The token for one command: the one that came with the work, for the address it came
    /// with. The desktop app uses the person's own sign-in for what came with nothing; a
    /// headless runner has nothing of its own to fall back on, and says so.
    fn auth_of(&self, work: Option<&WorkGit>) -> CoreResult<Option<RemoteAuth>> {
        match (work.and_then(|work| work.token.clone()), self.persons_own) {
            (Some(token), _) => Ok(Some(RemoteAuth::new(self.base_of(work), token))),
            (None, true) => Ok(work.is_none().then_some(RemoteAuth::PersonsOwn)),
            (None, false) => Err(CoreError::not_possible(
                "TeamHub gave no GitHub access with this work, and a runner has none of its own. The team's GitHub App has to reach the repository (Settings → GitHub), or, on a runner of your own, your GitHub account has to be linked (Settings → Profile); then start this again",
            )),
        }
    }

    /// On a headless runner a repository that cannot be read with the token TeamHub gave is
    /// to be fixed there: the reason names where, and a clone made earlier with another
    /// token is not used instead.
    fn unreadable(&self, name: &str, error: CoreError) -> CoreError {
        match (self.persons_own, error) {
            (false, CoreError::Git { command, reason }) => CoreError::not_possible(format!(
                "The GitHub access TeamHub gave cannot read {name} (git {command}: {reason}). The team's GitHub App has to reach it, or, on a runner of your own, your linked GitHub account; then start this again"
            )),
            (_, error) => error,
        }
    }

    /// The desktop app's clones for test jobs of projects it has no mapped clone for: made
    /// with whatever the person has signed git in with.
    pub fn of_the_person(root: PathBuf) -> Self {
        Self { persons_own: true, root, base: GITHUB.to_string(), busy: Mutex::new(HashMap::new()) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn base_of<'a>(&'a self, work: Option<&'a WorkGit>) -> &'a str {
        work.and_then(|work| work.base.as_deref()).unwrap_or(&self.base)
    }

    fn url_of(&self, work: Option<&WorkGit>, owner: &str, repo: &str) -> String {
        clone_url(self.base_of(work), owner, repo)
    }

    fn alone<T>(&self, clone: &Path, work: impl FnOnce() -> CoreResult<T>) -> CoreResult<T> {
        let turn = Arc::clone(self.busy.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(clone.to_path_buf()).or_default());
        let _held = turn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        work()
    }

    /// The clone of `owner/name`, up to date with its origin: cloned when it is not there yet,
    /// fetched when it is.
    pub fn ensure(&self, name: &str, work: Option<&WorkGit>) -> CoreResult<PathBuf> {
        self.ensure_with(name, work).map_err(|error| self.unreadable(name, error))
    }

    fn ensure_with(&self, name: &str, work: Option<&WorkGit>) -> CoreResult<PathBuf> {
        let (owner, repo) = parse_name(name)?;
        let url = self.url_of(work, &owner, &repo);
        let auth = self.auth_of(work)?;
        let auth = auth.as_ref();
        let folder = self.root.join(&owner);
        let path = folder.join(&repo);

        self.alone(&path, || {
            if path.join(".git").exists() {
                let origin = git::remote_url(&path)?;

                if origin != url {
                    return Err(CoreError::not_possible(format!(
                        "{} is a clone of {origin}, not of {url}. Remove that folder so the runner can clone it again",
                        path.display()
                    )));
                }

                git::fetch(&path, auth)?;

                return Ok(path.clone());
            }

            std::fs::create_dir_all(&folder)?;

            // Cloned beside its place and moved there when whole, so a clone cut short is
            // never taken for a repository.
            let unfinished = folder.join(format!(".{repo}.cloning-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&unfinished);
            let _ = std::fs::remove_dir_all(&path);
            let cloned = git::clone(&url, &unfinished, auth).and_then(|()| Ok(std::fs::rename(&unfinished, &path)?));

            if cloned.is_err() {
                let _ = std::fs::remove_dir_all(&unfinished);
            }

            cloned.map(|()| path.clone())
        })
    }

    /// Fetches a clone this runner made. A clone it did not make gets no token.
    pub fn fetch(&self, clone: &Path, work: Option<&WorkGit>) -> CoreResult<()> {
        let auth = self.auth_for(clone, work)?;

        self.alone(clone, || git::fetch(clone, auth.as_ref()))
    }

    /// [`Repos::fetch`], given up after `limit` (`git::fetch_within`).
    pub fn fetch_within(&self, clone: &Path, work: Option<&WorkGit>, limit: std::time::Duration) -> CoreResult<()> {
        let auth = self.auth_for(clone, work)?;

        self.alone(clone, || git::fetch_within(clone, auth.as_ref(), limit))
    }

    /// Pushes exactly `commit` to `branch` on origin, never forced.
    pub fn push(&self, clone: &Path, branch: &str, commit: &str, work: Option<&WorkGit>) -> CoreResult<()> {
        let auth = self.auth_for(clone, work)?;

        self.alone(clone, || git::push_as(clone, branch, commit, auth.as_ref()))
    }

    fn auth_for(&self, clone: &Path, work: Option<&WorkGit>) -> CoreResult<Option<RemoteAuth>> {
        if clone.starts_with(&self.root) {
            self.auth_of(work)
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_name_is_an_owner_and_a_name_and_nothing_else() {
        assert_eq!(parse_name(" Acme/Web ").unwrap(), ("acme".to_string(), "web".to_string()));
        assert_eq!(parse_name("e2e-inc/e2e.js").unwrap().1, "e2e.js");

        for bad in ["", "web", "a/b/c", "../web", "acme/..", "acme/.git", "acme/web.git", "-x/web", "acme/we b", "acme/", "/web", "acme/web;rm"] {
            assert!(parse_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_address_holds_no_token() {
        let repos = Repos::new(PathBuf::from("/data/repos"), "https://github.com/");
        let work = WorkGit::new(None, Some(Secret::new("ghs_secret")));

        assert_eq!(repos.url_of(Some(&work), "acme", "web"), "https://github.com/acme/web.git");
        assert!(!format!("{:?}", repos.auth_of(Some(&work)).unwrap()).contains("ghs_secret"));
    }

    #[test]
    fn work_is_cloned_from_where_the_server_says_with_the_token_it_came_with_and_nothing_else() {
        let repos = Repos::new(PathBuf::from("/data/repos"), "https://github.com");
        let work = WorkGit::new(Some(" https://ghes.example/ "), Some(Secret::new("ghs_work")));

        assert_eq!(repos.url_of(Some(&work), "acme", "web"), "https://ghes.example/acme/web.git");
        assert!(
            matches!(repos.auth_of(Some(&work)), Ok(Some(RemoteAuth::Token { base, token })) if base == "https://ghes.example" && token.expose() == "ghs_work")
        );

        // Work that came without a token, or no work at all: a runner has nothing of its own
        // to use instead, and says what gives it access.
        for bare in [Some(WorkGit::new(Some("https://ghes.example"), None)), None] {
            let error = repos.auth_of(bare.as_ref()).unwrap_err().to_string();

            assert!(error.contains("no GitHub access") && error.contains("Settings → Profile"), "{error}");
        }

        // A clone outside its own folder gets no token whatever the work came with.
        assert!(repos.auth_for(Path::new("/elsewhere/web"), Some(&work)).unwrap().is_none());

        // A server that says no address, or not a web one: the runner's own address, for the
        // work's token too.
        let enterprise = Repos::new(PathBuf::from("/data/repos"), "https://ghes.example");

        for odd in [None, Some(""), Some("/data/repos"), Some("file:///data/repos"), Some("ext::sh -c id"), Some("ssh://host")] {
            let work = WorkGit::new(odd, Some(Secret::new("ghs_person")));

            assert_eq!(enterprise.url_of(Some(&work), "acme", "web"), "https://ghes.example/acme/web.git", "{odd:?}");
            assert!(matches!(enterprise.auth_of(Some(&work)), Ok(Some(RemoteAuth::Token { base, .. })) if base == "https://ghes.example"), "{odd:?}");
        }
    }

    #[test]
    fn a_repository_is_cloned_from_its_address_on_github() {
        assert_eq!(clone_url(GITHUB, "acme", "web"), "https://github.com/acme/web.git");
        assert_eq!(clone_url(" https://github.com/ ", "acme", "web"), "https://github.com/acme/web.git");
    }

    #[test]
    fn a_clone_git_may_not_read_says_how_to_sign_git_in() {
        for reason in [
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "remote: Repository not found.\nfatal: repository 'https://github.com/acme/secret.git/' not found",
            "remote: Invalid username or token.\nfatal: Authentication failed for 'https://github.com/acme/web.git/'",
            "fatal: unable to access 'https://github.com/acme/web.git/': The requested URL returned error: 403",
        ] {
            let said = clone_failure("acme/web", CoreError::git("clone", reason)).to_string();

            assert!(said.contains("acme/web") && said.contains("Sign git in") && said.contains("gh auth setup-git"), "{said}");
            assert!(said.contains("git config --global credential.helper") && !said.contains("system-wide"), "{said}");
            assert!(said.contains("choose the folder of your clone"), "{said}");
        }

        // Anything else is said as it is, without sending the person to sign in.
        let offline = clone_failure("acme/web", CoreError::git("clone", "fatal: unable to access: Could not resolve host: github.com")).to_string();

        assert!(offline.contains("could not be cloned") && offline.contains("Could not resolve host") && !offline.contains("Sign git in"), "{offline}");
        assert!(matches!(clone_failure("acme/web", CoreError::NotConnected), CoreError::NotConnected));
    }

    #[test]
    fn the_desktop_apps_clones_use_the_persons_own_sign_in() {
        let repos = Repos::of_the_person(PathBuf::from("/home/ada/clones"));

        assert!(matches!(repos.auth_of(None), Ok(Some(RemoteAuth::PersonsOwn))));
        assert!(matches!(repos.auth_of(Some(&WorkGit::new(None, Some(Secret::new("ghs_work"))))), Ok(Some(RemoteAuth::Token { .. }))));
    }
}
