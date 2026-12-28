//! Git, as the app uses it: looking at clones, one working tree and branch per thread, the
//! thread's diff, and the push that a person approved. Every function blocks.
//!
//! The main clone's checkout is never touched: no checkout, no reset, no commit happens in it.
//! Working trees live outside it, and a thread can leave anything in its own tree, git
//! settings included, so the app's calls run no hook, no file-system monitor, no pager and no
//! external diff, and name the tree's administrative folder themselves.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::diff::{parse_patch, untracked_file};
use crate::error::{CoreError, CoreResult};
use crate::model::{CommitInfo, PatchFile};
use crate::push_guard::CommitReading;
use crate::runs::CommitAuthor;
use crate::secrets::Secret;

const FALLBACK_BASES: [&str; 3] = ["origin/main", "origin/master", "origin/develop"];
/// More commits than one thread makes; past it the push is not read, so it does not go.
pub const MAX_PUSHED_COMMITS: usize = 100;
const MAX_UNTRACKED_BYTES: u64 = 200_000;
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

fn hardened_git() -> Command {
    let mut command = Command::new("git");

    command
        .args(["-c", "core.fsmonitor=", "-c", &format!("core.hooksPath={NULL_DEVICE}"), "-c", "core.pager=cat", "-c", "diff.external="])
        .args(["-c", "core.quotePath=false", "-c", "color.ui=never"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

fn finished(output: Output, arguments: &[&str]) -> CoreResult<String> {
    if !output.status.success() {
        return Err(CoreError::git(arguments.first().copied().unwrap_or_default(), String::from_utf8_lossy(&output.stderr).trim().to_string()));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim_end_matches(['\n', '\r']).to_string())
}

fn git(folder: &Path, arguments: &[&str]) -> CoreResult<String> {
    finished(hardened_git().arg("-C").arg(folder).args(arguments).output()?, arguments)
}

/// Git for judging what would be pushed: additionally no global config, no attribute files
/// and no text conversion, so nothing a thread wrote changes what is read.
fn review_git(repo: &Path, arguments: &[&str]) -> CoreResult<String> {
    let output = hardened_git()
        .args(["-c", &format!("core.attributesFile={NULL_DEVICE}"), "-c", "diff.noprefix=false"])
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_ATTR_NOSYSTEM", "1")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()?;

    finished(output, arguments)
}

fn exists(repo: &Path, reference: &str) -> bool {
    git(repo, &["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")]).is_ok()
}

fn is_full_sha(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A branch name that cannot be read as an option or as another kind of ref.
pub fn is_branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.'))
}

// ---------- looking at a clone ----------

/// `git@github.com:Acme/web.git`, `https://github.com/acme/web`, `ssh://git@github.com/acme/web.git` → `acme/web`.
pub fn repo_of_remote(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let path = match trimmed.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => trimmed.split_once(':').map_or(trimmed, |(_, path)| path),
    };
    let mut parts = path.rsplit('/');
    let name = parts.next().filter(|name| !name.is_empty())?;
    let owner = parts.next().filter(|owner| !owner.is_empty())?;

    Some(format!("{owner}/{name}").to_lowercase())
}

pub fn remote_matches(url: &str, github_repo: &str) -> bool {
    repo_of_remote(url).is_some_and(|found| found == github_repo.trim().to_lowercase())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
}

/// The output of `git worktree list --porcelain` without the clone's own checkout (the first entry).
pub fn parse_worktrees(porcelain: &str) -> Vec<Listed> {
    porcelain
        .split("\n\n")
        .skip(1)
        .filter_map(|entry| {
            let field = |name: &str| entry.lines().find_map(|line| line.strip_prefix(name));

            Some(Listed {
                path: PathBuf::from(field("worktree ")?),
                branch: field("branch refs/heads/").map(str::to_owned),
                head: field("HEAD ")?.chars().take(8).collect(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub root: PathBuf,
    pub remote_url: Option<String>,
    /// `origin/main`, as far as the clone knows it. Nothing is fetched.
    pub default_branch: Option<String>,
    pub current_branch: Option<String>,
    pub changed_files: u32,
    pub worktrees: Vec<Listed>,
}

/// The ref new work starts from: the remote's default branch, else the clone's own.
pub fn base_ref(repo: &Path) -> CoreResult<String> {
    if let Ok(head) = git(repo, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        return Ok(head);
    }

    if let Some(found) = FALLBACK_BASES.iter().find(|candidate| exists(repo, candidate)) {
        return Ok((*found).to_string());
    }

    for local in ["main", "master"] {
        if exists(repo, &format!("refs/heads/{local}")) {
            return Ok(local.to_string());
        }
    }

    git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
}

/// What a folder is, read without changing anything in it.
pub fn inspect(path: &Path) -> CoreResult<Inspection> {
    let root = PathBuf::from(git(path, &["rev-parse", "--show-toplevel"])?);
    let status = git(&root, &["status", "--porcelain"])?;
    let current = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]).ok().filter(|name| name != "HEAD");

    Ok(Inspection {
        remote_url: git(&root, &["remote", "get-url", "origin"]).ok(),
        default_branch: base_ref(&root).ok(),
        current_branch: current,
        changed_files: status.lines().filter(|line| !line.is_empty()).count() as u32,
        worktrees: parse_worktrees(&git(&root, &["worktree", "list", "--porcelain"])?),
        root,
    })
}

/// The person's global ignore file, as git itself would find it.
pub fn global_excludes() -> Option<String> {
    let configured =
        Command::new("git").args(["config", "--global", "--get", "core.excludesFile"]).output().ok().filter(|output| output.status.success());
    let named = configured.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|path| !path.is_empty());
    let home = dirs::home_dir().unwrap_or_default();
    let path = match named {
        Some(path) => path.strip_prefix("~/").map(|rest| home.join(rest)).unwrap_or_else(|| PathBuf::from(&path)),
        None => dirs::config_dir().unwrap_or_else(|| home.join(".config")).join("git/ignore"),
    };

    std::fs::read_to_string(path).ok()
}

// ---------- one working tree per thread ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// The ref the branch is compared with, e.g. `origin/main`.
    pub base: String,
    /// The commit the thread's own work starts after.
    pub base_commit: String,
    /// True when the branch was already there and the thread continues it.
    pub continued: bool,
    /// True when the local branch was behind origin's and was first moved up to it.
    pub caught_up: bool,
    /// Set when the local branch had diverged from origin's and, on a runner nobody sits at
    /// ([`OnDiverged::BackUpAndReset`]), was kept under a backup ref and moved to origin's.
    pub reset: Option<ResetToOrigin>,
}

/// What is done with a local branch that has diverged from origin's when a thread starts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDiverged {
    /// The desktop app: refused with both commits named, never reset; the person at the
    /// computer brings the two together.
    Refuse,
    /// A headless runner, where nobody is there to bring them together: the local tip (and the
    /// uncommitted changes of a tree taken over) is kept under `refs/teamhub/backup/<branch>/`,
    /// and the branch then continues from origin's.
    BackUpAndReset,
}

/// A branch that had diverged from origin's and was moved to it after a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetToOrigin {
    /// The local commit the branch was at, as a full id.
    pub ours: String,
    /// Origin's commit the branch is at now, as a full id.
    pub theirs: String,
    /// The ref that keeps `ours`, e.g. `refs/teamhub/backup/feature/WEB-1/1765432100`.
    pub backup: String,
    /// The ref that keeps a commit of the tree's uncommitted changes (tracked and untracked,
    /// on top of `ours`, and ignored files that origin's commit overwrites), when the tree had any.
    pub changes: Option<String>,
    /// What git said when it could not remove every untracked file of the tree, which then stay
    /// in it; the reset went on, since they are in `changes`.
    pub clean_failed: Option<String>,
}

/// A working tree at `path` with `branch` checked out. An existing branch is continued as the
/// clone last fetched it (the thread runtime fetches first): origin's branch when the clone has
/// no local one; a local one behind origin's is first fast-forwarded to it, one ahead of it or
/// equal to it is kept, and one that has diverged from it is refused, never reset. Otherwise
/// the branch is created from the base. Git refuses a branch that is checked out elsewhere,
/// and that refusal is passed on; such a branch is never moved.
pub fn create_worktree(repo: &Path, path: &Path, branch: &str) -> CoreResult<Worktree> {
    create_worktree_from(repo, path, branch, None, OnDiverged::Refuse)
}

/// [`create_worktree`], with a new branch started from `wanted_base` (a branch name, e.g.
/// `develop`) as the remote has it, when the clone has fetched it; otherwise from [`base_ref`].
/// A continued branch keeps the one of those two it left later, which is where it came from.
/// A local branch that has diverged from origin's is refused with [`OnDiverged::Refuse`]; with
/// [`OnDiverged::BackUpAndReset`] its tip is kept under a backup ref and the branch is moved to
/// origin's before the tree is made, unless it is checked out in another tree, which is then
/// named in the refusal and nothing is moved.
pub fn create_worktree_from(repo: &Path, path: &Path, branch: &str, wanted_base: Option<&str>, on_diverged: OnDiverged) -> CoreResult<Worktree> {
    if !is_branch_name(branch) {
        return Err(CoreError::git("worktree", format!("\"{branch}\" is not a usable branch name")));
    }

    if path.exists() {
        return Err(CoreError::git("worktree", format!("{} already exists", path.display())));
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // A tree whose folder somebody deleted is still on git's list; forgetting it is what
    // `git worktree prune` is for, and it touches nothing that exists.
    git(repo, &["worktree", "prune"])?;

    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/origin/{branch}");
    let (caught_up, reset) =
        if exists(repo, &local) && exists(repo, &remote) { catch_up(repo, branch, &local, &remote, on_diverged)? } else { (false, None) };
    let fetched = wanted_base
        .filter(|name| is_branch_name(name))
        .map(|name| format!("origin/{name}"))
        .filter(|remote| exists(repo, &format!("refs/remotes/{remote}")));
    let place = path.to_string_lossy().into_owned();
    let continued = exists(repo, &local) || exists(repo, &remote);
    let made = || -> CoreResult<(String, String)> {
        let base = match fetched {
            Some(named) if continued => {
                let tip = if exists(repo, &local) { &local } else { &remote };

                nearest_base(repo, tip, named, base_ref(repo)?)
            }
            Some(named) => named,
            None => base_ref(repo)?,
        };

        if exists(repo, &local) {
            git(repo, &["worktree", "add", &place, branch])?;
        } else if exists(repo, &remote) {
            git(repo, &["worktree", "add", "-b", branch, &place, &remote])?;
        } else {
            git(repo, &["worktree", "add", "-b", branch, &place, &base])?;
        }

        let base_commit = git(repo, &["merge-base", &local, &base]).or_else(|_| git(repo, &["rev-parse", &base]))?;

        Ok((base, base_commit))
    };
    // A branch already reset to origin's is named with its backup in any failure after it, since
    // the next thread finds it even with origin's and says nothing of it.
    let (base, base_commit) = made().map_err(|error| match &reset {
        Some(reset) => naming_backup(error, branch, &reset.backup, None),
        None => error,
    })?;

    Ok(Worktree { path: path.to_path_buf(), branch: branch.to_string(), base, base_commit, continued, caught_up, reset })
}

/// Whether `ancestor` is in the history of `descendant` (both full commit ids).
fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> CoreResult<bool> {
    let output = hardened_git().arg("-C").arg(repo).args(["merge-base", "--is-ancestor", ancestor, descendant]).output()?;

    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(CoreError::git("merge-base", String::from_utf8_lossy(&output.stderr).trim().to_string())),
    }
}

/// Whether some working tree of the clone, its own checkout included, has `reference` checked out.
fn checked_out(repo: &Path, reference: &str) -> CoreResult<bool> {
    Ok(checked_out_in(repo, reference)?.is_some())
}

/// The working tree of the clone, its own checkout included, that has `reference` checked out.
fn checked_out_in(repo: &Path, reference: &str) -> CoreResult<Option<PathBuf>> {
    let wanted = format!("branch {reference}");
    let listing = git(repo, &["worktree", "list", "--porcelain"])?;

    Ok(listing
        .split("\n\n")
        .find(|entry| entry.lines().any(|line| line == wanted))
        .and_then(|entry| entry.lines().find_map(|line| line.strip_prefix("worktree ")))
        .map(PathBuf::from))
}

/// Where a local branch stands against origin's, both read as full commit ids.
enum AgainstOrigin {
    /// Ahead of origin's or equal to it.
    Even,
    /// Strictly behind origin's: the local commit, then origin's.
    Behind(String, String),
    /// Neither contains the other: the local commit, then origin's.
    Diverged(String, String),
}

fn against_origin(repo: &Path, local: &str, remote: &str) -> CoreResult<AgainstOrigin> {
    let ours = git(repo, &["rev-parse", "--verify", &format!("{local}^{{commit}}")])?;
    let theirs = git(repo, &["rev-parse", "--verify", &format!("{remote}^{{commit}}")])?;

    if ours == theirs || is_ancestor(repo, &theirs, &ours)? {
        return Ok(AgainstOrigin::Even);
    }

    if !is_ancestor(repo, &ours, &theirs)? {
        return Ok(AgainstOrigin::Diverged(ours, theirs));
    }

    Ok(AgainstOrigin::Behind(ours, theirs))
}

/// The refusal of a branch that has diverged from origin's, naming both commits.
pub(crate) fn diverged_refusal(branch: &str, ours: &str, theirs: &str) -> CoreError {
    CoreError::git(
        "worktree",
        format!(
            "branch {branch} has diverged from origin/{branch}: the local branch is at {} and origin's at {}. It is not reset; bring the two together by hand (merge or rebase), then start the thread again",
            short_commit(ours),
            short_commit(theirs)
        ),
    )
}

/// The refusal of a branch that has diverged from origin's and is checked out in `tree`, where
/// a runner nobody sits at does not reset it: that tree has to go first.
fn diverged_checked_out(branch: &str, ours: &str, theirs: &str, tree: &Path) -> CoreError {
    CoreError::git(
        "worktree",
        format!(
            "branch {branch} has diverged from origin/{branch}: the local branch is at {} and origin's at {}. It is checked out in {}, so it is not reset to origin's; that tree has to be removed before a thread can continue the branch",
            short_commit(ours),
            short_commit(theirs),
            tree.display()
        ),
    )
}

pub(crate) fn short_commit(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

/// Brings the local branch up to origin's when it is only behind it: moved with the commit it
/// was read at as the expected value, so a branch that moved meanwhile is left alone. A branch
/// ahead of origin's or equal to it is kept, one checked out in a working tree is not moved
/// (git then refuses the new tree), and one that has diverged is refused, or with
/// [`OnDiverged::BackUpAndReset`] backed up and moved to origin's ([`reset_branch`]). True when
/// it was fast-forwarded; the reset when it was reset.
fn catch_up(repo: &Path, branch: &str, local: &str, remote: &str, on_diverged: OnDiverged) -> CoreResult<(bool, Option<ResetToOrigin>)> {
    let (ours, theirs) = match against_origin(repo, local, remote)? {
        AgainstOrigin::Even => return Ok((false, None)),
        AgainstOrigin::Diverged(ours, theirs) => {
            return match on_diverged {
                OnDiverged::Refuse => Err(diverged_refusal(branch, &ours, &theirs)),
                OnDiverged::BackUpAndReset => Ok((false, Some(reset_branch(repo, branch, local, ours, theirs)?))),
            };
        }
        AgainstOrigin::Behind(ours, theirs) => (ours, theirs),
    };

    if checked_out(repo, local)? {
        return Ok((false, None));
    }

    git(repo, &["update-ref", "-m", "team-hub: fast-forward to origin", local, &theirs, &ours])?;

    Ok((true, None))
}

/// Moves a local branch that has diverged from origin's and is checked out nowhere to origin's
/// commit, after its tip is kept under a backup ref; moved with the commit it was read at as
/// the expected value, as a fast-forward is. A branch checked out in some tree, the clone's own
/// checkout included, is refused with that tree named, before any backup is made.
fn reset_branch(repo: &Path, branch: &str, local: &str, ours: String, theirs: String) -> CoreResult<ResetToOrigin> {
    if let Some(tree) = checked_out_in(repo, local)? {
        return Err(diverged_checked_out(branch, &ours, &theirs, &tree));
    }

    let (backup, _) = back_up(repo, branch, &ours)?;

    git(repo, &["update-ref", "-m", "team-hub: reset to origin after a backup", local, &theirs, &ours])?;

    Ok(ResetToOrigin { ours, theirs, backup, changes: None, clean_failed: None })
}

/// Where backups of branches that were reset to origin's are kept, one folder per branch.
const BACKUP_REFS: &str = "refs/teamhub/backup";

/// The id of no object, as long as `like`: the old value that makes `update-ref` create a ref
/// only where there is none.
fn no_object(like: &str) -> String {
    "0".repeat(like.len())
}

/// Keeps `commit` under a new ref `refs/teamhub/backup/<branch>/<unix time>`; a second one in
/// the same second gets `-1`, `-2` and so on. A ref is only ever created, never overwritten.
/// Gives the ref and the last part of its name, which the backup of the tree's changes shares.
fn back_up(repo: &Path, branch: &str, commit: &str) -> CoreResult<(String, String)> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_secs()).unwrap_or_default();
    let mut failed = None;

    for attempt in 0..100 {
        let stem = if attempt == 0 { now.to_string() } else { format!("{now}-{attempt}") };
        let name = format!("{BACKUP_REFS}/{branch}/{stem}");

        if exists(repo, &name) {
            continue;
        }

        match git(repo, &["update-ref", "-m", "team-hub: backup before reset to origin", &name, commit, &no_object(commit)]) {
            Ok(_) => return Ok((name, stem)),
            Err(error) => failed = Some(error),
        }
    }

    Err(failed.unwrap_or_else(|| CoreError::git("update-ref", format!("no free name for a backup of {branch} under {BACKUP_REFS}"))))
}

/// What became of the branch of a working tree at rest that a thread starts in (one it takes
/// over, or its own when it is resumed), against origin's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeCatchUp {
    /// Nothing to do: no branch of that name on origin, or the local one is ahead of it or equal to it.
    Kept,
    /// The branch was behind origin's and the tree was fast-forwarded to it.
    Moved,
    /// The branch is behind origin's but the tree could not be fast-forwarded (it has changes, or
    /// is not on the branch); what to tell the thread, with both commits named.
    Behind(String),
    /// The branch has diverged from origin's: the local commit, then origin's, as full ids.
    /// Nothing was moved; whether the thread may go on from it is for the caller to decide.
    Diverged(String, String),
    /// The branch had diverged from origin's and, with [`OnDiverged::BackUpAndReset`], the tree
    /// was moved to origin's after its tip and its uncommitted changes were backed up.
    ResetToOrigin(ResetToOrigin),
}

/// Brings the branch checked out in `tree`, a working tree of `repo` at rest, up to origin's as
/// [`create_worktree_from`] does for a branch it checks out: a branch behind origin's is
/// fast-forwarded in the tree when the tree is on it and has no changes to tracked files, and
/// one ahead of it or equal to it is kept. One that has diverged is reported, never reset, with
/// [`OnDiverged::Refuse`]; with [`OnDiverged::BackUpAndReset`] it is backed up and the tree is
/// reset to origin's ([`reset_tree`]). A tree that cannot be fast-forwarded is left as it is and
/// said so.
pub fn catch_up_tree(repo: &Path, tree: &Path, branch: &str, on_diverged: OnDiverged) -> CoreResult<TreeCatchUp> {
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/origin/{branch}");

    if !is_branch_name(branch) || !exists(repo, &local) || !exists(repo, &remote) {
        return Ok(TreeCatchUp::Kept);
    }

    let (ours, theirs) = match against_origin(repo, &local, &remote)? {
        AgainstOrigin::Even => return Ok(TreeCatchUp::Kept),
        AgainstOrigin::Diverged(ours, theirs) => {
            return match on_diverged {
                OnDiverged::Refuse => Ok(TreeCatchUp::Diverged(ours, theirs)),
                OnDiverged::BackUpAndReset => reset_tree(repo, tree, branch, &local, ours, theirs),
            };
        }
        AgainstOrigin::Behind(ours, theirs) => (ours, theirs),
    };
    let on_branch = git_in_tree(repo, tree, &["symbolic-ref", "-q", "HEAD"]).is_ok_and(|head| head == local);
    let clean = git_in_tree(repo, tree, &["status", "--porcelain", "--untracked-files=no"]).is_ok_and(|changes| changes.is_empty());

    if on_branch && clean && git_in_tree(repo, tree, &["merge", "--ff-only", "--quiet", &theirs]).is_ok() {
        return Ok(TreeCatchUp::Moved);
    }

    Ok(TreeCatchUp::Behind(format!(
        "Branch {branch} is behind origin/{branch} (the tree is at {}, origin's at {}), and the tree could not be fast-forwarded to it (it has changes, or is not on the branch); this thread continues from the tree as it is",
        short_commit(&ours),
        short_commit(&theirs)
    )))
}

/// Resets the tree at rest that a thread on a runner nobody sits at takes over, whose branch has
/// diverged from origin's: the tree has to be on the branch, else it is reported as diverged and
/// left alone. First the branch's tip is kept under a backup ref, then the tree's uncommitted
/// changes under a second one ([`back_up_changes`]): tracked and untracked files, and ignored
/// ones that origin's commit would overwrite or remove ([`ignored_in_the_way`]). Only when both
/// are kept are the untracked files removed, under the ignore rules the backup was read with, so
/// ignored files stay, and the tree reset to origin's, which moves the branch. A file the tree
/// ignores and origin's rules do not stays as an untracked file. Untracked files that cannot be
/// removed do not stop the reset (they are kept in the backup); they are said. Any failure after
/// the backup names it. No `git stash`: its ref is shared by every tree of the clone, where other
/// threads work.
fn reset_tree(repo: &Path, tree: &Path, branch: &str, local: &str, ours: String, theirs: String) -> CoreResult<TreeCatchUp> {
    let on_branch = git_in_tree(repo, tree, &["symbolic-ref", "-q", "HEAD"]).is_ok_and(|head| head == local);

    if !on_branch {
        return Ok(TreeCatchUp::Diverged(ours, theirs));
    }

    let in_the_way = ignored_in_the_way(repo, tree, &theirs)?;
    let changed = !in_the_way.is_empty() || !git_in_tree(repo, tree, &["status", "--porcelain", "--untracked-files=all"])?.is_empty();
    let (backup, stem) = back_up(repo, branch, &ours)?;
    let changes = if changed {
        Some(back_up_changes(repo, tree, branch, &ours, &stem, &in_the_way).map_err(|error| naming_backup(error, branch, &backup, None))?)
    } else {
        None
    };
    let named = |error: CoreError| naming_backup(error, branch, &backup, changes.as_deref());

    // The branch is where it was read, so what was kept is all it had.
    if git_in_tree(repo, tree, &["rev-parse", "--verify", "HEAD^{commit}"]).map_err(named)? != ours {
        return Err(named(CoreError::git("reset", format!("branch {branch} moved while it was backed up; it is not reset"))));
    }

    // Git says each file it cannot remove; the first says enough.
    let clean_failed = git_in_tree(repo, tree, &["clean", "-f", "-d", "--quiet"])
        .err()
        .map(|error| error.to_string().lines().next().unwrap_or_default().to_string());

    git_in_tree(repo, tree, &["reset", "--hard", "--quiet", &theirs]).map_err(named)?;

    Ok(TreeCatchUp::ResetToOrigin(ResetToOrigin { ours, theirs, backup, changes, clean_failed }))
}

/// An error met after the tip of `branch` was kept under `backup` (and a tree's changes under
/// `changes`), with them named: the thread that fails says it, so they are found although the
/// reset may not have finished.
fn naming_backup(error: CoreError, branch: &str, backup: &str, changes: Option<&str>) -> CoreError {
    let changes = changes.map(|changes| format!(" and its uncommitted changes at {changes}")).unwrap_or_default();

    CoreError::git("reset", format!("{error}; branch {branch} had diverged from origin/{branch}, and its local tip is kept at {backup}{changes}"))
}

/// The paths of the tree that a reset to `theirs` overwrites or removes and that the backup of
/// its changes does not otherwise take in: not in the tree's index, so ignored or untracked, at
/// a path where `theirs` has a file, or in the way of one (a file where it has a folder). Read
/// from the files of `theirs` and the tree's index, not from a listing of ignored files, which
/// would walk every build folder. Nothing is read through a symlink: where a folder of the path
/// is a symlink or a file in the tree, that one is in the way, not what lies behind it, which
/// the reset leaves alone (and git cannot take a path beyond a symlink).
fn ignored_in_the_way(repo: &Path, tree: &Path, theirs: &str) -> CoreResult<Vec<String>> {
    let indexed = git_in_tree(repo, tree, &["ls-files", "-z"])?;
    let indexed: std::collections::HashSet<&str> = indexed.split('\0').filter(|path| !path.is_empty()).collect();
    let listed = git_in_tree(repo, tree, &["ls-tree", "-r", "-z", "--name-only", theirs])?;
    let mut found = std::collections::BTreeSet::new();

    for path in listed.split('\0').filter(|path| !path.is_empty() && !indexed.contains(path)) {
        // Its folders from the top: each one read has only real folders above it.
        let mut folders: Vec<&str> = Path::new(path).ancestors().skip(1).filter_map(Path::to_str).filter(|folder| !folder.is_empty()).collect();
        folders.reverse();
        let not_a_folder = folders.into_iter().find(|folder| std::fs::symlink_metadata(tree.join(folder)).is_ok_and(|metadata| !metadata.is_dir()));

        match not_a_folder {
            // A tracked one is in the backup already.
            Some(folder) if !indexed.contains(folder) => {
                found.insert(folder.to_string());
            }
            Some(_) => {}
            None if std::fs::symlink_metadata(tree.join(path)).is_ok() => {
                found.insert(path.to_string());
            }
            None => {}
        }
    }

    Ok(found.into_iter().collect())
}

/// Keeps what the tree holds that is not committed as a commit on top of `ours` under
/// `refs/teamhub/backup/<branch>/<stem>-changes`: tracked and untracked files, those staged with
/// `add -f`, and the ignored ones of `in_the_way`; other ignored files are not. It is read
/// through an index of its own in the tree's administrative folder, a copy of the tree's index,
/// removed afterwards, so neither the tree's index nor any ref but the new one is touched. The ref.
fn back_up_changes(repo: &Path, tree: &Path, branch: &str, ours: &str, stem: &str, in_the_way: &[String]) -> CoreResult<String> {
    let admin = admin_dir(repo, tree)?;
    let index = admin.join(format!("teamhub-backup-index-{}", std::process::id()));
    let paths = admin.join(format!("teamhub-backup-paths-{}", std::process::id()));
    let _ = std::fs::remove_file(&index);
    let seeded = match copy_index(&admin.join("index"), &index) {
        Ok(()) => Ok(String::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_in_tree_with_index(repo, tree, &index, &["read-tree", ours]),
        Err(error) => Err(error.into()),
    };
    let written = seeded
        .and_then(|_| git_in_tree_with_index(repo, tree, &index, &["add", "--all", "--", "."]))
        .and_then(|_| {
            if in_the_way.is_empty() {
                return Ok(String::new());
            }

            std::fs::write(&paths, in_the_way.join("\0"))?;
            git_in_tree_with_index(
                repo,
                tree,
                &index,
                &["--literal-pathspecs", "add", "--force", "--pathspec-file-nul", &format!("--pathspec-from-file={}", paths.display())],
            )
        })
        .and_then(|_| git_in_tree_with_index(repo, tree, &index, &["write-tree"]));
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(&paths);
    let written = written?;
    let message = format!("team-hub: uncommitted changes of {branch} before a reset to origin");
    let arguments: [&str; 7] = ["commit-tree", "--no-gpg-sign", "-p", ours, "-m", &message, &written];
    let output = hardened_git()
        .env("GIT_AUTHOR_NAME", "team-hub")
        .env("GIT_AUTHOR_EMAIL", "team-hub@localhost")
        .env("GIT_COMMITTER_NAME", "team-hub")
        .env("GIT_COMMITTER_EMAIL", "team-hub@localhost")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()?;
    let commit = finished(output, &arguments)?;
    let name = format!("{BACKUP_REFS}/{branch}/{stem}-changes");

    git(repo, &["update-ref", "-m", "team-hub: backup of uncommitted changes before reset to origin", &name, &commit, &no_object(&commit)])?;

    Ok(name)
}

/// Copies a tree's index to `to` with its modification time. Git trusts what an index says of a
/// file only when the file is older than the index; a copy dated now would make a file changed
/// within the second the index was last written look unchanged.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    let modified = std::fs::metadata(from)?.modified()?;

    std::fs::copy(from, to)?;
    std::fs::File::options().write(true).open(to)?.set_modified(modified)
}

/// The commit where the local `branch` left `base` (a remote-tracking name such as
/// `origin/main`, as a thread's base is kept): its working tree's fork point.
pub fn fork_point(repo: &Path, branch: &str, base: &str) -> CoreResult<String> {
    if !is_branch_name(branch) || base.starts_with('-') {
        return Err(CoreError::git("merge-base", format!("{branch} or {base} is not a branch")));
    }

    git(repo, &["merge-base", &format!("refs/heads/{branch}"), base])
}

/// Of two bases, the one `tip` left later: the one with fewer commits only the branch has, then
/// the one with fewer commits the branch does not have. `first` when they are as near.
fn nearest_base(repo: &Path, tip: &str, first: String, second: String) -> String {
    let count = |range: String| git(repo, &["rev-list", "--count", &range]).ok().and_then(|count| count.parse::<u64>().ok());
    let distance = |base: &str| Some((count(format!("{base}..{tip}"))?, count(format!("{tip}..{base}"))?));

    match (distance(&first), distance(&second)) {
        (Some(one), Some(two)) if two < one => second,
        (None, Some(_)) => second,
        _ => first,
    }
}

/// Never forced: git refuses while the tree holds changes, and the branch is left alone.
pub fn remove_worktree(repo: &Path, worktree: &Path) -> CoreResult<()> {
    git(repo, &["worktree", "remove", &worktree.to_string_lossy()]).map(|_| ())
}

/// The administrative folder of a working tree, found from the clone's side: the entry under
/// `.git/worktrees` whose `gitdir` file names this tree. The `.git` file inside the tree is
/// not trusted, because the thread could have pointed it somewhere else.
fn admin_dir(repo: &Path, worktree: &Path) -> CoreResult<PathBuf> {
    let not_registered = || CoreError::git("worktree", "this working tree is not registered in the repository");
    let wanted = std::fs::canonicalize(worktree)?;
    let common = PathBuf::from(git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
    let registry = std::fs::canonicalize(common.join("worktrees")).map_err(|_| not_registered())?;

    for entry in std::fs::read_dir(&registry)?.flatten() {
        let pointer = std::fs::read_to_string(entry.path().join("gitdir")).unwrap_or_default();
        let named = Path::new(pointer.trim()).parent().map(Path::to_path_buf);

        if named.and_then(|named| std::fs::canonicalize(named).ok()).is_some_and(|named| named == wanted) {
            return Ok(entry.path());
        }
    }

    Err(not_registered())
}

fn git_in_tree(repo: &Path, worktree: &Path, arguments: &[&str]) -> CoreResult<String> {
    in_tree(repo, worktree, &[], arguments)
}

/// [`git_in_tree`] with `index` as the index instead of the tree's own.
fn git_in_tree_with_index(repo: &Path, worktree: &Path, index: &Path, arguments: &[&str]) -> CoreResult<String> {
    in_tree(repo, worktree, &[("GIT_INDEX_FILE", index.as_os_str())], arguments)
}

fn in_tree(repo: &Path, worktree: &Path, variables: &[(&str, &OsStr)], arguments: &[&str]) -> CoreResult<String> {
    let admin = admin_dir(repo, worktree)?;
    let mut command = hardened_git();

    command.envs(variables.iter().copied());

    let output = command.arg("--git-dir").arg(admin).arg("--work-tree").arg(worktree).args(arguments).current_dir(worktree).output()?;

    finished(output, arguments)
}

/// What shell commands of a thread may write to outside its working tree, and what they may
/// not touch even there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteAccess {
    pub writable: Vec<String>,
    pub protected: Vec<String>,
}

/// Entries of a folder other than the one named.
fn others(folder: &Path, keep: &std::ffi::OsStr) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .map(|entries| entries.flatten().filter(|entry| entry.file_name() != keep).map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// Gives every local branch a file of its own under `refs/heads`. Branches that live only in
/// `packed-refs` have none, and a path that does not exist cannot be closed to a thread: it
/// could then create the file and so move the branch. The value written is the one the branch
/// already has, which is what git itself writes on the branch's next update.
fn unpack_branches(repo: &Path, common: &Path) -> CoreResult<()> {
    let listing = git(repo, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"])?;

    for line in listing.lines() {
        let Some((name, commit)) = line.split_once(' ') else { continue };
        let file = common.join(name);

        if !file.exists() && is_full_sha(commit) {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }

            std::fs::write(file, format!("{commit}\n"))?;
        }
    }

    Ok(())
}

/// What a thread's shell may write in the clone's `.git`, and what it may not.
///
/// A commit in a working tree needs four places: the object store, the tree's administrative
/// folder, and the folders that hold the ref and the reflog of its branch (git updates a ref
/// by writing `<ref>.lock` beside it and renaming, so the folder has to be writable, not only
/// the file). The agent's sandbox opens the whole `.git` of a working tree's clone by itself,
/// so everything else is closed here by name: every other branch (a thread must not be able
/// to move `main` under the main checkout), remote-tracking refs (a push is judged against
/// them), tags, `HEAD`, the index, `packed-refs`, hooks, config, the packs, the other
/// threads' trees, and the pointers of this tree back to the clone.
pub fn write_access(repo: &Path, worktree: &Path, branch: &str) -> CoreResult<WriteAccess> {
    let common = std::fs::canonicalize(git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?)?;
    let admin = admin_dir(repo, worktree)?;
    let text = |path: PathBuf| path.to_string_lossy().into_owned();
    let name = |text: &'static str| std::ffi::OsStr::new(text);

    unpack_branches(repo, &common)?;

    // Closed even when they do not exist yet, so they cannot be created either.
    let mut protected: Vec<PathBuf> = ["hooks", "config", "info", "modules", "HEAD", "index", "packed-refs", "objects/pack", "objects/info"]
        .map(|entry| common.join(entry))
        .to_vec();
    let open_at_top = ["objects", "refs", "logs", "worktrees"];

    protected.extend(others(&common, name("")).into_iter().filter(|path| !open_at_top.iter().any(|open| path.file_name() == Some(name(open)))));
    protected.extend(others(&common.join("refs"), name("heads")));
    protected.extend(others(&common.join("logs"), name("refs")));
    protected.extend(others(&common.join("logs/refs"), name("heads")));
    protected.extend(others(&common.join("worktrees"), admin.file_name().unwrap_or_default()));
    protected.extend(["commondir", "gitdir", "config.worktree"].map(|entry| admin.join(entry)));

    // Down the branch's path, everything beside it is closed: the other branches.
    let mut folders = Vec::new();

    for root in ["refs/heads", "logs/refs/heads"] {
        let mut folder = common.join(root);

        // The sandbox can only open a folder that exists; git would make these itself.
        std::fs::create_dir_all(common.join(root).join(branch).parent().unwrap_or(&folder))?;

        for part in Path::new(branch).components() {
            protected.extend(others(&folder, part.as_os_str()));
            folders.push(folder.clone());
            folder = folder.join(part);
        }
    }

    protected.sort();
    protected.dedup();

    let ref_folder = common.join("refs/heads").join(branch).parent().map(Path::to_path_buf).unwrap_or_else(|| common.join("refs/heads"));
    let log_folder = common.join("logs/refs/heads").join(branch).parent().map(Path::to_path_buf).unwrap_or_else(|| common.join("logs/refs/heads"));

    Ok(WriteAccess {
        writable: [common.join("objects"), ref_folder, log_folder, admin].into_iter().map(text).collect(),
        protected: protected.into_iter().map(text).collect(),
    })
}

/// Commits what the thread changed, for threads that have no shell to run git in. Run by the
/// app itself, so with the same precautions as every other call here: no hooks, the tree's
/// administrative folder named from the clone's side. With no paths, everything changed in
/// the tree is committed. Returns the new commit as `abc1234 Subject`.
///
/// `author` is who made it where nobody sits; none leaves it to git, which knows whose computer it is on.
pub fn commit(repo: &Path, worktree: &Path, message: &str, paths: &[String], author: Option<&CommitAuthor>) -> CoreResult<String> {
    if message.trim().is_empty() {
        return Err(CoreError::git("commit", "the commit needs a message"));
    }

    if let Some(bad) = paths.iter().find(|path| path.starts_with('-') || path.starts_with('/') || path.split('/').any(|part| part == "..")) {
        return Err(CoreError::git("commit", format!("\"{bad}\" is not a path inside the working tree")));
    }

    let mut add = vec!["add", "--"];

    if paths.is_empty() {
        add = vec!["add", "--all"];
    } else {
        add.extend(paths.iter().map(String::as_str));
    }

    git_in_tree(repo, worktree, &add)?;

    let variables: Vec<(&str, &OsStr)> = author.iter().flat_map(|author| author.variables()).map(|(name, value)| (name, OsStr::new(value))).collect();

    in_tree(repo, worktree, &variables, &["commit", "--quiet", "--message", message.trim()])?;
    git_in_tree(repo, worktree, &["log", "-1", "--format=%h %s"])
}

/// Who git says makes commits on this machine, when its keeper said so: in `GIT_AUTHOR_*` or in the
/// global configuration. Never what git makes up of the machine's name, nor what a clone's own
/// configuration holds: a clone is shared by the work of many people, and an agent's shell may write there.
pub fn own_author() -> Option<CommitAuthor> {
    author_named_in(Path::new("/"))
}

/// Whom git names for a commit made in `folder`, by the person's configuration and, in a clone, the clone's:
/// whose the commits of somebody's own computer are (TEAM-237). None where git would make a name up of the
/// account's and the machine's.
pub fn author_named_in(folder: &Path) -> Option<CommitAuthor> {
    let identity = git(folder, &["-c", "user.useConfigOnly=true", "var", "GIT_AUTHOR_IDENT"]).ok()?;
    let (name, rest) = identity.split_once(" <")?;
    let (email, _) = rest.split_once("> ")?;

    Some(CommitAuthor { name: name.to_string(), email: email.to_string() }).filter(CommitAuthor::is_usable)
}

fn commits_between(repo: &Path, range: &str) -> CoreResult<Vec<CommitInfo>> {
    let log = review_git(repo, &["log", "--reverse", "--format=%H%x1f%h%x1f%s%x1f%an%x1f%aI%x1e", range])?;

    Ok(log
        .split('\u{1e}')
        .filter_map(|entry| {
            let mut fields = entry.trim().split('\u{1f}');

            Some(CommitInfo {
                sha: fields.next().filter(|sha| !sha.is_empty())?.to_string(),
                short: fields.next()?.to_string(),
                subject: fields.next()?.to_string(),
                author: fields.next()?.to_string(),
                at: fields.next()?.to_string(),
            })
        })
        .collect())
}

/// Files in the tree that git does not track and does not ignore, with their text when they
/// are small text files. Links are named, never followed.
fn untracked(repo: &Path, worktree: &Path) -> CoreResult<Vec<PatchFile>> {
    let listing = git_in_tree(repo, worktree, &["ls-files", "--others", "--exclude-standard", "-z"])?;

    Ok(listing
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(|path| {
            let file = worktree.join(path);
            let readable = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_UNTRACKED_BYTES);
            let content = readable.then(|| std::fs::read(&file).ok()).flatten().and_then(|bytes| String::from_utf8(bytes).ok());

            untracked_file(path, content.as_deref())
        })
        .collect())
}

/// Everything the thread changed since `base_commit`: its commits, and the files as they are
/// in the tree now, committed or not. The index is not touched.
pub fn thread_changes(repo: &Path, worktree: &Path, base_commit: &str) -> CoreResult<(Vec<PatchFile>, Vec<CommitInfo>, u32)> {
    if !is_full_sha(base_commit) {
        return Err(CoreError::git("diff", "the thread's starting commit is not a commit id"));
    }

    let patch = git_in_tree(repo, worktree, &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M", base_commit])?;
    let status = git_in_tree(repo, worktree, &["status", "--porcelain"])?;
    let head = git_in_tree(repo, worktree, &["rev-parse", "HEAD"])?;
    let mut files = parse_patch(&patch);

    files.extend(untracked(repo, worktree)?);

    Ok((files, commits_between(repo, &format!("{base_commit}..{head}"))?, status.lines().filter(|line| !line.is_empty()).count() as u32))
}

pub fn head(repo: &Path, worktree: &Path) -> CoreResult<String> {
    git_in_tree(repo, worktree, &["rev-parse", "HEAD"])
}

// ---------- the push a person approved ----------

/// What a push of `branch` would send, pinned to the commit the branch points at now.
#[derive(Debug, Clone, PartialEq)]
pub struct PushRead {
    pub commit: String,
    /// What the server is taken to have already.
    pub base: String,
    pub remote_url: String,
    pub commits: Vec<CommitInfo>,
    pub files: Vec<PatchFile>,
    pub readings: Vec<CommitReading>,
    /// Why the push cannot go at all.
    pub blocked: Option<String>,
}

/// The server's branch as last seen, else the point where the branch left `base` (the ref the
/// thread started from), else where it left [`base_ref`].
fn pushed_base(repo: &Path, branch: &str, fallback: &str, base: Option<&str>) -> CoreResult<String> {
    let tracked = format!("refs/remotes/origin/{branch}");

    if exists(repo, &tracked) {
        return review_git(repo, &["rev-parse", &tracked]);
    }

    let base = match base.filter(|base| !base.starts_with('-') && exists(repo, base)) {
        Some(base) => base.to_string(),
        None => base_ref(repo)?,
    };

    review_git(repo, &["merge-base", &format!("refs/heads/{branch}"), &base]).or_else(|_| Ok(fallback.to_string()))
}

/// Reads what pushing `commit` (or the branch's tip) onto `branch` would send. Each commit is
/// read on its own against its parent, because a push sends history, not only the final state.
pub fn read_push(repo: &Path, branch: &str, commit: Option<&str>, fork_point: &str) -> CoreResult<PushRead> {
    read_push_onto(repo, branch, commit, fork_point, None)
}

/// Whether the server has `commit` already, so that pushing `branch` at it would send nothing.
pub fn on_server(repo: &Path, branch: &str, commit: &str, fork_point: &str, base: Option<&str>) -> bool {
    pushed_base(repo, branch, fork_point, base).is_ok_and(|known| known == commit)
}

/// [`read_push`] of a branch that started from `base`, e.g. `origin/develop`: until the server
/// has the branch, what it is taken to have is where the branch left that base.
pub fn read_push_onto(repo: &Path, branch: &str, commit: Option<&str>, fork_point: &str, base: Option<&str>) -> CoreResult<PushRead> {
    if !is_branch_name(branch) {
        return Err(CoreError::git("push", format!("\"{branch}\" is not a usable branch name")));
    }

    let commit = match commit {
        Some(sha) if is_full_sha(sha) && exists(repo, sha) => sha.to_string(),
        Some(_) => return Err(CoreError::git("push", "the commit to push is not a full commit id of this repository")),
        None => review_git(repo, &["rev-parse", "--verify", &format!("refs/heads/{branch}^{{commit}}")])?,
    };
    let remote_url = git(repo, &["remote", "get-url", "origin"]).map_err(|_| CoreError::git("push", "the repository has no remote called origin"))?;
    let base = pushed_base(repo, branch, fork_point, base)?;
    let mut read = PushRead {
        commit: commit.clone(),
        base: base.clone(),
        remote_url,
        commits: Vec::new(),
        files: Vec::new(),
        readings: Vec::new(),
        blocked: None,
    };

    if base == commit {
        read.blocked = Some("There is nothing to push: the server already has this commit.".to_string());

        return Ok(read);
    }

    if review_git(repo, &["merge-base", "--is-ancestor", &base, &commit]).is_err() {
        read.blocked =
            Some("The branch no longer grows out of what the server has (its history was rewritten). The app never force-pushes.".to_string());

        return Ok(read);
    }

    let range = format!("{base}..{commit}");
    let listing = review_git(repo, &["rev-list", "--reverse", "--parents", &format!("--max-count={}", MAX_PUSHED_COMMITS + 1), &range])?;
    let lines: Vec<&str> = listing.lines().filter(|line| !line.is_empty()).collect();

    if lines.len() > MAX_PUSHED_COMMITS {
        read.blocked = Some(format!("More than {MAX_PUSHED_COMMITS} commits: too many to read before pushing."));

        return Ok(read);
    }

    for line in &lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [sha, _parent] = parts[..] else {
            read.blocked = Some("The push contains a merge commit or a commit without a parent, which cannot be read as one change.".to_string());

            return Ok(read);
        };
        let tree = ["diff-tree", "-r", "--no-commit-id", "--no-renames", "--no-ext-diff", "--no-textconv"];
        let patch = ["-p", "--text", "--no-color", "--unified=0", "--src-prefix=a/", "--dst-prefix=b/"];

        read.readings.push(CommitReading {
            commit: sha.to_string(),
            raw: review_git(repo, &[&tree[..], &["--raw", "-z", "--no-abbrev", sha]].concat())?,
            numstat: review_git(repo, &[&tree[..], &["--numstat", "-z", sha]].concat())?,
            patch: review_git(repo, &[&tree[..], &patch[..], &[sha]].concat())?,
            message: review_git(repo, &["log", "-1", "--format=%B", sha])?,
        });
    }

    read.commits = commits_between(repo, &range)?;
    read.files = parse_patch(&review_git(repo, &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M", &base, &commit])?);

    Ok(read)
}

/// Sends exactly `commit` to `branch` on origin. Never forced: when the server's branch has
/// moved on, git refuses and so does this.
pub fn push(repo: &Path, branch: &str, commit: &str) -> CoreResult<()> {
    push_as(repo, branch, commit, None)
}

/// `push`, with a token for the remote where nobody is there to have signed git in.
pub fn push_as(repo: &Path, branch: &str, commit: &str, auth: Option<&RemoteAuth>) -> CoreResult<()> {
    if !is_branch_name(branch) || !is_full_sha(commit) {
        return Err(CoreError::git("push", "the branch or the commit is not spelled in full"));
    }

    let refspec = format!("{commit}:refs/heads/{branch}");
    let mut remote = match auth {
        Some(auth) => remote_git(Some(auth)),
        None => RemoteGit { command: hardened_git(), _system_helpers: None },
    };
    let output = remote.command().arg("-C").arg(repo).args(["push", "--porcelain", "origin", &refspec]).env_remove("GIT_OPTIONAL_LOCKS").output()?;

    finished(output, &["push"]).map(|_| ())
}

/// Whether the server's branch, as this clone last saw it, is at `commit`.
pub fn is_pushed(repo: &Path, branch: &str, commit: &str) -> bool {
    git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{branch}")]).is_ok_and(|tip| tip == commit)
}

// ---------- clones a runner keeps by itself ----------

/// The variable the token travels in: set for the one git command that needs it, read by the
/// credential helper below, and part of nothing else.
const REMOTE_PASSWORD_VARIABLE: &str = "TEAM_HUB_GIT_PASSWORD";
/// Answers git's question for a password from that variable and keeps nothing: `store` and
/// `erase` are ignored. GitHub takes a token as the password of any user name.
const CREDENTIAL_HELPER: &str = "!f() { test \"$1\" = get && printf 'username=x-access-token\\npassword=%s\\n' \"$TEAM_HUB_GIT_PASSWORD\"; }; f";

/// A token for one git host. It reaches git through the environment of a single command and
/// is offered only to addresses under `base`; it is never written to a config or put in a
/// remote's address.
#[derive(Debug, Clone)]
pub enum RemoteAuth {
    Token {
        base: String,
        token: Secret,
    },
    /// However the person at this computer has signed git in (a credential helper, the
    /// GitHub CLI): the desktop app has no token of its own and leaves that as it is. That
    /// includes a credential helper set only in git's system-wide config (the default of
    /// Homebrew's git and of Git for Windows); nothing else of that config is read.
    PersonsOwn,
}

impl RemoteAuth {
    pub fn new(base: &str, token: Secret) -> Self {
        Self::Token { base: base.trim_end_matches('/').to_string(), token }
    }
}

/// A git command that talks to the remote, with what it reads while it runs: keep it until
/// the command has finished.
struct RemoteGit {
    command: Command,
    _system_helpers: Option<SystemHelpers>,
}

impl RemoteGit {
    fn command(&mut self) -> &mut Command {
        &mut self.command
    }
}

/// Git for a command that talks to the remote without a person: no credential helper of the
/// machine sees the token or is asked to keep it, and nothing prompts. With the person's own
/// sign-in, the credential helpers of git's system-wide config are read too, and only those.
fn remote_git(auth: Option<&RemoteAuth>) -> RemoteGit {
    let mut command = hardened_git();
    let mut system_helpers = None;

    command.env_remove("GIT_OPTIONAL_LOCKS");

    match auth {
        Some(RemoteAuth::PersonsOwn) => {
            system_helpers = SystemHelpers::copy();

            if let Some(helpers) = &system_helpers {
                command.env_remove("GIT_CONFIG_NOSYSTEM").env("GIT_CONFIG_SYSTEM", helpers.config());
            }
        }
        Some(RemoteAuth::Token { base, token }) => {
            command
                .args(["-c", "credential.helper=", "-c", &format!("credential.{base}.helper={CREDENTIAL_HELPER}")])
                .env(REMOTE_PASSWORD_VARIABLE, token.expose());
        }
        None => {
            command.args(["-c", "credential.helper="]);
        }
    }

    RemoteGit { command, _system_helpers: system_helpers }
}

/// The `credential.helper` and `credential.<url>.helper` entries of git's system-wide config,
/// copied alone and in their order into a config file of their own, which git then reads in
/// place of the system-wide one. Git reads the system-wide config before the person's global
/// one, so their helpers keep their order and an empty value still clears the ones before it;
/// a `-c` would come after everything. The folder goes when this is dropped.
struct SystemHelpers {
    folder: PathBuf,
}

impl SystemHelpers {
    /// None when the system-wide config sets no helper (or the person told git not to read
    /// that config), or when the copy could not be made: git then reads none of it, as before.
    fn copy() -> Option<Self> {
        let entries = system_helper_entries();

        if entries.is_empty() {
            return None;
        }

        let helpers = Self { folder: private_folder()? };

        for (key, value) in &entries {
            let written = Command::new("git").arg("config").arg("--file").arg(helpers.config()).args(["--add", "--", key, value]).env("LC_ALL", "C").output();

            if !written.is_ok_and(|output| output.status.success()) {
                tracing::warn!("git's system-wide credential helpers could not be copied; git signs in without them");
                return None;
            }
        }

        Some(helpers)
    }

    fn config(&self) -> PathBuf {
        self.folder.join("config")
    }
}

impl Drop for SystemHelpers {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Key and value of each credential helper entry of git's system-wide config, in the
/// config's order. No config, or nothing in it, is no entry.
fn system_helper_entries() -> Vec<(String, String)> {
    if std::env::var("GIT_CONFIG_NOSYSTEM").is_ok_and(|value| !matches!(value.trim().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no" | "off")) {
        return Vec::new();
    }

    let Ok(output) = Command::new("git").args(["config", "--system", "--includes", "--null", "--get-regexp", r"^credential\.(.*\.)?helper$"]).env("LC_ALL", "C").output() else {
        return Vec::new();
    };

    if !output.status.success() {
        return Vec::new();
    }

    parse_config_entries(&String::from_utf8_lossy(&output.stdout))
}

/// `git config --null --get-regexp` output: `key\nvalue\0` for each entry. An entry without
/// a value (`key\0`) is left out: it names no helper.
fn parse_config_entries(output: &str) -> Vec<(String, String)> {
    output.split('\0').filter_map(|entry| entry.split_once('\n')).map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

/// A new folder in the temporary folder that only this user may enter: git runs what the
/// config in it says.
fn private_folder() -> Option<PathBuf> {
    let folder = std::env::temp_dir().join(format!("hub-git-system-helpers-{}", crate::config::random_id()));
    let mut builder = std::fs::DirBuilder::new();

    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    builder.create(&folder).ok().map(|()| folder)
}

/// Clones `url` into `path` without checking anything out: the clone only holds history, and
/// every piece of work gets a tree of its own.
pub fn clone(url: &str, path: &Path, auth: Option<&RemoteAuth>) -> CoreResult<()> {
    clone_with(url, path, auth, &["--no-checkout"])
}

/// Clones `url` into `path` as a person's own working copy: the default branch is checked out,
/// and nothing of the clone's configuration remembers how it was made.
pub fn clone_working_copy(url: &str, path: &Path, auth: Option<&RemoteAuth>) -> CoreResult<()> {
    clone_with(url, path, auth, &[])
}

fn clone_with(url: &str, path: &Path, auth: Option<&RemoteAuth>, options: &[&str]) -> CoreResult<()> {
    if url.starts_with('-') {
        return Err(CoreError::git("clone", "the repository's address is not usable"));
    }

    let mut remote = remote_git(auth);
    let output = remote.command().args(["clone", "--quiet"]).args(options).args(["--", url]).arg(path).output()?;

    finished(output, &["clone"]).map(|_| ())
}

/// Brings the clone up to date with origin: branches, tags, and branches deleted there.
pub fn fetch(repo: &Path, auth: Option<&RemoteAuth>) -> CoreResult<()> {
    let mut remote = remote_git(auth);
    let output = remote.command().arg("-C").arg(repo).args(["fetch", "--quiet", "--prune", "--tags", "origin"]).output()?;

    finished(output, &["fetch"]).map(|_| ())
}

/// [`fetch`], given up after `limit`: a remote that does not answer leaves the clone as it was,
/// without git's lock files ([`end_git`]), and whoever waits for the fetch is not held longer
/// than that and the grace git has to end in. Fetches origin with its own
/// refspecs and nothing else: no branch, option or address is passed in.
pub fn fetch_within(repo: &Path, auth: Option<&RemoteAuth>, limit: Duration) -> CoreResult<()> {
    let mut remote = remote_git(auth);
    let mut child = remote
        .command()
        .arg("-C")
        .arg(repo)
        .args(["fetch", "--quiet", "--prune", "--tags", "origin"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + limit;

    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            end_git(&mut child);

            return Err(CoreError::git("fetch", format!("origin did not answer within {} seconds", limit.as_secs())));
        }

        std::thread::sleep(Duration::from_millis(50));
    }

    finished(child.wait_with_output()?, &["fetch"]).map(|_| ())
}

/// How long a git given up on has to end by itself after SIGTERM before it is killed.
const GIT_END_GRACE: Duration = Duration::from_secs(2);

/// Ends a git that ran out of time. On unix it is asked first (SIGTERM), which git answers by
/// removing the lock files it holds (`packed-refs.lock`, `refs/remotes/origin/*.lock`) before
/// it exits, and killed only when it has not ended within [`GIT_END_GRACE`]: a SIGKILL alone
/// left those locks behind, and every later fetch, update-ref or worktree add of the clone
/// failed on them. Elsewhere it is killed at once.
fn end_git(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: the child has not been collected (its last `try_wait` found it running), so
        // the pid is still its.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }

        let deadline = Instant::now() + GIT_END_GRACE;

        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Ok(Some(_)) => return,
                Err(_) => break,
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

pub fn remote_url(repo: &Path) -> CoreResult<String> {
    git(repo, &["remote", "get-url", "origin"])
}

/// The top folder of the working copy `path` is in, as git writes it (links resolved): the
/// form a mapped clone's path is kept in.
pub fn top_level(path: &Path) -> CoreResult<PathBuf> {
    git(path, &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// The commit a branch, a tag or a commit id names, as the clone last fetched it. A branch
/// is read from origin, never from a local branch a thread may have moved.
pub fn resolve_commit(repo: &Path, reference: &str) -> CoreResult<String> {
    let reference = reference.trim();
    let unknown = || CoreError::git("rev-parse", format!("\"{reference}\" is not a branch, a tag or a commit of this repository"));

    if is_full_sha(reference) || (reference.len() >= 7 && reference.bytes().all(|byte| byte.is_ascii_hexdigit())) {
        if let Ok(commit) = git(repo, &["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")]) {
            return Ok(commit);
        }
    }

    if !is_branch_name(reference) {
        return Err(unknown());
    }

    [format!("refs/remotes/origin/{reference}"), format!("refs/tags/{reference}")]
        .iter()
        .find_map(|name| git(repo, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")]).ok())
        .ok_or_else(unknown)
}

/// A checkout of one commit in a folder of its own, with a repository of its own that holds
/// only that commit: whoever works there cannot reach the clone it came from. `branch`
/// names the checkout when the commit was asked for by branch, so tools that look show it.
pub fn checkout_copy(repo: &Path, commit: &str, folder: &Path, branch: Option<&str>) -> CoreResult<()> {
    if !is_full_sha(commit) {
        return Err(CoreError::git("checkout", "the commit to check out is not a full commit id"));
    }

    std::fs::create_dir_all(folder)?;

    let source = std::fs::canonicalize(repo)?.to_string_lossy().into_owned();
    // A commit is asked for by id, which a repository hands out only when told it may.
    let upload = "git -c uploadpack.allowAnySHA1InWant=true upload-pack";

    git(folder, &["init", "--quiet"])?;
    git(folder, &["fetch", "--quiet", "--depth=1", "--no-tags", "--upload-pack", upload, &source, commit])?;

    match branch.filter(|name| is_branch_name(name)) {
        Some(name) => git(folder, &["checkout", "--quiet", "-B", name, "FETCH_HEAD"])?,
        None => git(folder, &["checkout", "--quiet", "--detach", "FETCH_HEAD"])?,
    };

    Ok(())
}

/// What a thread has committed: the commits after `base` up to `head`, and their diff.
#[derive(Debug, Clone, PartialEq)]
pub struct Committed {
    pub commits: Vec<CommitInfo>,
    pub files: Vec<PatchFile>,
    pub patch: String,
}

/// Read the way a push is read: nothing the thread configured changes what is shown.
pub fn committed(repo: &Path, base: &str, head: &str) -> CoreResult<Committed> {
    if !is_full_sha(base) || !is_full_sha(head) {
        return Err(CoreError::git("diff", "the commits to compare are not full commit ids"));
    }

    let patch = review_git(repo, &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M", base, head])?;

    Ok(Committed { commits: commits_between(repo, &format!("{base}..{head}"))?, files: parse_patch(&patch), patch })
}

/// Whether origin has the branch at all, as this clone last saw it.
pub fn on_remote(repo: &Path, branch: &str) -> bool {
    is_branch_name(branch) && exists(repo, &format!("refs/remotes/origin/{branch}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_helper_entries_keep_their_order_and_values_as_written() {
        let output = "credential.helper\nosxkeychain\0credential.https://github.com.helper\n\0credential.https://github.com.helper\n!gh auth git-credential \"x\"\nsecond line\0credential.helper\0";

        assert_eq!(
            parse_config_entries(output),
            [
                ("credential.helper".to_string(), "osxkeychain".to_string()),
                ("credential.https://github.com.helper".to_string(), String::new()),
                ("credential.https://github.com.helper".to_string(), "!gh auth git-credential \"x\"\nsecond line".to_string()),
            ]
        );
        assert!(parse_config_entries("").is_empty());
    }

    #[test]
    fn remotes_are_recognised_in_every_spelling() {
        for url in [
            "git@github.com:Acme/Web.git",
            "https://github.com/acme/web",
            "https://github.com/acme/web.git/",
            "ssh://git@github.com/acme/web.git",
            "https://token@github.com/acme/web.git",
        ] {
            assert_eq!(repo_of_remote(url).as_deref(), Some("acme/web"), "{url}");
            assert!(remote_matches(url, "Acme/web"));
        }

        assert!(!remote_matches("git@github.com:acme/api.git", "acme/web"));
        assert_eq!(repo_of_remote("/srv/git/web.git").as_deref(), Some("git/web"));
        assert_eq!(repo_of_remote("web"), None);
    }

    #[test]
    fn a_branch_name_cannot_smuggle_an_option_or_another_ref() {
        assert!(is_branch_name("feature/WEB-12-login-form"));
        assert!(is_branch_name("fix/WEB-1"));

        for bad in ["", "-f", "--upload-pack=x", "a..b", "a b", "refs/heads/x:refs/heads/y", "x@{1}", "a//b", "/a", "a/", "a.lock", "a;b", "$(x)"] {
            assert!(!is_branch_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_worktree_listing_skips_the_main_checkout() {
        let porcelain = "worktree /repos/web\nHEAD 1111111111111111\nbranch refs/heads/main\n\nworktree /data/worktrees/web/web-12\nHEAD 2222222222222222\nbranch refs/heads/feature/WEB-12-login\n\nworktree /data/worktrees/web/detached\nHEAD 3333333333333333\ndetached\n";
        let listed = parse_worktrees(porcelain);

        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].branch.as_deref(), Some("feature/WEB-12-login"));
        assert_eq!((listed[1].branch.as_deref(), listed[1].head.as_str()), (None, "33333333"));
    }
}
