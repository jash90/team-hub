//! What the module shows, and the queries that read it.

use std::collections::HashMap;

use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion::WORKING_ORGS;
use hub_app::ApiResult;
use hub_core::dev::{CheckState, CodeHost, DevSummary, DriftKind, PrBadge, PrState, ReviewState};
use hub_core::{Id, IssueRow};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::drift::IN_REVIEW;

/// What moves an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GithubTrigger {
    BranchCreated,
    PrOpened,
    ChangesRequested,
    PrApproved,
    PrMerged,
}

impl GithubTrigger {
    pub const ALL: [GithubTrigger; 5] = [Self::BranchCreated, Self::PrOpened, Self::ChangesRequested, Self::PrApproved, Self::PrMerged];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BranchCreated => "branch_created",
            Self::PrOpened => "pr_opened",
            Self::ChangesRequested => "changes_requested",
            Self::PrApproved => "pr_approved",
            Self::PrMerged => "pr_merged",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|trigger| trigger.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubRule {
    pub trigger: GithubTrigger,
    pub status_id: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubRepo {
    pub id: Id,
    pub project_id: Id,
    pub host: CodeHost,
    pub full_name: String,
    /// Its page on the host.
    pub url: String,
    pub default_branch: String,
    pub last_synced_at: Option<String>,
    pub last_event_at: Option<String>,
    pub sync_error: Option<String>,
    pub open_prs: i64,
    pub branches: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPr {
    pub id: Id,
    pub host: CodeHost,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub author: Option<String>,
    pub head_ref: String,
    pub base_ref: String,
    pub url: String,
    pub review: Option<ReviewState>,
    pub checks: Option<CheckState>,
    pub additions: Option<i64>,
    pub deletions: Option<i64>,
    pub created_at: Option<String>,
    pub updated_at: String,
    pub merged_at: Option<String>,
    /// Issues this pull request is linked to.
    pub issue_keys: Vec<String>,
    /// The project whose repository the pull request is in; its page is under that project.
    pub project_key: String,
}

/// One pull request on its own page: what is stored about it, and its commits and check runs
/// as GitHub has them when the page opens.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrDetail {
    pub pr: GithubPr,
    pub body: String,
    pub commits: Vec<GithubPrCommit>,
    pub check_runs: Vec<GithubCheckRun>,
    /// Why the commits could not be read from GitHub; the rest is shown anyway.
    pub commits_error: Option<String>,
    /// Why the check runs could not be read, such as a head commit force-pushed away.
    pub checks_error: Option<String>,
    /// What the person can do to the pull request from here; absent when GitHub could not be asked.
    pub actions: Option<GithubPrActions>,
    /// The head commit this page shows; a merge from it goes through only while that is still the head.
    pub head_sha: Option<String>,
}

/// The actions team-hub offers on a pull request, as GitHub allows them right now.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrActions {
    /// The person can edit the project's issues, which is what acting on its code needs.
    pub allowed: bool,
    /// The ways the repository lets pull requests be merged, squash first when it is allowed.
    pub methods: Vec<MergeMethod>,
    /// Why an open pull request cannot be merged now: a draft, a conflict, branch rules.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeInput {
    pub method: MergeMethod,
    /// The head commit the person saw (`GithubPrDetail::head_sha`); GitHub refuses the merge if
    /// commits came after it.
    pub head_sha: Option<String>,
    /// Delete the head branch afterwards, when it is in the same repository.
    #[serde(default)]
    pub delete_branch: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullStateInput {
    /// True to reopen a closed pull request, false to close an open one.
    pub open: bool,
}

/// What a merge from team-hub did.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubMerged {
    pub sha: String,
    pub branch_deleted: bool,
    /// Why the branch was kept when deleting it was asked for and did not work.
    pub branch_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrCommit {
    pub sha: String,
    pub message: String,
    pub author_name: Option<String>,
    pub author_login: Option<String>,
    pub committed_at: Option<String>,
    pub url: String,
}

/// One check of a pull request's head commit, such as a CI job.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubCheckRun {
    pub name: String,
    pub state: CheckState,
    /// GitHub's own word once it has finished: success, failure, skipped, neutral…
    pub conclusion: Option<String>,
    pub url: Option<String>,
}

/// The files a pull request changes, read from GitHub, with the diff of each where it can be shown.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrFiles {
    pub files: Vec<GithubPrFile>,
    /// More files changed than are listed here: GitHub lists at most 3000, team-hub reads 1000.
    pub truncated: bool,
}

/// What has been said on a pull request, read from GitHub: the comments of its conversation and
/// its reviews with their summaries, oldest first. Comments on lines of the diff are not here.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrConversation {
    pub entries: Vec<GithubPrConversationEntry>,
    /// More was said than is listed here: team-hub reads 300 comments and 300 reviews.
    pub truncated: bool,
    /// Why GitHub could not be asked, or could not be asked for all of it; what was read is listed anyway.
    pub error: Option<String>,
    /// The caller may comment and review here: they may edit the project's issues.
    pub can_reply: bool,
    /// The GitHub login the caller linked in Settings → Profile; absent when they linked none, and
    /// then they cannot comment or review from here: what is sent from here is theirs on GitHub,
    /// never the app's.
    pub login: Option<String>,
}

/// What a review sent from team-hub says about the change, as GitHub names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    /// A summary that neither approves nor asks for changes.
    Comment,
}

impl ReviewEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "APPROVE",
            Self::RequestChanges => "REQUEST_CHANGES",
            Self::Comment => "COMMENT",
        }
    }

    /// It approves or asks for changes: GitHub counts it, and the project's rules follow it.
    pub fn is_verdict(self) -> bool {
        self != Self::Comment
    }
}

/// A comment on a pull request's conversation, sent from team-hub as the person's own.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentInput {
    pub body: String,
}

/// A review of a pull request, sent from team-hub as the person's own.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewInput {
    pub event: ReviewEvent,
    /// The summary; it may be left empty only for an approval.
    #[serde(default)]
    pub body: String,
    /// The head commit the person saw (`GithubPrDetail::head_sha`): the review is of that commit,
    /// and it is refused when commits came after it.
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrConversationEntry {
    pub kind: ConversationKind,
    /// The GitHub login of who wrote it; absent when their account is gone.
    pub author: Option<String>,
    pub avatar_url: Option<String>,
    /// Markdown as written on GitHub; empty for a review that only gives its verdict.
    pub body: String,
    pub at: String,
    pub url: Option<String>,
}

/// A comment, or a review and what it says about the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConversationKind {
    Comment,
    Approved,
    ChangesRequested,
    /// A review with a summary that neither approves nor asks for changes.
    Commented,
    /// A review whose verdict was dismissed; it no longer counts.
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubPrFile {
    pub path: String,
    /// Where the file was before a rename or copy.
    pub previous_path: Option<String>,
    pub change: FileChange,
    pub additions: i64,
    pub deletions: i64,
    /// The unified diff of the file, hunks only (no `diff --git` header); absent when `omitted` says why.
    pub patch: Option<String>,
    pub omitted: Option<DiffOmission>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileChange {
    Added,
    Removed,
    Modified,
    Renamed,
    Copied,
    Changed,
    Unchanged,
}

/// Why a file's diff is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DiffOmission {
    /// GitHub gives no text diff and counts no changed lines: a binary file, an empty file, or a
    /// change of mode only. GitHub does not say which.
    NoTextChanges,
    /// Moved or copied with the content untouched.
    NoContentChange,
    /// Too big for GitHub to send, or for the page to show without slowing down.
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubBranch {
    pub id: Id,
    pub host: CodeHost,
    pub repo: String,
    pub name: String,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubCommit {
    pub id: Id,
    pub host: CodeHost,
    pub repo: String,
    pub sha: String,
    pub message: String,
    pub author_name: Option<String>,
    pub author_login: Option<String>,
    pub url: String,
    pub committed_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubRepoRef {
    pub id: Id,
    pub full_name: String,
}

/// The "Development" panel of an issue.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubIssuePanel {
    pub branches: Vec<GithubBranch>,
    pub commits: Vec<GithubCommit>,
    pub prs: Vec<GithubPr>,
    pub drift: Vec<DriftKind>,
    /// What is left, from the pull requests that deliver only part of the issue ("#12: the export", "!12: …" on GitLab).
    pub remaining: Vec<String>,
    /// The status that would end the disagreement, when one would.
    pub fix: Option<GithubStatusFix>,
    pub suggested_branch: String,
    /// Repositories on GitHub a branch for this issue can be created in.
    pub repos: Vec<GithubRepoRef>,
    /// Where the project's repositories are, each host once.
    pub hosts: Vec<CodeHost>,
    pub can_create_branch: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubDriftItem {
    pub issue: IssueRow,
    pub kinds: Vec<DriftKind>,
    /// What is left, from the pull requests that deliver only part of the issue ("#12: the export", "!12: …" on GitLab).
    pub remaining: Vec<String>,
    /// The status that would end the disagreement, when one would.
    pub fix: Option<GithubStatusFix>,
}

/// A status an issue can be moved to in one click so that its status agrees with its code.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubStatusFix {
    pub status_id: Id,
    pub name: String,
}

/// A project's "Code" page.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubProjectCode {
    pub repos: Vec<GithubRepo>,
    pub rules: Vec<GithubRule>,
    pub pulls: Vec<GithubPr>,
    pub drift: Vec<GithubDriftItem>,
    pub can_admin: bool,
    /// Whether team-hub can read some of these repositories from GitHub on demand.
    pub can_sync: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubSettings {
    pub api_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubDelivery {
    pub id: Id,
    pub event: String,
    pub repo: Option<String>,
    pub received_at: String,
    pub outcome: String,
    pub detail: String,
}

/// An installation of the instance's GitHub App on a GitHub account.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubInstallation {
    pub id: i64,
    pub account_login: String,
    /// `User` or `Organization`.
    pub account_type: String,
    /// `all` or `selected`.
    pub repository_selection: String,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<String>,
    /// `connected`, `unclaimed`, `suspended` or `removed`.
    pub state: String,
    pub repos: i64,
}

/// A person's own GitHub account, as their profile shows it. `app_ready` is false while the
/// instance has no GitHub App to link it through.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubLink {
    pub linked: bool,
    pub login: Option<String>,
    pub app_ready: bool,
}

/// The GitHub App as the operator sees it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubAppState {
    pub registered: bool,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub html_url: Option<String>,
    pub owner: Option<String>,
    pub private_key_hint: Option<String>,
    pub web_url: String,
    /// Where an administrator installs the app; none until it is registered.
    pub install_url: Option<String>,
    /// Whether this instance's address can be given to GitHub (HTTPS, not this machine).
    pub base_url_usable: bool,
    pub base_url: String,
    pub installations: Vec<GithubInstallation>,
    /// Installations an administrator of this organization started on GitHub and did not finish
    /// connecting here: until they do, nothing GitHub sends from them is shown.
    pub unfinished: Vec<GithubUnfinishedInstallation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubUnfinishedInstallation {
    pub installation_id: i64,
    pub started_by: Option<String>,
    pub started_at: String,
    /// Where the connection is taken up again: GitHub's sign-in for that installation. `None` in a
    /// confined session (`AuthUser::confined`), which finishes it with `POST /app/installations/{id}/finish`.
    pub finish_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GithubSyncReport {
    pub pulls: i64,
    pub branches: i64,
    pub commits: i64,
    pub linked_issues: i64,
}

pub fn id_list(ids: &[Id]) -> String {
    if ids.is_empty() {
        "NULL".to_string()
    } else {
        ids.iter().map(Id::to_string).collect::<Vec<_>>().join(", ")
    }
}

/// `gh_repo.host`, as column `index` of a row.
fn host_at(row: &rusqlite::Row, index: usize) -> rusqlite::Result<CodeHost> {
    Ok(CodeHost::parse(&row.get::<_, String>(index)?).unwrap_or_default())
}

const REPO_SELECT: &str = "SELECT r.id, r.project_id, r.owner || '/' || r.name, r.default_branch, r.last_synced_at, r.last_event_at, r.sync_error,
        (SELECT count(*) FROM gh_pr p WHERE p.repo_id = r.id AND p.state = 'open'),
        (SELECT count(*) FROM gh_branch b WHERE b.repo_id = r.id AND b.deleted = 0), r.host,
        coalesce(r.web_url, 'https://github.com/' || r.owner || '/' || r.name)
    FROM gh_repo r";

fn map_repo(row: &rusqlite::Row) -> rusqlite::Result<GithubRepo> {
    Ok(GithubRepo {
        id: row.get(0)?,
        project_id: row.get(1)?,
        host: host_at(row, 9)?,
        full_name: row.get(2)?,
        url: row.get(10)?,
        default_branch: row.get(3)?,
        last_synced_at: row.get(4)?,
        last_event_at: row.get(5)?,
        sync_error: row.get(6)?,
        open_prs: row.get(7)?,
        branches: row.get(8)?,
    })
}

/// The repositories of a project on every host, GitHub's first.
pub fn project_repos(connection: &Connection, project_id: Id) -> ApiResult<Vec<GithubRepo>> {
    query_all(connection, &format!("{REPO_SELECT} WHERE r.project_id = ?1 ORDER BY r.host, r.owner, r.name"), [project_id], map_repo)
}

/// Every repository on GitHub the poll catches up on: those of every organization but one that is to be
/// deleted (TEAM-63) or suspended (TEAM-178), which can only be read and whose webhooks are ignored too.
pub fn repos_to_poll(connection: &Connection) -> ApiResult<Vec<GithubRepo>> {
    query_all(
        connection,
        &format!("{REPO_SELECT} WHERE r.host = 'github' AND r.project_id IN (SELECT id FROM project WHERE org_id IN {WORKING_ORGS}) ORDER BY r.id"),
        [],
        map_repo,
    )
}

/// The repository on GitHub with this id. One on another host is none here: everything that asks
/// goes on to read from GitHub or to change something there.
pub fn repo_by_id(connection: &Connection, id: Id) -> ApiResult<Option<GithubRepo>> {
    Ok(query_all(connection, &format!("{REPO_SELECT} WHERE r.id = ?1 AND r.host = 'github'"), [id], map_repo)?.pop())
}

const PR_SELECT: &str = "SELECT p.id, r.owner || '/' || r.name, p.number, p.title, p.state, p.draft, p.author, p.head_ref, p.base_ref, p.url,
        p.review, p.checks, p.additions, p.deletions, p.created_at, p.updated_at, p.merged_at,
        (SELECT group_concat(i.key) FROM gh_ref f JOIN issue i ON i.id = f.issue_id WHERE f.kind = 'pr' AND f.ref_id = p.id),
        (SELECT key FROM project WHERE id = r.project_id), r.host
    FROM gh_pr p JOIN gh_repo r ON r.id = p.repo_id";

fn map_pr(row: &rusqlite::Row) -> rusqlite::Result<GithubPr> {
    let state: String = row.get(4)?;
    let review: Option<String> = row.get(10)?;
    let checks: Option<String> = row.get(11)?;
    let keys: Option<String> = row.get(17)?;

    Ok(GithubPr {
        id: row.get(0)?,
        host: host_at(row, 19)?,
        repo: row.get(1)?,
        number: row.get(2)?,
        title: row.get(3)?,
        state: PrState::parse(&state).unwrap_or(PrState::Open),
        draft: row.get(5)?,
        author: row.get(6)?,
        head_ref: row.get(7)?,
        base_ref: row.get(8)?,
        url: row.get(9)?,
        review: review.as_deref().and_then(ReviewState::parse),
        checks: checks.as_deref().and_then(CheckState::parse),
        additions: row.get(12)?,
        deletions: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
        merged_at: row.get(16)?,
        issue_keys: keys.map(|keys| keys.split(',').map(String::from).collect()).unwrap_or_default(),
        project_key: row.get(18)?,
    })
}

/// Pull requests matching `condition` (over `p` and `r`), most recently updated first.
pub fn pulls_where(connection: &Connection, condition: &str, limit: i64) -> ApiResult<Vec<GithubPr>> {
    query_all(connection, &format!("{PR_SELECT} WHERE {condition} ORDER BY p.updated_at DESC LIMIT {limit}"), [], map_pr)
}

pub fn issue_pulls(connection: &Connection, issue_id: Id) -> ApiResult<Vec<GithubPr>> {
    pulls_where(connection, &format!("p.id IN (SELECT ref_id FROM gh_ref WHERE kind = 'pr' AND issue_id = {issue_id})"), 50)
}

pub fn issue_branches(connection: &Connection, issue_id: Id) -> ApiResult<Vec<GithubBranch>> {
    query_all(
        connection,
        "SELECT b.id, r.owner || '/' || r.name, b.name, b.url, b.updated_at, r.host
         FROM gh_ref f JOIN gh_branch b ON b.id = f.ref_id JOIN gh_repo r ON r.id = b.repo_id
         WHERE f.kind = 'branch' AND f.issue_id = ?1 AND b.deleted = 0 ORDER BY b.updated_at DESC",
        [issue_id],
        |row| {
            Ok(GithubBranch {
                id: row.get(0)?,
                host: host_at(row, 5)?,
                repo: row.get(1)?,
                name: row.get(2)?,
                url: row.get(3)?,
                updated_at: row.get(4)?,
            })
        },
    )
}

pub fn issue_commits(connection: &Connection, issue_id: Id) -> ApiResult<Vec<GithubCommit>> {
    query_all(
        connection,
        "SELECT c.id, r.owner || '/' || r.name, c.sha, c.message, c.author_name, c.author_login, c.url, c.committed_at, r.host
         FROM gh_ref f JOIN gh_commit c ON c.id = f.ref_id JOIN gh_repo r ON r.id = c.repo_id
         WHERE f.kind = 'commit' AND f.issue_id = ?1 ORDER BY c.committed_at DESC LIMIT 50",
        [issue_id],
        |row| {
            Ok(GithubCommit {
                id: row.get(0)?,
                host: host_at(row, 8)?,
                repo: row.get(1)?,
                sha: row.get(2)?,
                message: row.get(3)?,
                author_name: row.get(4)?,
                author_login: row.get(5)?,
                url: row.get(6)?,
                committed_at: row.get(7)?,
            })
        },
    )
}

/// What the code says about each of `issue_ids`, without drift; issues with nothing linked are absent.
pub fn dev_summaries(connection: &Connection, issue_ids: &[Id]) -> ApiResult<HashMap<Id, DevSummary>> {
    let ids = id_list(issue_ids);
    let mut summaries: HashMap<Id, DevSummary> = HashMap::new();

    let badges = query_all(
        connection,
        &format!(
            "SELECT f.issue_id, r.owner || '/' || r.name, p.number, p.title, p.url, p.state, p.draft, p.review, p.checks, p.updated_at, f.partial,
                    p.id, (SELECT key FROM project WHERE id = r.project_id), r.host
             FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id JOIN gh_repo r ON r.id = p.repo_id
             WHERE f.kind = 'pr' AND f.issue_id IN ({ids}) ORDER BY p.state = 'open' DESC, p.updated_at DESC"
        ),
        [],
        |row| {
            let state: String = row.get(5)?;
            let review: Option<String> = row.get(7)?;
            let checks: Option<String> = row.get(8)?;

            Ok((
                row.get::<_, Id>(0)?,
                PrBadge {
                    id: row.get(11)?,
                    host: host_at(row, 13)?,
                    repo: row.get(1)?,
                    number: row.get(2)?,
                    title: row.get(3)?,
                    url: row.get(4)?,
                    project_key: row.get(12)?,
                    state: PrState::parse(&state).unwrap_or(PrState::Open),
                    draft: row.get(6)?,
                    review: review.as_deref().and_then(ReviewState::parse),
                    checks: checks.as_deref().and_then(CheckState::parse),
                    updated_at: row.get(9)?,
                    partial: row.get(10)?,
                },
            ))
        },
    )?;

    for (issue_id, badge) in badges {
        summaries.entry(issue_id).or_default().prs.push(badge);
    }

    let counts = query_all(
        connection,
        &format!(
            "SELECT f.issue_id,
                    sum(f.kind = 'branch' AND EXISTS (SELECT 1 FROM gh_branch b WHERE b.id = f.ref_id AND b.deleted = 0)),
                    sum(f.kind = 'commit')
             FROM gh_ref f WHERE f.issue_id IN ({ids}) AND f.kind != 'pr' GROUP BY f.issue_id"
        ),
        [],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
    )?;

    for (issue_id, branches, commits) in counts {
        if branches > 0 || commits > 0 {
            let summary = summaries.entry(issue_id).or_default();
            summary.branches = branches;
            summary.commits = commits;
        }
    }

    Ok(summaries)
}

/// What is left of each of `issue_ids` by the pull requests that say they deliver only part of
/// it, newest first; issues with no such note are absent.
pub fn partial_notes(connection: &Connection, issue_ids: &[Id]) -> ApiResult<HashMap<Id, Vec<String>>> {
    let rows = query_all(
        connection,
        &format!(
            "SELECT f.issue_id, CASE r.host WHEN 'gitlab' THEN '!' ELSE '#' END || p.number || coalesce(': ' || nullif(f.partial, ''), '')
             FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id JOIN gh_repo r ON r.id = p.repo_id
             WHERE f.kind = 'pr' AND f.partial IS NOT NULL AND p.state != 'closed' AND f.issue_id IN ({})
             ORDER BY f.issue_id, p.updated_at DESC",
            id_list(issue_ids)
        ),
        [],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?)),
    )?;
    let mut notes: HashMap<Id, Vec<String>> = HashMap::new();

    for (issue_id, note) in rows {
        notes.entry(issue_id).or_default().push(note);
    }

    Ok(notes)
}

/// For each of `issue_ids` whose stored drift a status change would end, the status to move it to:
/// merged but not done → done; done with a pull request still open → in progress (a to-do status
/// would only trade the alarm for "code exists, not started"); not started with code → done when
/// everything that delivers it is merged and nothing is left open, in progress otherwise. A merged
/// partial pull request does not count as delivering, while an open one still keeps the issue from
/// Done; waiting for review with no pull request → back to in progress, to a status not for review.
/// Other kinds of drift are about the code, not the status.
pub fn status_fixes(connection: &Connection, issue_ids: &[Id]) -> ApiResult<HashMap<Id, GithubStatusFix>> {
    let drift = stored_drift(connection, issue_ids)?;
    let ids: Vec<Id> = drift.keys().copied().collect();
    let issues = query_all(
        connection,
        &format!(
            "SELECT i.id, i.project_id, i.status_id,
                    (SELECT count(*) FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id
                      WHERE f.kind = 'pr' AND f.issue_id = i.id AND p.state = 'open'),
                    (SELECT count(*) FROM gh_ref f JOIN gh_pr p ON p.id = f.ref_id
                      WHERE f.kind = 'pr' AND f.issue_id = i.id AND f.partial IS NULL AND p.state = 'merged')
             FROM issue i WHERE i.id IN ({})",
            id_list(&ids)
        ),
        [],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, Id>(1)?, row.get::<_, Id>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?)),
    )?;
    let mut fixes = HashMap::new();

    for (issue_id, project_id, status_id, open, merged) in issues {
        let kinds = &drift[&issue_id];
        let category = if kinds.contains(&DriftKind::MergedNotDone) {
            "done"
        } else if kinds.contains(&DriftKind::DoneWithOpenPr) {
            "in_progress"
        } else if kinds.contains(&DriftKind::TodoWithCode) {
            if open == 0 && merged > 0 {
                "done"
            } else {
                "in_progress"
            }
        } else if kinds.contains(&DriftKind::ReviewWithoutPr) {
            "in_progress"
        } else {
            continue;
        };
        // In progress means being worked on: not waiting for review, before or after a merge.
        let target = query_one(
            connection,
            &format!(
                "SELECT s.id, s.name FROM status s WHERE s.project_id = ?1 AND s.category = ?2 AND s.id != ?3
                 ORDER BY s.review_after_merge, {IN_REVIEW}, s.position, s.id LIMIT 1"
            ),
            (project_id, category, status_id),
            |row| Ok(GithubStatusFix { status_id: row.get(0)?, name: row.get(1)? }),
        )?;

        if let Some(target) = target {
            fixes.insert(issue_id, target);
        }
    }

    Ok(fixes)
}

pub fn stored_drift(connection: &Connection, issue_ids: &[Id]) -> ApiResult<HashMap<Id, Vec<DriftKind>>> {
    let rows = query_all(
        connection,
        &format!("SELECT issue_id, kind FROM gh_drift WHERE issue_id IN ({}) ORDER BY issue_id, kind", id_list(issue_ids)),
        [],
        |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?)),
    )?;
    let mut drift: HashMap<Id, Vec<DriftKind>> = HashMap::new();

    for (issue_id, kind) in rows {
        if let Some(kind) = DriftKind::parse(&kind) {
            drift.entry(issue_id).or_default().push(kind);
        }
    }

    Ok(drift)
}

pub fn project_rules(connection: &Connection, project_id: Id) -> ApiResult<Vec<GithubRule>> {
    let stored = query_all(connection, "SELECT trigger, status_id FROM gh_rule WHERE project_id = ?1", [project_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Id>(1)?))
    })?;

    Ok(GithubTrigger::ALL
        .into_iter()
        .map(|trigger| GithubRule { trigger, status_id: stored.iter().find(|(name, _)| name == trigger.as_str()).map(|(_, status_id)| *status_id) })
        .collect())
}
