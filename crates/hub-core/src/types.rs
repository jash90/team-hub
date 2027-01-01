//! The shapes that cross the API. TypeScript bindings are generated from these by `cargo test`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

pub type Id = i64;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$on_variant:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
        #[ts(export)]
        pub enum $name {
            $($(#[$on_variant])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

pub(crate) use string_enum;

string_enum!(
    /// What somebody is on the instance: its administrator (the operator, who runs the instance:
    /// its modules, its mail, its GitHub App) or anybody else. What they may do in an
    /// organization is their [`OrgRole`] there.
    Role { Admin => "admin", Member => "member" }
);
string_enum!(
    /// What somebody is in an organization: an owner runs it (its people, settings and
    /// connections, and every project in it), a member works in it (TEAM-62).
    OrgRole { Owner => "owner", Member => "member" }
);
string_enum!(ProjectRole { Admin => "admin", Member => "member", Viewer => "viewer" });
string_enum!(StatusCategory { Todo => "todo", InProgress => "in_progress", Done => "done" });
string_enum!(TypeLevel { Epic => "epic", Standard => "standard", Subtask => "subtask" });
string_enum!(SprintState { Future => "future", Active => "active", Closed => "closed" });
string_enum!(LinkType { Blocks => "blocks", Relates => "relates", Duplicates => "duplicates" });
string_enum!(BoardMode { Scrum => "scrum", Kanban => "kanban" });
string_enum!(LinkDirection { Outward => "outward", Inward => "inward" });
string_enum!(
    /// What a link sent by e-mail is for: an invitation into an account nobody has signed in to
    /// yet, or a new password for one somebody already uses.
    InvitationKind { Invite => "invite", Password => "password" }
);

/// Distinguishes "field absent" (outer `None`) from "field set to null" (`Some(None)`) in a patch.
pub fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct User {
    pub id: Id,
    pub name: String,
    pub email: String,
    pub role: Role,
    pub active: bool,
    pub color: String,
    pub github_login: Option<String>,
    /// Their role in the organization the list was read for; absent where none was.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_role: Option<OrgRole>,
    /// No longer one of the organization's people: somebody who left it or was removed from it,
    /// shown as a former member wherever its work names them; absent for everybody else.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub former: Option<bool>,
    /// The account was deleted (TEAM-184): the organization's work goes on naming it, under
    /// "Deleted account"; absent for everybody else.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Status {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub category: StatusCategory,
    pub position: i64,
    pub on_board: bool,
    pub wip_limit: Option<i64>,
    /// Merged work waits here for review or QA: an issue in it whose pull requests are all
    /// merged is where it should be, not forgotten (TEAM-23).
    #[serde(default)]
    pub review_after_merge: bool,
    #[serde(default)]
    pub require_version: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct IssueType {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub level: TypeLevel,
    pub icon: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Transition {
    pub id: Id,
    pub from_status_id: Option<Id>,
    pub to_status_id: Id,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Component {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub description: String,
    pub lead_id: Option<Id>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkCounts {
    pub total: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub done: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Version {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub description: String,
    pub start_date: Option<String>,
    pub release_date: Option<String>,
    pub released: bool,
    pub released_at: Option<String>,
    pub archived: bool,
    pub counts: WorkCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Sprint {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub goal: String,
    pub state: SprintState,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub completed_at: Option<String>,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectSummary {
    pub id: Id,
    pub key: String,
    pub name: String,
    pub description: String,
    pub lead_id: Option<Id>,
    pub board_mode: BoardMode,
    /// In kanban mode: the board shows only what was put on it, the rest waits in the backlog.
    #[serde(default)]
    pub kanban_backlog: bool,
    pub is_private: bool,
    pub archived: bool,
    /// The caller's role in this project; none when they can only see it.
    pub role: Option<ProjectRole>,
    pub issue_count: i64,
    pub open_count: i64,
    /// Ids of the modules switched off in this project.
    #[serde(default)]
    pub disabled_modules: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectMember {
    pub user_id: Id,
    pub role: ProjectRole,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Project {
    #[serde(flatten)]
    pub summary: ProjectSummary,
    pub strict_workflow: bool,
    /// How a branch for one of its issues is named (`keys::branch_name`); empty is the default.
    /// Older servers do not send it.
    #[serde(default)]
    pub branch_pattern: String,
    pub statuses: Vec<Status>,
    pub types: Vec<IssueType>,
    pub transitions: Vec<Transition>,
    pub components: Vec<Component>,
    pub versions: Vec<Version>,
    pub sprints: Vec<Sprint>,
    pub members: Vec<ProjectMember>,
    pub labels: Vec<String>,
    /// How many examples of the template it started from the project still holds: sample
    /// issues, pages, sprints and versions (TEAM-65). Older servers do not send it.
    #[serde(default)]
    pub example_count: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubtaskTally {
    pub total: i64,
    pub done: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct IssueRow {
    pub id: Id,
    pub key: String,
    pub project_id: Id,
    pub project_key: String,
    pub number: i64,
    pub summary: String,
    pub type_id: Id,
    pub status_id: Id,
    /// 1 is the highest priority, 5 the lowest.
    pub priority: i64,
    pub assignee_id: Option<Id>,
    pub reporter_id: Option<Id>,
    pub parent_id: Option<Id>,
    pub parent_key: Option<String>,
    pub parent_summary: Option<String>,
    pub sprint_id: Option<Id>,
    pub version_id: Option<Id>,
    pub points: Option<f64>,
    pub due_date: Option<String>,
    pub labels: Vec<String>,
    pub component_ids: Vec<Id>,
    pub rank: String,
    pub created_at: String,
    pub updated_at: String,
    pub resolved_at: Option<String>,
    pub subtasks: SubtaskTally,
    pub comment_count: i64,
    /// Per-module decorations, keyed by module id.
    pub ext: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Comment {
    pub id: Id,
    pub issue_id: Id,
    pub author_id: Option<Id>,
    /// Who wrote it when there is no user behind it, e.g. "GitHub · octocat".
    pub author_label: Option<String>,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Change {
    pub id: Id,
    pub issue_id: Id,
    pub actor_id: Option<Id>,
    pub actor_label: Option<String>,
    pub field: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct IssueLink {
    pub id: Id,
    #[serde(rename = "type")]
    pub link_type: LinkType,
    /// Outward: this issue is the source ("blocks"). Inward: it is the target ("is blocked by").
    pub direction: LinkDirection,
    pub issue: IssueRow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Attachment {
    pub id: Id,
    pub issue_id: Id,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub uploader_id: Option<Id>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Worklog {
    #[serde(default)]
    pub billable_minutes: i64,
    pub id: Id,
    pub issue_id: Id,
    pub user_id: Option<Id>,
    pub minutes: i64,
    pub started_at: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Issue {
    #[serde(flatten)]
    pub row: IssueRow,
    pub description: String,
    pub estimate_minutes: Option<i64>,
    pub spent_minutes: i64,
    pub comments: Vec<Comment>,
    pub changes: Vec<Change>,
    pub links: Vec<IssueLink>,
    pub children: Vec<IssueRow>,
    pub attachments: Vec<Attachment>,
    pub worklogs: Vec<Worklog>,
    pub watchers: Vec<Id>,
    /// Data for per-module panels on the issue page, keyed by module id.
    pub panels: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export, optional_fields)]
pub struct IssuePatch {
    pub summary: Option<String>,
    pub description: Option<String>,
    pub type_id: Option<Id>,
    pub status_id: Option<Id>,
    pub priority: Option<i64>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub assignee_id: Option<Option<Id>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub reporter_id: Option<Option<Id>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "string | null")]
    pub parent_key: Option<Option<String>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub sprint_id: Option<Option<Id>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub version_id: Option<Option<Id>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub points: Option<Option<f64>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "string | null")]
    pub due_date: Option<Option<String>>,
    #[serde(deserialize_with = "double_option")]
    #[ts(type = "number | null")]
    pub estimate_minutes: Option<Option<i64>>,
    pub labels: Option<Vec<String>>,
    pub component_ids: Option<Vec<Id>>,
    /// What modules keep on the issue, keyed by module id. What a value means is the module's.
    pub ext: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NewIssue {
    pub project_key: String,
    #[serde(flatten)]
    pub fields: IssuePatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BoardColumn {
    pub status: Status,
    pub issues: Vec<IssueRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Board {
    pub mode: BoardMode,
    pub sprint: Option<Sprint>,
    pub columns: Vec<BoardColumn>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SprintIssues {
    pub sprint: Sprint,
    pub issues: Vec<IssueRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Backlog {
    pub sprints: Vec<SprintIssues>,
    /// What was put on the board, where that is for people to say (`kanban_backlog`).
    pub board: Option<Vec<IssueRow>>,
    pub backlog: Vec<IssueRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchError {
    pub message: String,
    pub position: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchResult {
    pub issues: Vec<IssueRow>,
    pub total: i64,
    /// Set when the query could not be understood; `issues` is then empty.
    pub error: Option<SearchError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedFilter {
    pub id: Id,
    pub owner_id: Id,
    pub name: String,
    pub query: String,
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Notification {
    pub id: Id,
    pub kind: String,
    pub issue_key: Option<String>,
    pub actor_id: Option<Id>,
    pub text: String,
    pub created_at: String,
    pub read_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ActivityItem {
    pub id: Id,
    pub at: String,
    pub actor_id: Option<Id>,
    pub actor_label: Option<String>,
    pub kind: String,
    pub project_key: Option<String>,
    pub issue_key: Option<String>,
    pub issue_summary: Option<String>,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ModuleInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub enabled: bool,
    pub depends_on: Vec<String>,
    /// On for the instance but switched off for the organization the request acts in by the
    /// instance's administrator: its screens and routes are not there for it.
    #[serde(default)]
    pub off_in_org: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ApiToken {
    pub id: Id,
    pub name: String,
    pub hint: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// A credential a shared runner of the organization signs in with (TEAM-221, `docs/runners.md`), as
/// its owners and the instance's administrator see it: never the secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RunnerCredential {
    pub id: Id,
    pub name: String,
    pub hint: String,
    /// Takes agent runs as well as test jobs, with the model keys of whoever asks for them.
    pub agent_runs: bool,
    /// The owner who made it. It works while they own the organization.
    pub user_id: Id,
    /// False once whoever made it no longer owns the organization: nothing signs in with it.
    pub works: bool,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// How this instance sends e-mail, without the key itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MailSettings {
    pub ready: bool,
    pub key_hint: Option<String>,
    pub from: String,
    /// What the links in messages start with.
    pub base_url: String,
    /// The end of the signing secret of Resend's webhook, when one is stored.
    #[serde(default)]
    pub webhook_hint: Option<String>,
    /// Where Resend sends its events (bounces, spam reports), for its webhook settings.
    #[serde(default)]
    pub webhook_url: String,
    /// Addresses that get no notification mail, newest first.
    #[serde(default)]
    pub suppressed: Vec<MailSuppression>,
    /// Why mail stands still, while it does: none once a message got through.
    #[serde(default)]
    pub trouble: Option<MailTrouble>,
    /// What carries the messages; the settings of the other one stay stored.
    #[serde(default)]
    pub transport: MailTransport,
    /// None until a server was entered.
    #[serde(default)]
    pub smtp: Option<SmtpSettings>,
}

/// What carries the messages of this instance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum MailTransport {
    #[default]
    Resend,
    Smtp,
}

/// The SMTP server messages go through, without its password.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    /// Empty when the server asks for no sign-in.
    pub username: String,
    pub password_stored: bool,
}

/// How the connection to an SMTP server is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SmtpSecurity {
    /// It starts without encryption and must switch it on before anything is sent (port 587).
    Starttls,
    /// It is encrypted from the start (port 465).
    Tls,
    /// Not at all: only for a server that asks for no sign-in.
    None,
}

/// Why the messages of this instance do not go out, whoever they are to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MailTrouble {
    pub cause: MailTroubleCause,
    /// What Resend or the SMTP server answered to the last message, or why it could not be asked.
    /// It names no recipient and quotes no message.
    pub said: String,
    /// When the first message since the last one that got through was refused.
    pub since: String,
}

/// What stands in the way of every message, as far as it tells what to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum MailTroubleCause {
    /// Resend refuses the key, or the SMTP server the user name and the password; or the stored key
    /// or password cannot be read here.
    Key,
    /// Resend or the SMTP server does not take the sender: its domain is not verified there, the
    /// user may not send as it, or it is not written as an address.
    Sender,
    /// Resend or the SMTP server could not be reached.
    Connection,
    /// The SMTP server offers no encryption, or has a certificate that nobody known vouches for.
    Encryption,
    Other,
}

/// An address that gets no notification mail: a mail to it bounced for good, or was reported
/// as spam.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MailSuppression {
    pub email: String,
    /// `bounced` or `complained`.
    pub reason: String,
    /// What the receiving server said, when it said something.
    pub detail: String,
    pub at: String,
}

/// An invitation that has been sent and not answered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Invitation {
    pub kind: InvitationKind,
    pub email: String,
    pub sent_at: String,
    pub expires_at: String,
}

/// Whether an account can be signed in to, and the invitation to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PersonAccess {
    pub user_id: Id,
    pub has_password: bool,
    pub invitation: Option<Invitation>,
    /// The instance's administrator suspended the account (TEAM-181): nobody signs in to it, and only
    /// the administrator lifts it. Never why. Absent from the answer of an older server.
    #[serde(default)]
    pub suspended: bool,
}

/// What somebody who opened an invitation sees before answering it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InvitationOffer {
    pub kind: InvitationKind,
    pub name: String,
    pub email: String,
    /// The organization that invites, for an invitation; none for a link to set a new password.
    /// Absent from the answer of an older server.
    #[serde(default)]
    pub organization: Option<String>,
    /// The account cannot sign in yet, so answering sets its password. Otherwise its owner signs
    /// in and accepts, and the password stays as it is. Absent from the answer of an older server.
    #[serde(default = "yes")]
    pub needs_password: bool,
    /// Whoever opened the link is signed in to the invited account, and accepts with that session.
    #[serde(default)]
    pub yours: bool,
    /// No letter carried the link: the owner handed it over, and may be the one reading it. So
    /// `needs_password` says nothing of whether the address has an account, and `name` is what the
    /// owner typed: the person signs in to the account they have, or sets the password of a new one.
    /// Never when `yours`. Absent from the answer of an older server.
    #[serde(default)]
    pub handed_over: bool,
    /// Answering takes accepting the terms, on an instance that has any: it gives somebody an
    /// account, or the password of one on which somebody else may have accepted them. Absent from the
    /// answer of an older server.
    #[serde(default)]
    pub asks_terms: bool,
}

fn yes() -> bool {
    true
}

/// An invitation into an organization sent to an address rather than to one of its people
/// (TEAM-62): it shows what the owner typed and nothing of the account the address may already
/// have, here or in another organization, until the person accepts and joins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PendingInvitation {
    pub email: String,
    /// The name the owner typed.
    pub name: String,
    pub org_role: OrgRole,
    /// The projects of the organization they get a role in as well (TEAM-131).
    pub projects: Vec<InvitedProject>,
    pub sent_at: String,
    pub expires_at: String,
}

/// A project an invitation gives a role in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InvitedProject {
    pub id: Id,
    pub key: String,
    pub role: ProjectRole,
}

/// An invitation into an organization that a signed-in person has and has not answered yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReceivedInvitation {
    pub org_id: Id,
    pub organization: String,
    /// Who sent it, when that account is still there.
    pub invited_by: Option<String>,
    pub sent_at: String,
    pub expires_at: String,
}

/// Somebody asking to join the organization with its code, for its owners to answer. Asking
/// shows the owners the person's name and address; it gives the person nothing until one says yes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JoinRequest {
    pub id: Id,
    pub user_id: Id,
    pub name: String,
    pub email: String,
    pub created_at: String,
}

/// A request of the signed-in person to join an organization, still waiting for its owners.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OwnJoinRequest {
    pub id: Id,
    pub organization: String,
    pub created_at: String,
}

/// An organization as its people see it: the one a session acts in, which its owners rename.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Organization {
    pub id: Id,
    pub name: String,
    /// Set while an owner's request to delete the organization waits out its grace period
    /// (TEAM-63): the organization's data can then only be read (each person can still change their
    /// own account and leave it), and its owners can still take the request back. Absent otherwise, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deletion: Option<OrgDeletion>,
    /// Set while the instance's administrator has the organization suspended (TEAM-178): its data
    /// can then only be read, as while it is to be deleted, and only the administrator lifts it.
    /// Both may hold at once. Absent otherwise, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suspension: Option<OrgSuspension>,
}

/// The suspension of an organization by the instance's administrator (TEAM-178). It names no
/// account: the organization's people read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgSuspension {
    pub suspended_at: String,
    /// Why, in the administrator's words, which the organization's people see.
    pub reason: String,
}

/// An owner's request to delete an organization with everything in it (TEAM-63). Until
/// `delete_after` the organization is frozen: its data is readable by its people and changed by
/// nobody, though each person can still change their own account and leave it, and any of its
/// owners can take the request back; then it is deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgDeletion {
    pub requested_at: String,
    /// The owner who asked, by name; none once their account is gone.
    pub requested_by: Option<String>,
    pub delete_after: String,
}

/// An organization the signed-in person is an active member of, with what they are in it: the
/// ones a browser session can switch between.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MyOrganization {
    pub id: Id,
    pub name: String,
    pub role: OrgRole,
    /// When the organization is to be deleted, while an owner's request to delete it waits
    /// (TEAM-63). Absent otherwise, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delete_after: Option<String>,
    /// Whether the instance's administrator has the organization suspended (TEAM-178). False from an
    /// older server.
    #[serde(default)]
    pub suspended: bool,
}

/// What an organization's files take on the server (attachments, test run files) against what
/// they may take (TEAM-63). `custom_quota` when the instance's operator gave it a quota of its own
/// rather than the instance's default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgStorage {
    pub org_id: Id,
    pub name: String,
    pub used_bytes: i64,
    pub quota_bytes: i64,
    pub custom_quota: bool,
    /// When the organization is to be deleted, while its owners' request waits out its grace
    /// period; the instance's operator sees the pending deletions here. Absent otherwise, and
    /// from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delete_after: Option<String>,
}

/// A copy of the database the server has in its data directory: when it was made, and its size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DatabaseCopy {
    pub made_at: String,
    pub bytes: i64,
}

/// The copies of the database in the server's data directory, whatever they were made for (every
/// day, before an update changed the database, by hand), and how many daily ones stay there: 0 when
/// the server makes none (`TEAM_HUB_BACKUPS`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DatabaseCopies {
    pub daily: i64,
    pub count: i64,
    pub newest: Option<DatabaseCopy>,
}

/// The storage of every organization, for the instance's operator, with what the instance itself
/// keeps: the default quota, the free disk kept for the database, how much is free now (`None` when
/// the server cannot tell), whether that is enough for the server to take files, and the copies of the
/// database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceStorage {
    pub default_quota_bytes: i64,
    pub disk_reserve_bytes: i64,
    pub free_bytes: Option<i64>,
    pub takes_files: bool,
    pub copies: DatabaseCopies,
    pub organizations: Vec<OrgStorage>,
}

/// An organization as the instance's administrator sees it on the Organizations tab (TEAM-178): how
/// many people it has, but who only of its owners, so that there is somebody to write to; and
/// nothing of its projects, issues or pages. Never what its own people are answered, which is
/// `Organization` and `OrgStorage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceOrganization {
    pub id: Id,
    pub name: String,
    pub created_at: String,
    /// Its active members, the owners among them.
    pub people: i64,
    pub owners: Vec<InstanceOrgOwner>,
    /// What its files take on the server; its quota is on the Storage tab.
    pub used_bytes: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delete_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suspension: Option<OrgSuspension>,
}

/// An active owner of an organization, for the instance's administrator to write to (TEAM-178).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceOrgOwner {
    pub id: Id,
    pub name: String,
    pub email: String,
    /// No mail goes to the address (`MailSuppression`), so none tells them of a suspension.
    #[serde(default)]
    pub mail_stopped: bool,
}

/// An account as the instance's administrator sees it on the Organizations tab (TEAM-181): one found by
/// its exact address, or one that is suspended. Of somebody who owns an organization it has what the
/// list of organizations shows already, their name and which they own; of anybody else only that the
/// account exists, since when, how many organizations it is in, never which nor whose it is, and which
/// terms it accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceAccount {
    pub id: Id,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    pub created_at: String,
    pub organizations: i64,
    pub owned: Vec<OwnedOrganization>,
    /// The versions of the instance's terms it accepted, the last one first (TEAM-198); none when nobody
    /// asked it, and for an account made before the server recorded it.
    pub terms: Vec<AcceptedTerms>,
    /// It administers the instance, and is not suspended while it does.
    pub operator: bool,
    /// No mail goes to the address (`MailSuppression`), so none tells them of a suspension.
    #[serde(default)]
    pub mail_stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suspension: Option<AccountSuspension>,
    /// What deleting the account would do to the organizations it owns, while the administrator may
    /// delete it (TEAM-184): nobody signs in to it, so its person cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deletion: Option<AccountDeletion>,
}

/// A version of the instance's terms that an account accepted, and when (TEAM-198). The version is the
/// digest its text is kept under (`GET /api/admin/terms/{version}/{en|pl}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AcceptedTerms {
    pub version: String,
    pub accepted_at: String,
}

string_enum!(
    /// Whom a message of the instance's administrator is for (TEAM-200).
    MessageAudience {
        Accounts => "accounts",
        /// The owners of every organization.
        Owners => "owners",
        /// The owners of one.
        Organization => "organization",
    }
);

/// A message of the instance's administrator as it is listed (TEAM-200): how many accounts it went to,
/// never which. The numbers fall as its mail is forgotten (`outbox`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceMessage {
    pub id: Id,
    pub audience: MessageAudience,
    /// The name of the organization whose owners it is for; none once that is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub organization: Option<String>,
    pub subject_pl: String,
    pub subject_en: String,
    pub created_at: String,
    pub sent: i64,
    pub waiting: i64,
    pub undelivered: i64,
}

/// What sending a message would do (TEAM-200).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MessagePreview {
    /// How many accounts get it.
    pub recipients: i64,
    /// The mail in Polish and in English, as it goes out.
    pub letters: Vec<MessageLetter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MessageLetter {
    pub language: String,
    pub subject: String,
    pub html: String,
}

/// An organization an account owns, for the instance's administrator (TEAM-181).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OwnedOrganization {
    pub id: Id,
    pub name: String,
    /// No other owner of it can sign in: with the account suspended, nobody runs it.
    pub sole_owner: bool,
}

/// The suspension of an account by the instance's administrator (TEAM-181).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountSuspension {
    pub suspended_at: String,
    /// Why, for the administrators of the instance and, by mail, the person: their organizations are
    /// not told.
    pub reason: String,
}

string_enum!(
    /// What becomes of an organization when the account of one of its people is deleted (TEAM-184).
    AccountDeletionOutcome {
        /// The person is no longer in it, and it goes on without them.
        Leaves => "leaves",
        /// Nobody else can sign in to it, so it goes with the account, and nobody can take that back.
        Deleted => "deleted",
        /// The account cannot be deleted until this is settled (`reason`).
        Refused => "refused",
    }
);

/// An organization of somebody whose account is to be deleted (TEAM-184).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountDeletionOrganization {
    pub id: Id,
    pub name: String,
    pub outcome: AccountDeletionOutcome,
    /// Why the account cannot be deleted yet, and what to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// When it is deleted, for one somebody asked to delete before (TEAM-63): without the person, only
    /// another of its owners can take that back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delete_after: Option<String>,
    /// Its Jira and Confluence are reached with the person's own access to Atlassian, which goes with
    /// the account.
    pub ends_atlassian: bool,
}

/// What deleting an account does (TEAM-184), shown before it is asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountDeletion {
    pub organizations: Vec<AccountDeletionOrganization>,
    /// The person is the last administrator of the instance who can sign in: another has to be one
    /// first.
    pub last_operator: bool,
    /// An organization that is not listed, one the person has left say, reaches Jira or Confluence with
    /// the person's own access to Atlassian, which goes with the account (`ends_atlassian`).
    pub ends_atlassian_elsewhere: bool,
}

string_enum!(
    /// Where an archive of an organization's data stands (TEAM-63): being made in the background,
    /// ready to download until it expires, or failed.
    OrgExportState { Running => "running", Ready => "ready", Failed => "failed" }
);

/// An archive of an organization's data and files that one of its owners asked for (TEAM-63). It
/// is made in the background; once ready its owners download it from `download_url` until
/// `expires_at`, seven days later, when it is deleted. Only the newest ready one is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OrgExport {
    pub id: Id,
    pub state: OrgExportState,
    /// The owner who asked for it; `None` once their account is gone.
    pub requested_by: Option<Id>,
    pub created_at: String,
    pub finished_at: Option<String>,
    /// Until when a ready archive can be downloaded.
    pub expires_at: Option<String>,
    /// The size of a ready archive.
    pub size_bytes: Option<i64>,
    /// Where an owner downloads a ready archive that has not expired.
    pub download_url: Option<String>,
    /// While this archive is being made, or once it failed: the earlier one that can still be
    /// downloaded, if any. Only a newer archive that is ready replaces it.
    pub earlier: Option<Box<OrgExport>>,
}

/// A desktop app that asks to be connected to the account of whoever reads this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopPairing {
    /// What the app shows too, for the person to compare.
    pub code: String,
    /// What the app calls itself. It chose the name: it proves nothing.
    pub name: String,
    pub created_at: String,
    pub expires_at: String,
    /// Somebody has said yes already, and the app has not collected its token yet.
    pub approved: bool,
}

/// An app that asks, through OAuth (TEAM-83), to act as whoever reads this in their organization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OAuthConsent {
    /// What the app calls itself. It chose the name: it proves nothing.
    pub client_name: String,
    /// Where the answer goes: the host of the address the app registered, which it cannot fake.
    pub redirect_host: String,
    /// The organization the app will act in: the one the session acts in.
    pub org_name: String,
    pub expires_at: String,
}

/// An app a person connected through OAuth (TEAM-83), which acts as them until they disconnect it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectedApp {
    pub id: Id,
    /// What the app calls itself.
    pub name: String,
    /// The host the app's answers went to when it was connected.
    pub redirect_host: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Bootstrap {
    pub setup_required: bool,
    /// The first account needs the instance's setup token as well. Absent from the answer
    /// of a server from before there was such a token.
    #[serde(default)]
    pub setup_token_required: bool,
    /// Whether a visitor sees the page about team-hub at `/` once the instance is set up, for the
    /// setup form to say. Absent where that follows registration, on an instance that is set up,
    /// and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub landing_shown: Option<bool>,
    /// Anybody may create an account (`/register`). Absent from the answer of an older server.
    #[serde(default)]
    pub registration_open: bool,
    /// The instance sends mail: whoever forgot their password is mailed a link (`/forgot`), and is
    /// told to ask whoever runs the server otherwise. Absent from the answer of an older server.
    #[serde(default)]
    pub mail_ready: bool,
    /// The texts and the contact of whoever runs the instance (TEAM-169). Nothing of them from an
    /// older server.
    #[serde(default)]
    pub legal: Legal,
    pub user: Option<User>,
    pub csrf: Option<String>,
    pub users: Vec<User>,
    /// Everybody who has left the organization or was removed from it (TEAM-62), with their name
    /// and colour alone: what the pages show of them wherever its work names them, marked as
    /// former members. Nobody picks them for anything. Absent from the answer of an older server.
    #[serde(default)]
    pub former_users: Vec<User>,
    pub projects: Vec<ProjectSummary>,
    pub modules: Vec<ModuleInfo>,
    pub version: String,
    /// The build of the web interface the server serves, as its page names itself (TEAM-195): a tab
    /// loaded from another one offers to load again. Absent where the page names none, and from an
    /// older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_build: Option<String>,
    pub unread_notifications: i64,
    /// The organization the session acts in. Absent when signed out, and from an older server.
    #[serde(default)]
    pub org: Option<Organization>,
    /// Every organization the person is an active member of, the current one among them: the
    /// switcher shows them once there are two. Absent from the answer of an older server.
    #[serde(default)]
    pub orgs: Vec<MyOrganization>,
    /// The signed-in account when it belongs to no organization yet (TEAM-64): `user` is then
    /// absent, and the session reaches nothing but the way into an organization. Absent when
    /// signed out or in an organization, and from an older server.
    #[serde(default)]
    pub lobby: Option<Lobby>,
    /// What the files of an organization the signed-in member founds now may take together, in
    /// bytes: the instance's default quota. Absent when they may found none, and from an older
    /// server; a newcomer's is in `lobby`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_org_quota_bytes: Option<i64>,
    /// Single sign-on (TEAM-220). Signed in: the instance has it on, so the settings have its pages. Signed out:
    /// some organization's people can sign in that way. Absent otherwise, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sso: Option<bool>,
}

/// What whoever runs the instance has set for the people who use it (TEAM-169): which of its texts
/// there are, each at its own address (`/terms`, `/privacy`, in Polish under `/pl/`), and where to
/// write to it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Legal {
    /// There are terms, which whoever makes an account of their own accepts.
    pub terms: bool,
    pub privacy: bool,
    /// An e-mail address, or the address of a page that starts with `https://`.
    pub contact: Option<String>,
}

/// A signed-in account whose session acts in no organization: it belongs to none yet (TEAM-64), or to such alone as
/// let their members in only with a company account (`company_only`). It founds one or asks to
/// join one with its code, and reaches nothing else but itself until it is in one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Lobby {
    pub user: User,
    /// The address must be confirmed through the link mailed to it before the account founds or
    /// joins an organization. Never while the instance sends no mail.
    pub needs_confirmation: bool,
    /// It registered through an organization's link to join it: the request goes out by itself
    /// once the address is confirmed.
    pub pending_join: bool,
    /// The account may found an organization: the instance takes new ones, and it has founded
    /// none yet.
    pub can_found: bool,
    /// What the files of the organization it founds may take together, in bytes: the instance's
    /// default quota. Absent when it may found none, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub org_quota_bytes: Option<i64>,
    /// Its requests to join that still wait for an owner's answer.
    pub join_requests: Vec<OwnJoinRequest>,
    /// Its requests an owner declined lately: it has no notifications to hear of them in.
    pub declined_requests: Vec<OwnJoinRequest>,
    /// The organizations it is in that let their members in only with a company account (TEAM-220): this session is
    /// the person's own account alone. Empty for an account in none, and from an older server.
    #[serde(default)]
    pub company_only: Vec<NamedOrganization>,
    /// The one its password opens by now, which this session may go into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub opens: Option<NamedOrganization>,
    /// The invitations it answers here, beside those it has by their links: of somebody who is in an organization.
    #[serde(default)]
    pub invitations: Vec<ReceivedInvitation>,
}

/// An organization by its name alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NamedOrganization {
    pub id: Id,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuickHit {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SprintProgress {
    pub project_key: String,
    pub sprint: Sprint,
    pub total: i64,
    pub done: i64,
    pub points: f64,
    pub points_done: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Dashboard {
    pub assigned: Vec<IssueRow>,
    pub reported: Vec<IssueRow>,
    pub watching: Vec<IssueRow>,
    pub recently_done: Vec<IssueRow>,
    pub active_sprints: Vec<SprintProgress>,
    /// Module sections, keyed by module id.
    pub ext: BTreeMap<String, serde_json::Value>,
}

string_enum!(
    /// Where an organization's connection to Atlassian Cloud stands (TEAM-56): not made, waiting
    /// for an owner to pick one of several sites, working, or refused by Atlassian since, when an
    /// owner connects it again.
    AtlassianState { NotConnected => "none", Choosing => "choosing", Connected => "connected", Broken => "broken" }
);

/// The instance's OAuth app at Atlassian, which every organization connects through. Its secret
/// is never returned, only its last characters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AtlassianApp {
    /// A client id and a secret are both stored.
    pub ready: bool,
    pub client_id: String,
    pub secret_hint: Option<String>,
    /// The address to enter as the app's callback URL in Atlassian's developer console.
    pub callback_url: String,
    /// What the app asks for, to be granted to it in the developer console.
    pub scopes: Vec<String>,
}

/// A site of Atlassian Cloud: its cloud id, the name it goes by and its address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AtlassianSite {
    pub cloud_id: String,
    pub name: String,
    pub url: String,
}

/// An organization's connection to Atlassian Cloud, without its tokens, for its owners.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AtlassianConnection {
    /// The instance's administrator has set up the OAuth app: connecting can start.
    pub app_ready: bool,
    pub state: AtlassianState,
    /// The site the connection reaches, once one is chosen.
    pub site: Option<AtlassianSite>,
    /// The sites to choose from, while `state` is `choosing`.
    pub sites: Vec<AtlassianSite>,
    /// The person who granted the access, and when.
    pub connected_by: Option<String>,
    pub connected_at: Option<String>,
    /// Why the connection stopped working: `refused` (Atlassian no longer renews the access) or
    /// `expired` (the access ran out and there was nothing to renew it with).
    pub problem: Option<String>,
    /// What Atlassian said when it refused, as it said it.
    pub problem_detail: Option<String>,
    pub problem_at: Option<String>,
}

/// A domain an organization says is its own (TEAM-220).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SsoDomain {
    pub domain: String,
    /// What a TXT record of the domain has to say to prove it.
    pub record: String,
    /// When it was proven; none before.
    pub verified_at: Option<String>,
}

/// An organization's single sign-on, without the client secret, for its owners (TEAM-220).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SsoSettings {
    /// What has to be entered at the provider as the address to send people back to.
    pub callback_url: String,
    /// The identity provider; none before one is entered.
    pub issuer: Option<String>,
    pub client_id: Option<String>,
    pub client_secret_hint: Option<String>,
    /// When an owner last signed in at the provider to test it and everything was as it should be. Changing the
    /// provider clears it.
    pub tested_at: Option<String>,
    /// What went wrong with the last test, if it failed.
    pub problem: Option<String>,
    /// The organization's people may sign in there.
    pub enabled: bool,
    /// Whoever the provider lets in with an address in a proven domain gets an account and joins as a member.
    pub jit: bool,
    /// Its members come in only there: their passwords open no session in the organization.
    pub required: bool,
    pub domains: Vec<SsoDomain>,
}

/// The caller's own sign-in at the provider of the organization they act in (TEAM-220).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OwnSso {
    /// The provider; none when there is nothing to connect: the organization has none its people sign in with, or
    /// the caller administers the instance and signs in with a password.
    pub issuer: Option<String>,
    /// Since when it is connected to their account.
    pub connected_at: Option<String>,
}

/// What somebody an organization's identity provider let in still has to say yes to (TEAM-220).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SsoFinish {
    pub organization: String,
    /// The address of the account they join with, or the one the provider gave when there is none yet.
    pub email: String,
    /// The account is new or nobody's yet, and the instance has terms.
    pub asks_terms: bool,
}

string_enum!(
    /// What an entry of an organization's audit log records (TEAM-63). The web gives each one its
    /// words; a module adds none of its own: an organization's settings it keeps are
    /// `SettingsChanged` with the module's area as the target, its keys `SecretSet`,
    /// `SecretRotated` and `SecretRemoved`. Storage is the core's (`services::storage`), so the
    /// operator's limits of a project and the instance's defaults are kinds of the core's, though
    /// the module whose files they limit records them.
    AuditKind {
        OrgRenamed => "org.renamed",
        OrgFounded => "org.founded",
        OrgQuotaChanged => "org.quota_changed",
        /// The instance's operator changed the defaults that limit every project's files: the most
        /// one file of a test run and one run may take. In every organization's log, as a module
        /// switched for the instance is.
        StorageDefaultsChanged => "storage.defaults_changed",
        OrgExported => "org.exported",
        /// An owner entered or changed the organization's identity provider or whom it lets in, removed it, or
        /// signed in there to test it (TEAM-220). Its client secret is a key like any other: `SecretSet` and the rest.
        OrgSsoChanged => "org.sso_changed",
        OrgSsoRemoved => "org.sso_removed",
        OrgSsoTested => "org.sso_tested",
        /// The organization proved that a domain is its own, or gave a proven one up.
        OrgDomainProven => "org.domain_proven",
        OrgDomainRemoved => "org.domain_removed",
        OrgDeletionRequested => "org.deletion_requested",
        OrgDeletionCancelled => "org.deletion_cancelled",
        /// The instance's administrator suspended the organization, or lifted it (TEAM-178).
        OrgSuspended => "org.suspended",
        OrgRestored => "org.restored",
        MemberAdded => "member.added",
        MemberRoleChanged => "member.role_changed",
        MemberInstanceRoleChanged => "member.instance_role_changed",
        MemberDeactivated => "member.deactivated",
        MemberActivated => "member.activated",
        MemberRemoved => "member.removed",
        MemberLeft => "member.left",
        /// The instance's administrator suspended the person's account, or lifted it (TEAM-181): in the
        /// log of every organization they are one of the people of, without the reason.
        MemberSuspended => "member.suspended",
        MemberRestored => "member.restored",
        /// Somebody joined because the organization's identity provider let them in (TEAM-220).
        MemberJoinedSso => "member.joined_sso",
        /// The person's sign-in at the organization's identity provider was connected to their account, or they
        /// disconnected it.
        MemberSsoConnected => "member.sso_connected",
        MemberSsoDisconnected => "member.sso_disconnected",
        /// An owner, or the instance's administrator, came into the organization with a password although it lets its
        /// members in only through its identity provider.
        MemberPasswordUsed => "member.password_used",
        MemberPasswordLinkSent => "member.password_link_sent",
        MemberPasswordLinkWithdrawn => "member.password_link_withdrawn",
        InvitationSent => "invitation.sent",
        InvitationWithdrawn => "invitation.withdrawn",
        InvitationAccepted => "invitation.accepted",
        InvitationDeclined => "invitation.declined",
        JoinRequestApproved => "join_request.approved",
        JoinRequestRejected => "join_request.rejected",
        JoinCodeRenewed => "join_code.renewed",
        SettingsChanged => "settings.changed",
        SecretSet => "secret.set",
        SecretRotated => "secret.rotated",
        SecretRemoved => "secret.removed",
        /// A key went to a runner for one piece of work: the organization's model key to the runner
        /// of an exploration (TEAM-27). Named, never its value.
        SecretHanded => "secret.handed",
        ApiTokenCreated => "api_token.created",
        ApiTokenRevoked => "api_token.revoked",
        /// A credential a shared runner signs in with (TEAM-221). `RunnerCredentialChanged`: the
        /// instance's administrator let it take agent runs, or took that back.
        RunnerCredentialCreated => "runner_credential.created",
        RunnerCredentialChanged => "runner_credential.changed",
        RunnerCredentialRevoked => "runner_credential.revoked",
        AtlassianConnected => "atlassian.connected",
        AtlassianSiteChosen => "atlassian.site_chosen",
        AtlassianDisconnected => "atlassian.disconnected",
        AtlassianBroken => "atlassian.broken",
        GithubConnected => "github.connected",
        GithubDisconnected => "github.disconnected",
        GithubUninstalled => "github.uninstalled",
        ModuleSwitched => "module.switched",
        /// The instance's administrator switched a module off, or on again, for this organization alone.
        OrgModuleSwitched => "org.module_switched",
        /// The instance's administrator changed what this organization's AI may do: off altogether,
        /// its providers and models, the ceiling on its monthly spending.
        OrgLimitsChanged => "org.limits_changed",
        ProjectCreated => "project.created",
        ProjectUpdated => "project.updated",
        ProjectDeleted => "project.deleted",
        ProjectStatusAdded => "project.status_added",
        ProjectStatusChanged => "project.status_changed",
        ProjectStatusDeleted => "project.status_deleted",
        ProjectTypeAdded => "project.type_added",
        ProjectTypeChanged => "project.type_changed",
        ProjectTypeDeleted => "project.type_deleted",
        ProjectComponentAdded => "project.component_added",
        ProjectComponentChanged => "project.component_changed",
        ProjectComponentDeleted => "project.component_deleted",
        ProjectMemberSet => "project.member_set",
        ProjectMemberRemoved => "project.member_removed",
        ProjectTransitionsChanged => "project.transitions_changed",
        ProjectModuleSwitched => "project.module_switched",
        /// The instance's operator changed a project's storage limits: its quota, or what one file
        /// of a test run and one run may take in it.
        ProjectStorageLimitsChanged => "project.storage_limits_changed",
    }
);

/// One entry of an organization's audit log: who did what to what, and when (TEAM-63). The names
/// are as they were then, so an entry still reads after its project or account is gone. A key is
/// only ever named, never its value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AuditEntry {
    pub id: Id,
    pub at: String,
    /// The person who did it; none for a system (`actor_label`).
    pub actor_id: Option<Id>,
    pub actor_name: Option<String>,
    /// The system that did it, or through which the person did (`GitHub`, `Atlassian`), or
    /// `instance` for the administrator of the instance acting on every organization at once.
    pub actor_label: Option<String>,
    pub kind: AuditKind,
    /// What the target is: `user`, `invitation`, `settings`, `secret`, `token`, `project`,
    /// `status`, `type`, `component`, `module`, `installation`, `site`, `organization`,
    /// `runner_credential`, `provider`, `domain`; empty for none.
    pub target_type: String,
    pub target_id: Option<Id>,
    /// Its name as it was: a person's name, an address, a setting area, a key's name.
    pub target_label: String,
    /// The key of the project it happened in, for what happened in one.
    pub project: Option<String>,
    /// What changed, by name: `{ "role": { "from": "member", "to": "owner" } }`, `{ "enabled": false }`.
    #[ts(type = "Record<string, unknown>")]
    pub detail: serde_json::Value,
}

/// A page of the audit log, newest first, and where the next one starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    /// Pass as `before` for the older entries; none when there are no more.
    pub next_before: Option<Id>,
}

pub const PRIORITY_NAMES: [&str; 5] = ["Highest", "High", "Medium", "Low", "Lowest"];
pub const DEFAULT_PRIORITY: i64 = 3;

pub fn priority_name(value: i64) -> &'static str {
    usize::try_from(value - 1).ok().and_then(|index| PRIORITY_NAMES.get(index)).copied().unwrap_or("Medium")
}

pub fn priority_from_name(name: &str) -> Option<i64> {
    PRIORITY_NAMES.iter().position(|candidate| candidate.eq_ignore_ascii_case(name)).map(|index| index as i64 + 1)
}
