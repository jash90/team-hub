//! Reading the connected projects: what is new since the last read goes into the code tables of the
//! `github` module, which links it to issues.
//!
//! Nothing read here moves an issue: a merge request read is marked as one whose rules have run.
//!
//! Everything is asked before the transaction that stores it, and before every request and again in that
//! transaction it is checked that GitLab may still be read (`going_on`): that the module is on, and the
//! project and the connection are the ones the read began with.
//!
//! A read has limits of time and of bytes. What it cannot do without is asked first (`read`), and when that
//! goes over a limit, nothing is stored. The rest ends early without an error: what was read by then is
//! stored, and the next read goes on from there.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::services::project_modules::on_in_project;
use hub_app::{Actor, ApiError, ApiResult, App, Tx};
use hub_core::dev::PrState;
use hub_core::Id;
use hub_mod_github::drift::recompute_drift;
use hub_mod_github::ingest::{normalize_time, project_keys, upsert_branch, upsert_commits, upsert_pr, CommitAuthor, NewCommit, NewPull};
use hub_mod_github::model::GithubSyncReport;
use rusqlite::Connection;
use serde_json::json;

use crate::answers::{Branch, Commit, MergeRequest, Pipeline, Project};
use crate::client::{unreadable, Fault, Gitlab, Limits, Listed};
use crate::connection::{self, connected, Connected};
use crate::ID;

/// How far back the commits of the first read go.
const FIRST_DAYS: i64 = 30;
/// How far a read goes back behind the one before it: the clocks of two servers differ, and GitLab works
/// some things out late.
const OVERLAP_MINUTES: i64 = 30;
const COMMIT_PAGES: usize = 10;
/// How many merge requests, branches with new commits and vanished branches one read asks about one by one.
/// The rest is left to the next read, which finds them again.
const ONE_BY_ONE: usize = 100;

/// A project of GitLab connected to a project here.
#[derive(Debug, Clone)]
pub struct Repo {
    pub id: Id,
    pub project_id: Id,
    pub org_id: Id,
    pub remote_id: i64,
    pub full_name: String,
    pub last_synced_at: Option<String>,
    /// The merge requests changed until then are still to be read.
    older_than: Option<String>,
}

const REPO_SELECT: &str = "SELECT r.id, r.project_id, l.org_id, l.remote_id, r.owner || '/' || r.name, r.last_synced_at, l.older_than
    FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id";

fn map_repo(row: &rusqlite::Row) -> rusqlite::Result<Repo> {
    Ok(Repo {
        id: row.get(0)?,
        project_id: row.get(1)?,
        org_id: row.get(2)?,
        remote_id: row.get(3)?,
        full_name: row.get(4)?,
        last_synced_at: row.get(5)?,
        older_than: row.get(6)?,
    })
}

pub fn repo(connection: &Connection, id: Id) -> ApiResult<Option<Repo>> {
    query_one(connection, &format!("{REPO_SELECT} WHERE l.repo_id = ?1"), [id], map_repo)
}

/// A condition for the projects (`r.project_id`) GitLab is read for: both modules are on, this one to read
/// and `github` to show it, and the organization is neither to be deleted nor suspended.
fn may_be_read() -> String {
    format!(
        "{} AND {} AND l.org_id IN {WORKING_ORGS}",
        on_in_project(ID, "r.project_id"),
        on_in_project("github", "r.project_id")
    )
}

/// Whether what a read of `repo` began with still holds.
fn going_on(app: &App, connection: &Connection, repo: &Repo, stamp: &str) -> ApiResult<bool> {
    if !app.module_enabled(ID) {
        return Ok(false);
    }

    let still = query_one(
        connection,
        &format!(
            "SELECT 1 FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id JOIN gl_connection c ON c.org_id = l.org_id
             WHERE l.repo_id = ?1 AND c.connected_at = ?2 AND {}",
            may_be_read()
        ),
        (repo.id, stamp),
        |_| Ok(()),
    )?;

    Ok(still.is_some())
}

/// Where a project of GitLab is, as the API describes it.
pub struct Place {
    pub owner: String,
    pub name: String,
    pub url: String,
    pub default_branch: String,
}

pub fn place(about: &Project, base_url: &str) -> Option<Place> {
    let path = &about.path_with_namespace;
    let (owner, name) = path.rsplit_once('/')?;
    // It becomes a link, so nothing but a web address is taken.
    let url = about.web_url.as_ref().filter(|url| url.starts_with("https://") || url.starts_with("http://"));

    Some(Place {
        owner: owner.to_string(),
        name: name.to_string(),
        url: url.cloned().unwrap_or_else(|| format!("{base_url}/{path}")),
        default_branch: about.default_branch.clone().unwrap_or_else(|| "main".to_string()),
    })
}

fn is_open(mr: &MergeRequest) -> bool {
    !matches!(mr.state.as_deref(), Some("merged" | "closed"))
}

fn new_pull(mr: &MergeRequest) -> NewPull<'_> {
    let time = |at: &Option<String>| at.as_deref().map(normalize_time);

    NewPull {
        number: mr.iid,
        title: mr.title.as_deref().unwrap_or(""),
        body: mr.description.as_deref().unwrap_or(""),
        // "locked" is a merge request on its way to being merged.
        state: match mr.state.as_deref() {
            Some("merged") => PrState::Merged,
            Some("closed") => PrState::Closed,
            _ => PrState::Open,
        },
        draft: mr.draft,
        author: mr.author.as_ref().and_then(|author| author.username.as_deref()),
        head_ref: mr.source_branch.as_deref().unwrap_or(""),
        head_sha: mr.sha.as_deref(),
        base_ref: mr.target_branch.as_deref().unwrap_or(""),
        // Made from the project's address, so that no answer puts another one into a link.
        url: None,
        additions: None,
        deletions: None,
        created_at: time(&mr.created_at),
        updated_at: time(&mr.updated_at),
        merged_at: time(&mr.merged_at),
        closed_at: time(&mr.closed_at),
    }
}

fn new_commit(commit: &Commit) -> NewCommit<'_> {
    NewCommit {
        sha: &commit.id,
        message: commit.message.as_deref().unwrap_or(""),
        url: None,
        at: commit.authored_date.as_deref().map(normalize_time).unwrap_or_else(now_iso),
        // A commit names no account on GitLab.
        author: CommitAuthor { name: commit.author_name.clone(), login: None, email: commit.author_email.clone() },
    }
}

/// What a pipeline says about a merge request's checks. One that waits for somebody (`manual`) is not over.
fn checks_of(status: &str) -> &'static str {
    match status {
        "success" | "skipped" => "passing",
        "failed" | "canceled" => "failing",
        _ => "running",
    }
}

/// An open merge request asked about on its own.
struct Verdict {
    pull: MergeRequest,
    review: &'static str,
    commented: bool,
    checks: Option<&'static str>,
}

/// An answer that may be kept from the token, or not exist in this edition of GitLab.
fn if_shown<T: Default>(answer: Result<T, Fault>) -> Result<T, Fault> {
    match answer {
        Err(Fault::Forbidden | Fault::Missing) => Ok(T::default()),
        other => other,
    }
}

fn verdict(gitlab: &Gitlab, project: i64, number: i64) -> Result<Option<Verdict>, Fault> {
    let pull = match gitlab.merge_request(project, number) {
        Err(Fault::Missing) => return Ok(None),
        answer => answer?,
    };
    let approvals = if_shown(gitlab.approvals(project, number))?;
    let reviewers = if_shown(gitlab.reviewers(project, number))?;
    let any = |state: &str| reviewers.iter().any(|reviewer| reviewer.state.as_deref() == Some(state));
    // `approved` alone is also true of a project that asks for no approvals.
    let approved = approvals.approved_by.is_some_and(|people| !people.is_empty());
    let commented = any("reviewed");

    Ok(Some(Verdict {
        review: match () {
            _ if any("requested_changes") => "changes_requested",
            _ if approved => "approved",
            _ if commented => "commented",
            _ => "pending",
        },
        commented,
        checks: pull.head_pipeline.as_ref().and_then(|pipeline| pipeline.status.as_deref()).map(checks_of),
        pull,
    }))
}

/// What is known of a project from the reads before.
struct Known {
    /// Open merge requests: number, head, and whether their reviews are known.
    open: Vec<(i64, Option<String>, bool)>,
    /// Every branch with its head, when it was last seen to change, and whether it is gone.
    branches: HashMap<String, (Option<String>, String, bool)>,
}

fn known(connection: &Connection, repo: Id) -> ApiResult<Known> {
    Ok(Known {
        open: query_all(connection, "SELECT number, head_sha, review IS NOT NULL FROM gh_pr WHERE repo_id = ?1 AND state = 'open'", [repo], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?,
        branches: query_all(connection, "SELECT name, sha, updated_at, deleted FROM gh_branch WHERE repo_id = ?1", [repo], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?
        .into_iter()
        .collect(),
    })
}

/// The open merge requests to ask about one by one: those that changed, those with a pipeline that did,
/// and those a read before did not get to.
fn to_ask(pulls: &[MergeRequest], pipelines: &[Pipeline], known: &Known) -> Vec<i64> {
    let listed: HashSet<i64> = pulls.iter().map(|pull| pull.iid).collect();
    let heads: HashSet<&str> = pipelines.iter().filter_map(|pipeline| pipeline.sha.as_deref()).collect();
    // A pipeline of the merged result runs on a commit of its own and names the merge request.
    let named: HashSet<i64> = pipelines
        .iter()
        .filter_map(|pipeline| pipeline.of.as_deref()?.strip_prefix("refs/merge-requests/")?.split('/').next()?.parse().ok())
        .collect();
    let mut numbers: Vec<i64> = pulls.iter().filter(|pull| is_open(pull)).map(|pull| pull.iid).collect();

    numbers.extend(
        known
            .open
            .iter()
            .filter(|(number, head, asked)| {
                !listed.contains(number) && (!asked || named.contains(number) || head.as_deref().is_some_and(|head| heads.contains(head)))
            })
            .map(|(number, _, _)| number),
    );

    numbers
}

/// Where the merge requests begin that a list which ended early leaves to the next reads: at the oldest one
/// it has. A millisecond later, as GitLab keeps finer times than it writes, and always earlier than `before`,
/// where this list began, so that every read gets further.
fn rest(listed: &Listed<MergeRequest>, before: Option<&str>) -> Option<String> {
    if listed.complete {
        return None;
    }

    let time = |text: &str| DateTime::parse_from_rfc3339(text).ok().map(|at| at.with_timezone(&Utc));
    let step = ChronoDuration::milliseconds(1);
    let oldest = listed.items.iter().filter_map(|mr| time(mr.updated_at.as_deref()?)).min()? + step;
    let rest = before.and_then(time).map_or(oldest, |before| oldest.min(before - step));

    Some(rest.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The branches of a project as they are now, and the commits that came with their new heads.
#[derive(Default)]
struct Heads {
    /// Name, head, and when the head was committed.
    seen: Vec<(String, String, Option<String>)>,
    gone: Vec<String>,
    commits: Vec<Commit>,
}

/// What became of the branches since the read before this one, which began after `since`. One left out for
/// lack of room keeps its old head, and is found to have moved again next time.
fn heads(gitlab: &Gitlab, project: i64, listed: Listed<Branch>, default_branch: &str, since: Option<&str>, known: &Known) -> Result<Heads, Fault> {
    let mut heads = Heads::default();
    let branches: Vec<(String, String, Option<String>)> =
        listed.items.into_iter().map(|branch| (branch.name, branch.commit.id, branch.commit.committed_date.as_deref().map(normalize_time))).collect();
    let names: HashSet<&str> = branches.iter().map(|(name, _, _)| name.as_str()).collect();
    let vanished: Vec<&String> =
        known.branches.iter().filter(|(name, (_, _, deleted))| !deleted && !names.contains(name.as_str())).map(|(name, _)| name).collect();

    // Only a list read to its end says that a branch is gone. One of several pages may have skipped a
    // branch while others were being deleted, so then GitLab is asked for each.
    if listed.complete && listed.pages <= 1 {
        heads.gone = vanished.into_iter().cloned().collect();
    } else if listed.complete {
        for name in vanished.into_iter().take(ONE_BY_ONE) {
            let gone = gitlab.if_room(|| match gitlab.branch(project, name) {
                Err(Fault::Missing) => Ok(true),
                answer => answer.map(|_| false),
            })?;

            if gone == Some(true) {
                heads.gone.push(name.clone());
            }
        }
    }

    // The first read has the commits of all branches already.
    let Some(since) = since else {
        heads.seen = branches;

        return Ok(heads);
    };
    let trunk = branches.iter().find(|(name, _, _)| name == default_branch).map(|(_, sha, _)| sha.clone());
    let mut asked = 0;

    for (name, sha, at) in branches {
        let stored = known.branches.get(&name).and_then(|(sha, _, _)| sha.as_ref());
        // A new branch brings what the default branch does not have.
        let from = stored.or(trunk.as_ref()).filter(|from| **from != sha);

        if let Some(from) = from {
            if asked == ONE_BY_ONE {
                continue;
            }

            asked += 1;
            let new = gitlab.if_room(|| match gitlab.commits(project, Some(&format!("{from}..{sha}")), None, COMMIT_PAGES) {
                // The old head is gone from the repository after a forced push.
                Err(Fault::Missing) => if_shown(gitlab.commits(project, Some(&sha), Some(since), COMMIT_PAGES)),
                answer => answer,
            })?;

            let Some(new) = new else { continue };
            heads.commits.extend(new);
        }

        heads.seen.push((name, sha, at));
    }

    Ok(heads)
}

fn days_ago(days: i64) -> String {
    (Utc::now() - ChronoDuration::days(days)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Where a read begins: some time before the last one did; none for the first.
fn since(repo: &Repo) -> Option<String> {
    let last = DateTime::parse_from_rfc3339(repo.last_synced_at.as_deref()?).ok()?;

    Some((last.with_timezone(&Utc) - ChronoDuration::minutes(OVERLAP_MINUTES)).to_rfc3339_opts(SecondsFormat::Secs, true))
}

/// What one read brought.
struct Reading {
    began: String,
    place: Place,
    pulls: Vec<MergeRequest>,
    /// See `Repo`.
    older_than: Option<String>,
    verdicts: Vec<Verdict>,
    /// Merge requests whose reviews and checks are left to the next read.
    unanswered: Vec<i64>,
    heads: Heads,
    known: Known,
    held: Option<Duration>,
}

fn read(app: &App, gitlab: &Gitlab, base_url: &str, repo: &Repo) -> Result<Reading, Fault> {
    let began = now_iso();
    let project = repo.remote_id;
    let since = since(repo);
    let about = gitlab.project(project)?;
    let place = place(&about, base_url).ok_or_else(unreadable)?;
    let known = app.read(|connection| known(connection, repo.id))?;

    // First what the next read would not find again. All of it, or nothing is stored.
    let branches = match about.has_repository() {
        true if about.empty_repo == Some(true) => Some(Listed::none()),
        true => Some(gitlab.branches(project)?),
        false => None,
    };
    let recent = match (&since, &branches) {
        (None, Some(listed)) if !listed.items.is_empty() => gitlab.commits(project, None, Some(&days_ago(FIRST_DAYS)), COMMIT_PAGES)?,
        _ => Vec::new(),
    };
    // The merge requests of the first read bring their pipelines themselves.
    let pipelines = match &since {
        Some(since) if about.has_pipelines() => if_shown(gitlab.pipelines(project, since))?,
        _ => Vec::new(),
    };
    let changed = match about.has_merge_requests() {
        true => gitlab.merge_requests(project, since.as_deref(), None)?,
        false => Listed::none(),
    };

    // From here on, what there is no room for is left to the next read.
    let mut older_than = if changed.complete { repo.older_than.clone() } else { rest(&changed, None) };
    let mut heads = match branches {
        Some(listed) => heads(gitlab, project, listed, &place.default_branch, since.as_deref(), &known)?,
        None => Heads::default(),
    };
    heads.commits.extend(recent);

    let asked = to_ask(&changed.items, &pipelines, &known);
    let (now, later) = asked.split_at(asked.len().min(ONE_BY_ONE));
    let mut verdicts = Vec::new();
    let mut unanswered = later.to_vec();

    for number in now {
        match gitlab.if_room(|| verdict(gitlab, project, *number))? {
            Some(verdict) => verdicts.extend(verdict),
            None => unanswered.push(*number),
        }
    }

    let mut pulls = changed.items;

    // The older ones that the reads before did not get to. Their reviews are the next read's.
    if let Some(before) = older_than.clone().filter(|_| changed.complete && about.has_merge_requests()) {
        if let Some(older) = gitlab.if_room(|| gitlab.merge_requests(project, None, Some(&before)))? {
            older_than = rest(&older, Some(&before));
            pulls.extend(older.items);
        }
    }

    Ok(Reading { began, place, pulls, older_than, verdicts, unanswered, heads, known, held: gitlab.held() })
}

fn store(tx: &Tx, repo: &Repo, reading: &Reading) -> ApiResult<GithubSyncReport> {
    let Reading { place, known, .. } = reading;
    let full_name = format!("{}/{}", place.owner, place.name);
    let projects = project_keys(tx, repo.org_id)?;
    let mut pulls: HashSet<i64> = HashSet::new();
    let mut touched: Vec<Id> = Vec::new();

    // First, as the addresses of what follows are made from the project's. A project that was renamed or
    // moved to another group is the same one.
    tx.execute(
        "UPDATE gh_repo SET owner = ?1, name = ?2, web_url = ?3, default_branch = ?4, last_synced_at = ?5, sync_error = NULL, pulls_backfilled = 1
         WHERE id = ?6",
        (&place.owner, &place.name, &place.url, &place.default_branch, &reading.began, repo.id),
    )?;
    tx.execute("UPDATE gl_project SET older_than = ?1 WHERE repo_id = ?2", (&reading.older_than, repo.id))?;

    for pull in reading.pulls.iter().chain(reading.verdicts.iter().map(|verdict| &verdict.pull)).map(new_pull) {
        pulls.insert(pull.number);
        touched.extend(upsert_pr(tx, repo.id, &full_name, &pull, &projects)?.issues);
    }

    for verdict in &reading.verdicts {
        tx.execute(
            "UPDATE gh_pr SET review = ?1, commented = ?2, checks = ?3 WHERE repo_id = ?4 AND number = ?5",
            (verdict.review, verdict.commented, verdict.checks, repo.id, verdict.pull.iid),
        )?;
    }

    for number in &reading.unanswered {
        tx.execute("UPDATE gh_pr SET review = NULL WHERE repo_id = ?1 AND number = ?2", (repo.id, number))?;
    }

    // Reading moves no issue. The rules count as run for what a merge request is now, so that nothing read
    // before they apply to GitLab moves an issue once they do.
    tx.execute(
        "UPDATE gh_pr SET rules_ran = iif(state = 'merged', 'merged', 'opened')
         WHERE repo_id = ?1 AND state != 'closed' AND rules_ran IS NOT iif(state = 'merged', 'merged', 'opened')",
        [repo.id],
    )?;

    for (name, sha, committed_at) in &reading.heads.seen {
        let at = match known.branches.get(name) {
            Some((stored, at, false)) if stored.as_ref() == Some(sha) => at,
            None => committed_at.as_ref().unwrap_or(&tx.now),
            _ => &tx.now,
        };

        touched.extend(upsert_branch(tx, repo.id, &full_name, name, Some(sha), at, &projects)?.0);
    }

    for name in &reading.heads.gone {
        tx.execute("UPDATE gh_branch SET deleted = 1, updated_at = ?1 WHERE repo_id = ?2 AND name = ?3", (&tx.now, repo.id, name))?;
        touched.extend(query_all(
            tx,
            "SELECT f.issue_id FROM gh_ref f JOIN gh_branch b ON b.id = f.ref_id WHERE f.kind = 'branch' AND b.repo_id = ?1 AND b.name = ?2",
            (repo.id, name),
            |row| row.get::<_, Id>(0),
        )?);
    }

    let commits: Vec<NewCommit> = reading.heads.commits.iter().map(new_commit).collect();
    // The commands in the messages are not run.
    let (issues, _, stored) = upsert_commits(tx, repo.id, &full_name, &commits, &projects)?;
    touched.extend(issues);
    touched.sort_unstable();
    touched.dedup();
    recompute_drift(tx, &touched)?;
    tx.emit("github.synced", Some(repo.project_id), None, json!({ "repo": full_name }))?;

    Ok(GithubSyncReport {
        pulls: pulls.len() as i64,
        branches: reading.heads.seen.len() as i64,
        commits: stored,
        linked_issues: touched.len() as i64,
    })
}

/// What is being read right now, of every application in this process.
static READING: LazyLock<Mutex<HashSet<(PathBuf, Claimed)>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Claimed {
    /// A project, by its id here: two reads of it never store over one another.
    Project(Id),
    /// The projects of an organization, one after another: each read takes memory of its own and asks the
    /// same GitLab.
    Organization(Id),
    /// One project of an organization, for somebody who waits for it.
    ByHand(Id),
}

/// Held while something is read; given back when it is dropped.
struct Claim((PathBuf, Claimed));

impl Claim {
    /// Nothing when somebody else holds it.
    fn take(app: &App, what: Claimed) -> Option<Self> {
        let slot = (app.config.database_path(), what);
        let free = READING.lock().unwrap_or_else(PoisonError::into_inner).insert(slot.clone());

        // Made only when it is free: dropping one gives the claim back, whoever holds it.
        free.then(|| Self(slot))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        READING.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.0);
    }
}

/// Whether any project is being read right now; for the tests, which wait for the end of a first read.
#[doc(hidden)]
pub fn at_work(app: &App) -> bool {
    let database = app.config.database_path();

    READING.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|(of, _)| *of == database)
}

/// The answer or the error, after noting on the connection what the error says about it: a rejected token
/// ends the reading, and a wait GitLab asks for is kept to. A 401 for one project alone, which GitLab also
/// answers where the token may not look, is not the token's.
pub fn confirmed<T>(app: &App, org_id: Id, stamp: &str, gitlab: &Gitlab, outcome: Result<T, Fault>) -> ApiResult<T> {
    match outcome {
        Err(Fault::Rejected) if !matches!(gitlab.user(), Err(Fault::Rejected)) => Err(Fault::Forbidden.into()),
        Err(fault) => {
            let noted = app.write(Actor::system("GitLab"), |tx| match &fault {
                Fault::Rejected => connection::reject(tx, org_id, stamp),
                Fault::Held(wait) => connection::hold(tx, org_id, stamp, *wait),
                _ => Ok(()),
            });

            Err(noted.err().unwrap_or_else(|| fault.into()))
        }
        Ok(answer) => Ok(answer),
    }
}

/// Reads the connected project `id` and notes on it why that failed.
fn read_and_record(app: &App, id: Id, limits: Limits) -> ApiResult<GithubSyncReport> {
    let _claim = Claim::take(app, Claimed::Project(id)).ok_or_else(|| ApiError::conflict("This repository is being read right now; try again in a moment"))?;
    let repo = app.read(|connection| repo(connection, id))?.ok_or_else(|| ApiError::not_found("Repository"))?;
    let Connected { base_url, token, stamp } = app.read(|connection| connected(connection, &app.config.secret_key, repo.org_id))?;
    let go_on = || app.read(|connection| going_on(app, connection, &repo, &stamp));
    let gitlab = Gitlab::new(&base_url, token, &app.config.outbound, limits, &go_on)?;

    let outcome = read(app, &gitlab, &base_url, &repo).and_then(|reading| {
        let stored = app.write(Actor::system("GitLab"), |tx| match going_on(app, tx, &repo, &stamp)? {
            true => {
                if let Some(wait) = reading.held {
                    connection::hold(tx, repo.org_id, &stamp, wait)?;
                }

                store(tx, &repo, &reading).map(Some)
            }
            false => Ok(None),
        })?;

        stored.ok_or(Fault::Stopped)
    });
    // That GitLab asked to wait, or was switched off, is no fault of the project.
    let fault = !matches!(outcome, Ok(_) | Err(Fault::Held(_) | Fault::Stopped));
    let outcome = confirmed(app, repo.org_id, &stamp, &gitlab, outcome);

    if let Some(error) = outcome.as_ref().err().filter(|_| fault) {
        app.write(Actor::system("GitLab"), |tx| {
            if going_on(app, tx, &repo, &stamp)? {
                tx.execute("UPDATE gh_repo SET sync_error = ?1 WHERE id = ?2", (&error.message, repo.id))?;
            }

            Ok(())
        })?;
    }

    outcome
}

/// Reads a project for somebody who waits for it; in one organization one at a time.
pub fn by_hand(app: &App, org_id: Id, id: Id) -> ApiResult<GithubSyncReport> {
    let _claim = Claim::take(app, Claimed::ByHand(org_id))
        .ok_or_else(|| ApiError::conflict("GitLab is being read for somebody right now; try again in a moment"))?;

    read_and_record(app, id, Limits::SHORT)
}

/// Reads the projects just connected in an organization, without anybody waiting.
pub fn start_first(app: &App, org_id: Id) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("gitlab-first".to_string()).spawn(move || read_organization(&app, org_id, None, Limits::LONG));

    if let Err(error) = spawned {
        tracing::error!("could not start reading GitLab: {error}");
    }
}

/// Reads every connected project once: a few organizations side by side, the projects of one after another.
/// An organization whose GitLab is slow holds up the others for `limits.time` and its last read, no longer.
pub fn poll(app: &App, limits: Limits) {
    if !app.module_enabled(ID) {
        return;
    }

    let began = now_iso();
    let organizations: ApiResult<Vec<Id>> = app.read(|connection| {
        query_all(
            connection,
            &format!("SELECT DISTINCT l.org_id FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id WHERE {} ORDER BY l.org_id", may_be_read()),
            [],
            |row| row.get(0),
        )
    });
    let organizations = organizations.unwrap_or_else(|error| {
        tracing::warn!("could not list the projects on GitLab: {}", error.message);
        Vec::new()
    });
    let organizations = Mutex::new(organizations.into_iter());
    let next = || organizations.lock().unwrap_or_else(PoisonError::into_inner).next();

    std::thread::scope(|scope| {
        let work = || {
            while let Some(org_id) = next() {
                read_organization(app, org_id, Some(&began), limits);
            }
        };
        let readers: Vec<_> = (0..limits.at_once).map(|_| scope.spawn(work)).collect();

        // One that panicked has said so in the log; the others go on.
        for reader in readers {
            let _ = reader.join();
        }
    });
}

/// The project of an organization to read next: one never tried, or else the one tried longest ago, when
/// that was before `began`.
fn next_project(app: &App, org_id: Id, began: Option<&str>) -> ApiResult<Option<Repo>> {
    if !app.module_enabled(ID) {
        return Ok(None);
    }

    app.read(|connection| {
        query_one(
            connection,
            &format!(
                "{REPO_SELECT} WHERE l.org_id = ?1 AND (l.tried_at IS NULL OR l.tried_at < ?2) AND {}
                 ORDER BY l.tried_at, l.repo_id LIMIT 1",
                may_be_read()
            ),
            (org_id, began),
            map_repo,
        )
    })
}

/// Reads the projects of an organization one after another: those never tried, and with `began` all that were
/// not tried since then. It ends when none is left, or after `limits.time`; then the timer goes on with the
/// rest. Where somebody reads the organization already, nothing is done: they come to the new ones too.
fn read_organization(app: &App, org_id: Id, began: Option<&str>, limits: Limits) {
    let until = Instant::now() + limits.time;
    let read = || -> ApiResult<()> {
        // It looks again after its turn: one connected just before the turn was over was left to it.
        while take_turn(app, org_id, began, until, limits)? && next_project(app, org_id, began)?.is_some() {}

        Ok(())
    };

    if let Err(error) = read() {
        tracing::warn!("could not read the GitLab of organization {org_id}: {}", error.message);
    }
}

/// Whether it came to the end of the projects, and not of its time or of what the token may do.
fn take_turn(app: &App, org_id: Id, began: Option<&str>, until: Instant, limits: Limits) -> ApiResult<bool> {
    let Some(_claim) = Claim::take(app, Claimed::Organization(org_id)) else { return Ok(false) };

    while Instant::now() < until {
        let Some(repo) = next_project(app, org_id, began)? else { return Ok(true) };

        // Asked for each: the token may have been rejected, or GitLab asked to wait, at the one before.
        if app.read(|connection| connected(connection, &app.config.secret_key, org_id)).is_err() {
            break;
        }

        app.write(Actor::system("GitLab"), |tx| {
            tx.execute("UPDATE gl_project SET tried_at = ?1 WHERE repo_id = ?2", (&tx.now, repo.id))?;

            Ok(())
        })?;

        if let Err(error) = read_and_record(app, repo.id, limits) {
            tracing::warn!("sync of {}: {}", repo.full_name, error.message);
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;

    fn answer<T: DeserializeOwned>(json: serde_json::Value) -> T {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_nested_group_is_the_owner() {
        let about = answer(json!({ "id": 7, "path_with_namespace": "acme/tools/mobile/app", "default_branch": "trunk",
                                   "web_url": "https://git.example.com/acme/tools/mobile/app" }));
        let place = place(&about, "https://git.example.com").unwrap();

        assert_eq!((place.owner.as_str(), place.name.as_str(), place.default_branch.as_str()), ("acme/tools/mobile", "app", "trunk"));
        assert_eq!(place.url, "https://git.example.com/acme/tools/mobile/app");
    }

    #[test]
    fn an_address_that_is_no_web_address_is_not_taken() {
        let about = answer(json!({ "id": 7, "path_with_namespace": "acme/app", "web_url": "javascript:alert(1)" }));

        assert_eq!(place(&about, "https://git.example.com").unwrap().url, "https://git.example.com/acme/app");
    }

    #[test]
    fn a_text_that_is_not_there_is_empty_and_spoils_no_list() {
        assert_eq!(new_commit(&answer(json!({ "id": "aaa", "message": null }))).message, "");
        assert_eq!(new_pull(&answer(json!({ "iid": 1, "title": null }))).title, "");
    }

    #[test]
    fn a_pipeline_says_what_the_checks_are() {
        for (status, checks) in [
            ("success", "passing"),
            ("skipped", "passing"),
            ("failed", "failing"),
            ("canceled", "failing"),
            ("running", "running"),
            ("manual", "running"),
            ("created", "running"),
        ] {
            assert_eq!(checks_of(status), checks, "{status}");
        }
    }

    #[test]
    fn open_merge_requests_are_asked_about_when_something_changed() {
        let known = Known {
            open: vec![
                (1, Some("aaa".into()), true),
                (2, Some("bbb".into()), true),
                (3, Some("ccc".into()), true),
                (4, Some("ddd".into()), false),
                (5, Some("eee".into()), true),
            ],
            branches: HashMap::new(),
        };
        let pulls: Vec<MergeRequest> = answer(json!([{ "iid": 5, "title": "a", "state": "merged" }, { "iid": 6, "title": "b", "state": "opened" }]));
        let pipelines: Vec<Pipeline> =
            answer(json!([{ "sha": "bbb", "ref": "feature" }, { "sha": "fff", "ref": "refs/merge-requests/3/merge" }, { "sha": "eee" }]));

        assert_eq!(to_ask(&pulls, &pipelines, &known), [6, 2, 3, 4]);
    }

    #[test]
    fn a_list_that_ended_early_goes_on_at_its_oldest() {
        let listed = |complete: bool, times: &[&str]| Listed {
            items: times.iter().map(|at| answer(json!({ "iid": 1, "title": "a", "updated_at": at }))).collect(),
            pages: 1,
            complete,
        };
        let times = ["2026-12-03T10:00:00.000Z", "2026-12-01T11:00:00.123+01:00", "no time"];

        assert_eq!(rest(&listed(true, &times), None), None);
        assert_eq!(rest(&listed(false, &times), None).unwrap(), "2026-12-01T10:00:00.124Z");
        // Many changed at the same moment: it goes on before it all the same.
        assert_eq!(rest(&listed(false, &times[1..2]), Some("2026-12-01T10:00:00.124Z")).unwrap(), "2026-12-01T10:00:00.123Z");
        assert_eq!(rest(&listed(false, &["no time"]), None), None);
    }
}
