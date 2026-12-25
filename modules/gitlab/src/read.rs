//! Reading the connected projects: what is new since the last read goes into the code tables of the
//! `github` module, which links it to issues.
//!
//! What happened on GitLab since the read before then moves issues by their projects' rules and by the
//! commands in commit messages, as it does on GitHub (`Story`). A read only says how things are now, so each
//! event is given the earliest time it can have: a status somebody changed after that stays. The first read
//! of a project moves nothing, and neither does one after a long break (`Repo::moves_from`).
//!
//! Everything is asked before the transaction that stores it, and before every request and again in that
//! transaction it is checked that GitLab may still be read (`going_on`): that the module is on, and the
//! project and the connection are the ones the read began with.
//!
//! A read has limits of time and of bytes. What it cannot do without is asked first (`read`), and when that
//! goes over a limit, nothing is stored. The rest ends early without an error: what was read by then is
//! stored, and the next read goes on from there. A question GitLab fails to answer is left to it as well,
//! and the project shows why.

use std::collections::{HashMap, HashSet};
use std::mem::{discriminant, Discriminant};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::services::project_modules::on_in_project;
use hub_app::{Actor, ApiError, ApiResult, App, Tx};
use hub_core::dev::{CodeHost, PrState};
use hub_core::Id;
use hub_mod_github::actions::{run_late_actions, Moment};
use hub_mod_github::drift::recompute_drift;
use hub_mod_github::ingest::{
    normalize_time, project_keys, upsert_branch, upsert_commits, upsert_pr, Action, CommitAuthor, NewCommit, NewPull, UpsertedPr,
};
use hub_mod_github::model::{GithubSyncReport, GithubTrigger};
use rusqlite::Connection;
use serde_json::json;

use crate::answers::{Branch, Commit, MergeRequest, Pipeline, Project};
use crate::client::{unreadable, Answer, Fault, Gitlab, Limits, Listed};
use crate::connection::{self, connected, Connected};
use crate::{webhook, ID};

/// How far back the commits of the first read go.
const FIRST_DAYS: i64 = 30;
/// How far a read goes back behind the one before it: the clocks of two servers differ, and GitLab works
/// some things out late.
const OVERLAP_MINUTES: i64 = 30;
const COMMIT_PAGES: usize = 10;
/// How many merge requests, branches with new commits and vanished branches one read asks about one by one.
/// The rest is left to the next read, which finds them again.
const ONE_BY_ONE: usize = 100;
/// After a longer break than this, what happened meanwhile is stored and moves no issue.
const BREAK_HOURS: i64 = 24;
/// How long a project is left alone after its last read began, however often GitLab sends word of it.
const REST_SECONDS: i64 = 30;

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
    /// What happened on GitLab from then on moves issues; nothing does while it is not set.
    moves_from: Option<String>,
}

const REPO_SELECT: &str = "SELECT r.id, r.project_id, l.org_id, l.remote_id, r.owner || '/' || r.name, r.last_synced_at, l.older_than, l.moves_from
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
        moves_from: row.get(7)?,
    })
}

pub fn repo(connection: &Connection, id: Id) -> ApiResult<Option<Repo>> {
    query_one(connection, &format!("{REPO_SELECT} WHERE l.repo_id = ?1"), [id], map_repo)
}

/// A condition for the projects (`r.project_id`) GitLab is read for: both modules are on, this one to read
/// and `github` to show it, and the organization is neither to be deleted nor suspended.
pub fn may_be_read() -> String {
    format!(
        "{} AND {} AND l.org_id IN {WORKING_ORGS}",
        on_in_project(ID, "r.project_id"),
        on_in_project("github", "r.project_id")
    )
}

/// Whether what a read of `repo` began with still holds.
pub fn going_on(app: &App, connection: &Connection, repo: &Repo, stamp: &str) -> ApiResult<bool> {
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

/// When the commit was last written: a rebase makes it anew.
fn written(commit: &Commit) -> Option<String> {
    commit.committed_date.as_ref().or(commit.authored_date.as_ref()).map(|at| normalize_time(at))
}

/// An open merge request asked about on its own.
struct Verdict {
    pull: MergeRequest,
    review: &'static str,
    /// When the last of its approvals was given.
    approved_at: Option<String>,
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
    let approved_by = approvals.approved_by.unwrap_or_default();
    let commented = any("reviewed");

    Ok(Some(Verdict {
        review: match () {
            _ if any("requested_changes") => "changes_requested",
            _ if !approved_by.is_empty() => "approved",
            _ if commented => "commented",
            _ => "pending",
        },
        approved_at: approved_by.iter().filter_map(|approval| approval.approved_at.as_deref()).map(normalize_time).max(),
        commented,
        checks: pull.head_pipeline.as_ref().and_then(|pipeline| pipeline.status.as_deref()).map(checks_of),
        pull,
    }))
}

/// What is asked about one by one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Item {
    /// The reviews and checks of an open merge request.
    Pull(i64),
    /// A branch that has a new head, or is not in the list of them any more.
    Branch(String),
}

/// What a read did not get to, or GitLab failed to answer; see `gl_left`.
#[derive(Default)]
struct Left {
    since: Option<String>,
    failed_at: Option<String>,
    error: Option<String>,
}

/// What is known of a project from the reads before.
#[derive(Default)]
struct Known {
    /// Open merge requests: number, head, and whether the last read knew their reviews.
    open: Vec<(i64, Option<String>, bool)>,
    /// Every branch with its head, when it was last seen to change, and whether it is gone.
    branches: HashMap<String, (Option<String>, String, bool)>,
    left: HashMap<Item, Left>,
}

impl Known {
    /// When the last read began that knew how `item` was; none did in the first one.
    fn since<'a>(&'a self, repo: &'a Repo, item: &Item) -> Option<&'a str> {
        self.left.get(item).map_or(repo.last_synced_at.as_deref(), |left| left.since.as_deref())
    }
}

fn known(connection: &Connection, repo: Id) -> ApiResult<Known> {
    let left: HashMap<Item, Left> =
        query_all(connection, "SELECT kind, name, since, failed_at, error FROM gl_left WHERE repo_id = ?1", [repo], |row| {
            let item = match row.get_ref(0)?.as_str()? {
                "pr" => Item::Pull(row.get::<_, String>(1)?.parse().unwrap_or_default()),
                _ => Item::Branch(row.get(1)?),
            };

            Ok((item, Left { since: row.get(2)?, failed_at: row.get(3)?, error: row.get(4)? }))
        })?
        .into_iter()
        .collect();

    Ok(Known {
        open: query_all(connection, "SELECT number, head_sha, review IS NOT NULL FROM gh_pr WHERE repo_id = ?1 AND state = 'open'", [repo], |row| {
            let number = row.get(0)?;

            Ok((number, row.get(1)?, row.get(2)? && !left.contains_key(&Item::Pull(number))))
        })?,
        branches: query_all(connection, "SELECT name, sha, updated_at, deleted FROM gh_branch WHERE repo_id = ?1", [repo], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?
        .into_iter()
        .collect(),
        left,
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
    /// Newest first, as GitLab lists them, with when the last read began that knew the branch; none in the
    /// first read.
    commits: Vec<(Option<String>, Vec<Commit>)>,
}

/// One question that can wait for the next read.
enum Question {
    /// The reviews and checks of this open merge request.
    Verdict(i64),
    /// Whether this branch, which is not in the list, is gone.
    Vanished(String),
    /// The commits that came with a branch's new head: from this one on.
    Moved { name: String, sha: String, at: Option<String>, from: String },
}

impl Question {
    fn item(&self) -> Item {
        match self {
            Self::Verdict(number) => Item::Pull(*number),
            Self::Vanished(name) | Self::Moved { name, .. } => Item::Branch(name.clone()),
        }
    }
}

/// What the list of a project's branches says about them, and what GitLab is still to be asked. The first
/// read has the commits of all branches already.
fn heads(listed: Listed<Branch>, default_branch: &str, first: bool, known: &Known) -> (Heads, Vec<Question>) {
    let mut heads = Heads::default();
    let branches: Vec<(String, String, Option<String>)> =
        listed.items.into_iter().map(|branch| (branch.name, branch.commit.id, branch.commit.committed_date.as_deref().map(normalize_time))).collect();
    let names: HashSet<&str> = branches.iter().map(|(name, _, _)| name.as_str()).collect();
    let vanished = known.branches.iter().filter(|(name, (_, _, deleted))| !deleted && !names.contains(name.as_str())).map(|(name, _)| name.clone());
    let mut questions = Vec::new();

    // Only a list read to its end says that a branch is gone. One of several pages may have skipped a
    // branch while others were being deleted, so then GitLab is asked for each.
    if listed.complete && listed.pages <= 1 {
        heads.gone = vanished.collect();
    } else if listed.complete {
        questions.extend(vanished.map(Question::Vanished));
    }

    let trunk = branches.iter().find(|(name, _, _)| name == default_branch).map(|(_, sha, _)| sha.clone());

    for (name, sha, at) in branches {
        let stored = known.branches.get(&name).and_then(|(sha, _, _)| sha.as_ref());
        // A new branch brings what the default branch does not have.
        let from = stored.or(trunk.as_ref()).filter(|from| **from != sha && !first).cloned();

        match from {
            Some(from) => questions.push(Question::Moved { name, sha, at, from }),
            None => heads.seen.push((name, sha, at)),
        }
    }

    (heads, questions)
}

fn days_ago(days: i64) -> String {
    (Utc::now() - ChronoDuration::days(days)).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Where a read begins that follows the one of `last`: some time before it.
fn behind(last: &str) -> Option<String> {
    let last = DateTime::parse_from_rfc3339(last).ok()?;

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
    heads: Heads,
    /// What is left to the next read, and why GitLab did not answer where it was asked.
    left: Vec<(Item, Option<String>)>,
    known: Known,
    /// How many questions of each kind were asked.
    asked: HashMap<Discriminant<Question>, usize>,
    held: Option<Duration>,
    /// Why GitLab failed to answer something.
    failure: Option<String>,
}

impl Reading {
    /// Asks GitLab a question, or leaves what it is about to the next read: a merge request keeps the reviews
    /// and checks known of it, a branch its old head, and is found to have moved again next time.
    fn ask(&mut self, gitlab: &Gitlab, repo: &Repo, question: Question) -> Result<(), Fault> {
        let project = repo.remote_id;
        let item = question.item();
        let since = self.known.since(repo, &item).map(String::from);
        let asked = self.asked.entry(discriminant(&question)).or_default();
        *asked += 1;

        if *asked > ONE_BY_ONE {
            self.left.push((item, None));

            return Ok(());
        }

        let left = match question {
            Question::Verdict(number) => gitlab.if_room(|| verdict(gitlab, project, number))?.map(|verdict| self.verdicts.extend(verdict)),
            Question::Vanished(name) => {
                let gone = gitlab.if_room(|| match gitlab.branch(project, &name) {
                    Err(Fault::Missing) => Ok(true),
                    answer => answer.map(|_| false),
                })?;

                gone.map(|gone| self.heads.gone.extend(gone.then_some(name)))
            }
            Question::Moved { name, sha, at, from } => {
                let new = gitlab.if_room(|| match gitlab.commits(project, Some(&format!("{from}..{sha}")), None, COMMIT_PAGES) {
                    // The old head is gone from the repository after a forced push.
                    Err(Fault::Missing) => if_shown(gitlab.commits(project, Some(&sha), since.as_deref().and_then(behind).as_deref(), COMMIT_PAGES)),
                    answer => answer,
                })?;

                new.map(|new| {
                    self.heads.commits.push((since, new));
                    self.heads.seen.push((name, sha, at));
                })
            }
        };

        match left {
            Answer::Here(()) => {}
            Answer::Later => self.left.push((item, None)),
            Answer::Failed(error) => self.left.push((item, Some(error))),
        }

        Ok(())
    }
}

fn read(app: &App, gitlab: &Gitlab, base_url: &str, repo: &Repo) -> Result<Reading, Fault> {
    let began = now_iso();
    let project = repo.remote_id;
    let since = repo.last_synced_at.as_deref().and_then(behind);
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

    // From here on, what there is no room for, or no answer to, is left to the next read.
    let older_than = if changed.complete { repo.older_than.clone() } else { rest(&changed, None) };
    let (mut heads, mut questions) = match branches {
        Some(listed) => heads(listed, &place.default_branch, since.is_none(), &known),
        None => Default::default(),
    };
    heads.commits.push((None, recent));
    questions.extend(to_ask(&changed.items, &pipelines, &known).into_iter().map(Question::Verdict));

    let failed_at = |question: &Question| known.left.get(&question.item()).and_then(|left| left.failed_at.clone());
    let (mut failed, fresh): (Vec<Question>, Vec<Question>) = questions.into_iter().partition(|question| failed_at(question).is_some());
    failed.sort_by_cached_key(failed_at);

    let mut reading = Reading {
        began,
        place,
        pulls: changed.items,
        older_than,
        verdicts: Vec::new(),
        heads,
        left: Vec::new(),
        known,
        asked: HashMap::new(),
        held: None,
        failure: None,
    };

    for question in fresh {
        reading.ask(gitlab, repo, question)?;
    }

    // The older ones that the reads before did not get to. Their reviews are the next read's.
    if let Some(before) = reading.older_than.clone().filter(|_| changed.complete && about.has_merge_requests()) {
        if let Answer::Here(older) = gitlab.if_room(|| gitlab.merge_requests(project, None, Some(&before)))? {
            reading.older_than = rest(&older, Some(&before));
            reading.pulls.extend(older.items);
        }
    }

    // Last what GitLab failed to answer before, so that it takes nobody's place.
    for question in failed {
        reading.ask(gitlab, repo, question)?;
    }

    Ok(Reading { held: gitlab.held(), failure: gitlab.failure(), ..reading })
}

/// What happened on GitLab since the last read, for the rules and commands to act on.
struct Story<'a> {
    /// From when on something counts; nothing does without it.
    from: Option<&'a str>,
    /// When the last read began, and when this one did.
    last: Option<&'a str>,
    began: &'a str,
    events: Vec<(Moment, Action)>,
}

impl<'a> Story<'a> {
    fn new(repo: &'a Repo, began: &'a str) -> Self {
        let recent = (Utc::now() - ChronoDuration::hours(BREAK_HOURS)).to_rfc3339_opts(SecondsFormat::Millis, true);
        let last = repo.last_synced_at.as_deref();

        Self { from: repo.moves_from.as_deref().filter(|_| last.is_some_and(|last| *last >= *recent)), last, began, events: Vec::new() }
    }

    fn counts(&self, at: &str) -> bool {
        self.from.is_some_and(|from| at >= from)
    }

    fn tell(&mut self, at: &str, action: Action) {
        // What an earlier read left may be older than what moved the issue since.
        let own_until = self.last.filter(|last| at < *last).map(|_| self.began.to_string());

        self.events.push((Moment { at: at.min(self.began).to_string(), own_until }, action));
    }

    fn rule(&mut self, at: &str, trigger: GithubTrigger, issues: &[Id]) {
        for issue_id in issues {
            self.tell(at, Action::Rule { issue_id: *issue_id, trigger, closes: false });
        }
    }

    /// Whether a merge request was opened, made ready or reopened, and whether it was merged. `rules_ran` says
    /// what of it the reads before knew.
    fn pull(&mut self, tx: &Tx, full_name: &str, pull: &NewPull, stored: &UpsertedPr) -> ApiResult<()> {
        let before = stored.rules_ran.as_deref();
        let now = match pull.state {
            PrState::Merged => Some("merged"),
            PrState::Open if !pull.draft => Some("opened"),
            _ => None,
        };
        // GitLab does not say when a draft was made ready, nor when one was reopened.
        let opened = match stored.is_new {
            true => pull.created_at.as_deref(),
            false => [pull.updated_at.as_deref(), self.last].into_iter().flatten().min(),
        };
        let merged = pull.merged_at.as_deref().or(pull.updated_at.as_deref());
        let events = [
            (GithubTrigger::PrOpened, "opened", opened.filter(|_| now.is_some() && before.is_none())),
            (GithubTrigger::PrMerged, "merged", merged.filter(|_| now == Some("merged") && before != Some("merged"))),
        ];

        for (trigger, action, at) in events {
            let Some(at) = at.filter(|at| self.counts(at)) else { continue };

            for issue_id in &stored.issues {
                if trigger != GithubTrigger::PrMerged || !stored.partly.contains(issue_id) {
                    self.tell(at, Action::Rule { issue_id: *issue_id, trigger, closes: stored.closes.contains(issue_id) });
                }

                announce(tx, *issue_id, action, full_name, stored.id)?;
            }
        }

        tx.execute("UPDATE gh_pr SET rules_ran = ?1 WHERE id = ?2", (now, stored.id))?;

        Ok(())
    }

    /// Stores what the reviews of a merge request say, and tells of a new verdict. `since` is when the last read
    /// began that knew them.
    fn review(&mut self, tx: &Tx, verdict: &Verdict, stored: &UpsertedPr, since: Option<&str>) -> ApiResult<()> {
        let (review, approved): (Option<String>, Option<String>) =
            tx.query_row("SELECT review, review_at FROM gh_pr WHERE id = ?1", [stored.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let trigger = match verdict.review {
            "approved" => Some(GithubTrigger::PrApproved),
            "changes_requested" => Some(GithubTrigger::ChangesRequested),
            _ => None,
        };
        let created = verdict.pull.created_at.as_deref().map(normalize_time);
        let approved_at = verdict.approved_at.as_deref().filter(|_| verdict.review == "approved");
        let since = since.filter(|since| self.counts(since));
        let at = match approved_at {
            // One given beside a request for changes counts from when that was withdrawn, after the last read.
            Some(at) => Some(at)
                .filter(|at| approved.is_none_or(|before| **at > *before))
                .map(|at| since.filter(|_| review.as_deref() == Some("changes_requested")).map_or(at, |since| at.max(since))),
            // GitLab does not say when: only that the reviews were others at the last read, or that there was no
            // merge request before.
            None => match (since, review) {
                (Some(since), Some(before)) => (before != verdict.review).then_some(since),
                _ => created.as_deref(),
            },
        };

        if let (Some(trigger), Some(at)) = (trigger, at.filter(|at| self.counts(at))) {
            self.rule(at, trigger, &stored.issues);
        }

        tx.execute(
            "UPDATE gh_pr SET review = ?1, review_at = coalesce(?2, review_at), commented = ?3, checks = ?4 WHERE id = ?5",
            (verdict.review, approved_at, verdict.commented, verdict.checks, stored.id),
        )?;

        Ok(())
    }

    /// The events in their order, and at the same moment in the order of the work.
    fn in_order(mut self) -> Vec<(Moment, Action)> {
        self.events.sort_by_cached_key(|(moment, action)| {
            let step = match action {
                Action::Rule { trigger: GithubTrigger::BranchCreated, .. } => 0,
                Action::Smart { .. } => 1,
                Action::Rule { trigger: GithubTrigger::PrOpened, .. } => 2,
                Action::Rule { trigger: GithubTrigger::PrApproved | GithubTrigger::ChangesRequested, .. } => 3,
                Action::Rule { trigger: GithubTrigger::PrMerged, .. } => 4,
            };

            (moment.at.clone(), step)
        });

        self.events
    }
}

/// Puts a merge request on the dashboard's list of what happened, as a delivery of GitHub does.
fn announce(tx: &Tx, issue_id: Id, action: &str, full_name: &str, id: Id) -> ApiResult<()> {
    let project_id: Id = tx.query_row("SELECT project_id FROM issue WHERE id = ?1", [issue_id], |row| row.get(0))?;
    let about = tx.query_row("SELECT number, title, url FROM gh_pr WHERE id = ?1", [id], |row| {
        Ok(json!({
            "action": action,
            "repo": full_name,
            "number": row.get::<_, i64>(0)?,
            "title": row.get::<_, String>(1)?,
            "url": row.get::<_, String>(2)?,
            "host": CodeHost::Gitlab,
        }))
    })?;

    tx.emit("github.pr", Some(project_id), Some(issue_id), about)
}

/// Notes what a read left to the next one, and answers what the project is to show about it: why GitLab
/// failed to answer something, now or when it was last asked.
fn leave(tx: &Tx, repo: &Repo, reading: &Reading) -> ApiResult<Option<String>> {
    let mut failure = reading.failure.clone();
    tx.execute("DELETE FROM gl_left WHERE repo_id = ?1", [repo.id])?;

    for (item, error) in &reading.left {
        let (kind, name) = match item {
            Item::Pull(number) => ("pr", number.to_string()),
            Item::Branch(name) => ("branch", name.clone()),
        };
        let before = reading.known.left.get(item);
        let (failed_at, error) = match error {
            Some(error) => (Some(&reading.began), Some(error)),
            None => (before.and_then(|left| left.failed_at.as_ref()), before.and_then(|left| left.error.as_ref())),
        };

        failure = failure.or_else(|| error.cloned());
        tx.execute(
            "INSERT OR REPLACE INTO gl_left (repo_id, kind, name, since, failed_at, error) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (repo.id, kind, name, reading.known.since(repo, item), failed_at, error),
        )?;
    }

    Ok(failure.map(|error| format!("Not everything could be read; team-hub asks for the rest again: {error}")))
}

/// Stores what was read, and answers with it what the rules and commands are to do.
fn store(tx: &Tx, repo: &Repo, reading: &Reading) -> ApiResult<(GithubSyncReport, Vec<(Moment, Action)>)> {
    let Reading { place, known, .. } = reading;
    let full_name = format!("{}/{}", place.owner, place.name);
    let projects = project_keys(tx, repo.org_id)?;
    let error = leave(tx, repo, reading)?;
    let mut story = Story::new(repo, &reading.began);
    let mut pulls: HashSet<i64> = HashSet::new();
    let mut touched: Vec<Id> = Vec::new();

    // First, as the addresses of what follows are made from the project's. A project that was renamed or
    // moved to another group is the same one.
    tx.execute(
        "UPDATE gh_repo SET owner = ?1, name = ?2, web_url = ?3, default_branch = ?4, last_synced_at = ?5, sync_error = ?6, pulls_backfilled = 1
         WHERE id = ?7",
        (&place.owner, &place.name, &place.url, &place.default_branch, &reading.began, error, repo.id),
    )?;
    tx.execute(
        "UPDATE gl_project SET older_than = ?1, moves_from = ?2 WHERE repo_id = ?3",
        (&reading.older_than, story.from.unwrap_or(&reading.began), repo.id),
    )?;

    for (pull, verdict) in reading.pulls.iter().map(|pull| (pull, None)).chain(reading.verdicts.iter().map(|verdict| (&verdict.pull, Some(verdict)))) {
        let pull = new_pull(pull);
        let stored = upsert_pr(tx, repo.id, &full_name, &pull, &projects)?;
        story.pull(tx, &full_name, &pull, &stored)?;

        if let Some(verdict) = verdict {
            story.review(tx, verdict, &stored, known.since(repo, &Item::Pull(pull.number)))?;
        }

        pulls.insert(pull.number);
        touched.extend(stored.issues);
    }

    for (name, sha, committed_at) in &reading.heads.seen {
        let at = match known.branches.get(name) {
            Some((stored, at, false)) if stored.as_ref() == Some(sha) => at,
            None => committed_at.as_ref().unwrap_or(&tx.now),
            _ => &tx.now,
        };

        let (issues, is_new) = upsert_branch(tx, repo.id, &full_name, name, Some(sha), at, &projects)?;
        let since = known.since(repo, &Item::Branch(name.clone())).filter(|since| story.counts(since));

        // Where no branch was known, GitLab may only have begun to show them.
        if let Some(since) = since.filter(|_| is_new && !known.branches.is_empty()) {
            story.rule(committed_at.as_deref().map_or(since, |at| at.max(since)), GithubTrigger::BranchCreated, &issues);
        }

        touched.extend(issues);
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

    // Oldest first. One that may hold commands is stored alone, to know when each was given.
    let (mut silent, mut speaking) = (Vec::new(), Vec::new());

    for (since, commits) in &reading.heads.commits {
        for commit in commits.iter().rev() {
            match written(commit).filter(|at| story.counts(at) && commit.message.as_ref().is_some_and(|message| message.contains('#'))) {
                Some(at) => speaking.push((since.clone().map_or(at.clone(), |since| since.max(at)), new_commit(commit))),
                None => silent.push(new_commit(commit)),
            }
        }
    }

    let (issues, _, mut stored) = upsert_commits(tx, repo.id, &full_name, &silent, &projects)?;
    touched.extend(issues);

    for (at, commit) in speaking {
        let (issues, commands, new) = upsert_commits(tx, repo.id, &full_name, std::slice::from_ref(&commit), &projects)?;

        commands.into_iter().for_each(|command| story.tell(&at, command));
        touched.extend(issues);
        stored += new;
    }

    touched.sort_unstable();
    touched.dedup();
    recompute_drift(tx, &touched)?;
    tx.emit("github.synced", Some(repo.project_id), None, json!({ "repo": full_name }))?;

    let report = GithubSyncReport {
        pulls: pulls.len() as i64,
        branches: reading.heads.seen.len() as i64,
        commits: stored,
        linked_issues: touched.len() as i64,
    };

    Ok((report, story.in_order()))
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
        Err(Fault::Rejected) if !gitlab.rejects_token() => Err(Fault::Forbidden.into()),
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

/// Reads the connected project `id`, which the caller has claimed, does to the issues what follows from it, and
/// notes on the project why that failed.
fn read_and_record(app: &App, id: Id, limits: Limits) -> ApiResult<GithubSyncReport> {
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

        let (report, events) = stored.ok_or(Fault::Stopped)?;

        for note in run_late_actions(app, CodeHost::Gitlab, events) {
            tracing::info!("{}: {note}", repo.full_name);
        }

        Ok(report)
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
    let _project = Claim::take(app, Claimed::Project(id)).ok_or_else(|| ApiError::conflict("This repository is being read right now; try again in a moment"))?;
    let report = read_and_record(app, id, Limits::SHORT)?;

    // They may just have put right on GitLab what kept the webhook from working: it is not left for a day.
    app.write(Actor::system("GitLab"), |tx| Ok(tx.execute("UPDATE gl_project SET hook_checked_at = NULL WHERE repo_id = ?1 AND hook_error IS NOT NULL", [id])?))?;
    webhook::keep(app, id, Limits::SHORT);

    Ok(report)
}

/// Reads the projects just connected in an organization, without anybody waiting.
pub fn start_first(app: &App, org_id: Id) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("gitlab-first".to_string()).spawn(move || read_organization(&app, org_id, Turn::New, Limits::LONG));

    if let Err(error) = spawned {
        tracing::error!("could not start reading GitLab: {error}");
    }
}

/// Which projects are read, one after another; those never tried always are.
#[derive(Clone, Copy)]
enum Turn<'a> {
    New,
    /// All that were not tried since then.
    All(&'a str),
    /// Those GitLab sent word of, unless they were tried since then.
    Wanted(&'a str),
}

impl Turn<'_> {
    /// A condition for the projects (`l`) of this turn, with its time as `?1`.
    fn condition(self) -> &'static str {
        match self {
            Self::New => "l.tried_at IS NULL AND ?1 IS NULL",
            Self::All(_) => "(l.tried_at IS NULL OR l.tried_at < ?1)",
            Self::Wanted(_) => "(l.tried_at IS NULL OR (l.wanted = 1 AND l.tried_at < ?1))",
        }
    }

    fn before(self) -> Option<String> {
        match self {
            Self::New => None,
            Self::All(before) | Self::Wanted(before) => Some(before.to_string()),
        }
    }
}

/// Reads every connected project once.
pub fn poll(app: &App, limits: Limits) {
    read_all(app, Turn::All(&now_iso()), limits);
}

/// Reads the projects GitLab sent word of. Whatever comes while one is read, or within `REST_SECONDS` of the
/// beginning of its last read, makes one more read of it together.
pub fn read_wanted(app: &App, limits: Limits) {
    let rested = Utc::now() - ChronoDuration::seconds(REST_SECONDS);

    read_all(app, Turn::Wanted(&rested.to_rfc3339_opts(SecondsFormat::Millis, true)), limits);
}

/// Reads the projects of a turn: a few organizations side by side, the projects of one after another. An
/// organization whose GitLab is slow holds up the others for `limits.time` and its last read, no longer.
fn read_all(app: &App, turn: Turn, limits: Limits) {
    if !app.module_enabled(ID) {
        return;
    }

    let organizations: ApiResult<Vec<Id>> = app.read(|connection| {
        query_all(
            connection,
            &format!(
                "SELECT DISTINCT l.org_id FROM gl_project l JOIN gh_repo r ON r.id = l.repo_id WHERE {} AND {} ORDER BY l.org_id",
                turn.condition(),
                may_be_read()
            ),
            [turn.before()],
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
                read_organization(app, org_id, turn, limits);
            }
        };
        let readers: Vec<_> = (0..limits.at_once).map(|_| scope.spawn(work)).collect();

        // One that panicked has said so in the log; the others go on.
        for reader in readers {
            let _ = reader.join();
        }
    });
}

/// The project of an organization to read next: one never tried, or else the one of this turn tried longest ago.
fn next_project(app: &App, org_id: Id, turn: Turn) -> ApiResult<Option<Repo>> {
    if !app.module_enabled(ID) {
        return Ok(None);
    }

    app.read(|connection| {
        query_one(
            connection,
            &format!(
                "{REPO_SELECT} WHERE l.org_id = ?2 AND {} AND {} ORDER BY l.tried_at, l.repo_id LIMIT 1",
                turn.condition(),
                may_be_read()
            ),
            (turn.before(), org_id),
            map_repo,
        )
    })
}

/// Reads the projects of an organization one after another. It ends when none is left, or after `limits.time`;
/// then the timer goes on with the rest. Where somebody reads the organization already, nothing is done: they
/// come to the new ones too.
fn read_organization(app: &App, org_id: Id, turn: Turn, limits: Limits) {
    let until = Instant::now() + limits.time;
    let read = || -> ApiResult<()> {
        // It looks again after its turn: one connected just before the turn was over was left to it.
        while take_turn(app, org_id, turn, until, limits)? && next_project(app, org_id, turn)?.is_some() {}

        Ok(())
    };

    if let Err(error) = read() {
        tracing::warn!("could not read the GitLab of organization {org_id}: {}", error.message);
    }
}

/// Whether it came to the end of the projects, and not of its time or of what the token may do.
fn take_turn(app: &App, org_id: Id, turn: Turn, until: Instant, limits: Limits) -> ApiResult<bool> {
    let Some(_claim) = Claim::take(app, Claimed::Organization(org_id)) else { return Ok(false) };

    while Instant::now() < until {
        let Some(repo) = next_project(app, org_id, turn)? else { return Ok(true) };

        // Asked for each: the token may have been rejected, or GitLab asked to wait, at the one before.
        if app.read(|connection| connected(connection, &app.config.secret_key, org_id)).is_err() {
            break;
        }

        let claim = Claim::take(app, Claimed::Project(repo.id));

        app.write(Actor::system("GitLab"), |tx| {
            // Word that comes from now on is of something this read may miss, and so is word that came while
            // somebody reads the project by hand: that one is kept for the next turn.
            tx.execute("UPDATE gl_project SET tried_at = ?1, wanted = wanted AND ?2 WHERE repo_id = ?3", (&tx.now, claim.is_none(), repo.id))?;

            Ok(())
        })?;

        let Some(_claim) = claim else { continue };

        match read_and_record(app, repo.id, limits) {
            Ok(_) => webhook::keep(app, repo.id, limits),
            // Left to the timer, also when GitLab sent word: one that is down would otherwise be asked twice a
            // minute for each project, without an end.
            Err(error) => tracing::warn!("sync of {}: {}", repo.full_name, error.message),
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
            ..Known::default()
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
