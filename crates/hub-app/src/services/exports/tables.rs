//! Every table of the database and what of it goes into an organization's archive (TEAM-63): the
//! core's here, each module's in its `Module::org_tables`. A test checks that every table is named
//! once, that every query runs, and that none selects a column whose name looks like a secret's.

use crate::app::App;

/// The ids of the organization `?1`'s projects, for a query of an `OrgTable`.
pub const ORG_PROJECTS: &str = "SELECT id FROM project WHERE org_id = ?1";
/// The ids of the organization `?1`'s issues.
pub const ORG_ISSUES: &str = "SELECT id FROM issue WHERE project_id IN (SELECT id FROM project WHERE org_id = ?1)";

/// What goes into the archive of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Export {
    /// The rows of the organization, as this query selects them: `?1` is the organization's id,
    /// and only its rows may come out. Select the columns by name when the table has any that is
    /// a secret, or names one (`secret_looking`).
    Rows(String),
    /// Nothing, for the reason given: the table holds nothing of an organization's, only what
    /// may never leave the server (credentials, digests of links, sealed secrets), or only what is
    /// each person's own (their mail settings, their notifications).
    Left(&'static str),
}

/// One table of the database and what of it goes into an organization's archive. Every table
/// must have exactly one, the core's or a module's, so that a new table is not forgotten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgTable {
    pub table: &'static str,
    pub export: Export,
}

impl OrgTable {
    /// The rows `sql` selects of the organization `?1`.
    pub fn rows(table: &'static str, sql: impl Into<String>) -> Self {
        Self { table, export: Export::Rows(sql.into()) }
    }

    /// Nothing of the table, because of `why`.
    pub fn left(table: &'static str, why: &'static str) -> Self {
        Self { table, export: Export::Left(why) }
    }

    /// Every row whose `org_id` is the organization's.
    pub fn of_org(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE org_id = ?1"))
    }

    /// Every row whose `project_id` is one of the organization's projects.
    pub fn of_projects(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE project_id IN ({ORG_PROJECTS})"))
    }

    /// Every row whose `issue_id` is one of the organization's issues.
    pub fn of_issues(table: &'static str) -> Self {
        Self::rows(table, format!("SELECT * FROM {table} WHERE issue_id IN ({ORG_ISSUES})"))
    }
}

/// Whether a column's name says it holds a secret, or the digest of one: such a column never goes
/// into an archive. `secret`, `token`, `password`, `nonce`, `sealed` or `csrf` as a word of the
/// name (`token_hash`, `api_key` does not count, `input_tokens` neither), a name ending in `_hash`,
/// and the code that lets people ask to join (`join_code`).
pub fn secret_looking(column: &str) -> bool {
    let column = column.to_ascii_lowercase();

    column.ends_with("_hash")
        || column == "join_code"
        || column.split('_').any(|word| matches!(word, "secret" | "token" | "password" | "nonce" | "sealed" | "csrf"))
}

/// The core's tables and what of each goes into an organization's archive. `link_ends` are the
/// kinds of things the modules link besides issues, with the ids of the organization's
/// (`Module::org_link_ends`).
pub fn core_tables(link_ends: &[(&'static str, String)]) -> Vec<OrgTable> {
    vec![
        // With its deletion, should one be asked for (TEAM-63): when, by whom and until when. And with
        // its suspension (TEAM-178): since when, and the reason its people are shown.
        OrgTable::rows(
            "organization",
            "SELECT id, name, created_at, founded_by, deletion_requested_at, deletion_requested_by, delete_after, deleting_since,
                    suspended_at, suspension_reason
             FROM organization WHERE id = ?1",
        ),
        // Its members and former members, whom its issues, comments and changes name; never a
        // password hash, nor what belongs to the account alone. Of a former member only what the
        // pages still show (`users::former_members`): their name and colour, not their address.
        OrgTable::rows(
            "user",
            "SELECT id, email, name, color, language, created_at FROM user WHERE id IN (SELECT user_id FROM org_member WHERE org_id = ?1)
             UNION ALL
             SELECT id, NULL, name, color, NULL, NULL FROM user
             WHERE id IN (SELECT user_id FROM org_former_member WHERE org_id = ?1) AND id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)",
        ),
        OrgTable::of_org("org_member"),
        OrgTable::of_org("org_former_member"),
        // Who its people are at its identity provider, that provider, and its domains without the value that
        // proves them (TEAM-220).
        OrgTable::of_org("user_identity"),
        OrgTable::of_org("org_sso"),
        OrgTable::rows("org_domain", "SELECT org_id, domain, verified_at FROM org_domain WHERE org_id = ?1"),
        OrgTable::of_org("org_join_request"),
        OrgTable::of_org("org_setting"),
        OrgTable::of_org("org_storage"),
        OrgTable::of_org("org_audit"),
        OrgTable::rows(
            "invitation",
            "SELECT org_id, user_id, email, name, role, invited_by, sent_at, expires_at, mailed FROM invitation WHERE org_id = ?1",
        ),
        OrgTable::of_org("invitation_project"),
        OrgTable::of_org("atlassian_connection"),
        OrgTable::of_org("project"),
        OrgTable::of_projects("project_member"),
        OrgTable::of_projects("project_module_off"),
        OrgTable::of_projects("project_example"),
        OrgTable::of_projects("issue_type"),
        OrgTable::of_projects("status"),
        OrgTable::of_projects("transition"),
        OrgTable::of_projects("component"),
        OrgTable::of_projects("version"),
        OrgTable::of_projects("sprint"),
        OrgTable::of_projects("scheduled_task"),
        OrgTable::of_projects("schedule_slot_run"),
        OrgTable::of_projects("issue"),
        OrgTable::of_issues("issue_label"),
        OrgTable::of_issues("issue_component"),
        OrgTable::rows("issue_link", format!("SELECT * FROM issue_link WHERE source_id IN ({ORG_ISSUES}) AND target_id IN ({ORG_ISSUES})")),
        OrgTable::of_issues("comment"),
        // Where each file is in the archive, in place of where the server keeps it.
        OrgTable::rows(
            "attachment",
            format!(
                "SELECT id, issue_id, filename, mime, size, uploader_id, created_at, org_id, 'files/attachments/' || id || '/' || {ENTRY_NAME} AS archive_path
                 FROM attachment WHERE issue_id IN ({ORG_ISSUES})"
            ),
        ),
        OrgTable::of_issues("watcher"),
        OrgTable::of_issues("change"),
        OrgTable::of_issues("worklog"),
        OrgTable::of_projects("time_period"),
        OrgTable::of_issues("issue_triage"),
        OrgTable::of_issues("customer_request"),
        OrgTable::of_issues("response_pause"),
        OrgTable::left("restricted_issue", "only the author and explicit recipients may see the task"),
        OrgTable::left("restricted_reader", "private access lists of restricted tasks"),
        OrgTable::of_projects("project_plan"),
        OrgTable::of_org("initiative_update"),
        // A filter nobody shared is its owner's alone, as it is on every page.
        OrgTable::rows("filter", "SELECT * FROM filter WHERE org_id = ?1 AND shared = 1"),
        OrgTable::of_org("event"),
        link_table(link_ends),
        OrgTable::left("mail_outbox", "mail waiting to be sent, or sent: the news itself is in the issues and notifications"),
        OrgTable::left("instance_message", "what the administrator of the instance wrote to its accounts"),
        OrgTable::left("mail_preference", "how each person wants their mail: their account's, not the organization's"),
        OrgTable::left("mail_suppression", "addresses mail does not go to, for the whole instance"),
        OrgTable::left("mail_digest", "when each person last got their daily summary"),
        OrgTable::left("notification", "each person's own inbox, which only they read: the news itself is in the issues and their history"),
        OrgTable::left("session", "sign-in sessions are credentials"),
        OrgTable::left("api_token", "API tokens are credentials"),
        OrgTable::left("runner_credential", "what shared runners sign in with: credentials"),
        OrgTable::left("desktop_pairing", "desktop apps asking to sign in: credentials, and gone within minutes"),
        OrgTable::left(
            "signup_join_code",
            "the code of the organization a newcomer asked to join while registering: their account's until their address is confirmed, and the organization's credential",
        ),
        OrgTable::left("terms_acceptance", "which terms of the instance each person accepted, and when: their account's, not the organization's"),
        OrgTable::left("terms_text", "the texts of the instance's terms that people accepted"),
        OrgTable::left("password_link", "links that set a new password: credentials of an account"),
        OrgTable::left("address_link", "links that confirm an address: credentials of an account"),
        OrgTable::left("atlassian_oauth_state", "trips to Atlassian under way: credentials"),
        OrgTable::left("sso_state", "trips to an identity provider under way: credentials"),
        OrgTable::left("sso_sign_in", "sign-ins through an identity provider under way: credentials"),
        OrgTable::left("oauth_client", "apps that registered to sign in with OAuth, for the whole instance"),
        OrgTable::left("oauth_request", "apps asking a person to say yes: credentials, and gone within minutes"),
        OrgTable::left("oauth_grant", "the tokens of apps a person connected with OAuth: credentials"),
        OrgTable::left("org_secret", "the organization's tokens, sealed with the instance's key"),
        OrgTable::left("secret", "the instance's sealed tokens and people's own keys"),
        OrgTable::left("setting", "the instance's settings"),
        OrgTable::left("org_export", "the archives themselves"),
        OrgTable::left("org_deletion_file", "files of deleted organizations still to be removed from disk, of no organization that is left"),
        OrgTable::left("migration", "which migrations the database has had"),
        OrgTable::left("issue_fts", "the search index, made from the issues and comments"),
    ]
}

/// Every table of the database, the core's and every module's, and what of it goes into an
/// archive.
pub fn tables(app: &App) -> Vec<OrgTable> {
    let link_ends: Vec<(&'static str, String)> = app.modules.iter().flat_map(|module| module.org_link_ends()).collect();
    let mut tables = core_tables(&link_ends);

    for module in &app.modules {
        tables.extend(module.org_tables());
    }

    tables
}


/// Links have no organization of their own: those with an end at one of its issues, or at one of
/// the things of its that a module links (`link_ends`).
fn link_table(link_ends: &[(&'static str, String)]) -> OrgTable {
    let issues = format!("SELECT CAST(id AS TEXT) FROM ({ORG_ISSUES})");
    let ends: Vec<String> = [("issue", issues)]
        .into_iter()
        .chain(link_ends.iter().map(|(kind, ids)| (*kind, ids.clone())))
        .map(|(kind, ids)| format!("(from_kind = '{kind}' AND from_id IN ({ids})) OR (to_kind = '{kind}' AND to_id IN ({ids}))"))
        .collect();

    OrgTable::rows("link", format!("SELECT * FROM link WHERE {}", ends.join(" OR ")))
}

/// The name of attachment `filename` in the archive, in SQL: no folders, and never only dots.
/// The same as `entry_name`, which names the file it writes.
const ENTRY_NAME: &str = "CASE WHEN trim(filename, '. ') = '' THEN 'file' ELSE replace(replace(filename, '/', '_'), '\\', '_') END";

/// The name of an attachment in the archive: what `ENTRY_NAME` says in SQL.
pub(super) fn entry_name(filename: &str) -> String {
    if filename.trim_matches(|character| character == '.' || character == ' ').is_empty() {
        "file".to_string()
    } else {
        filename.replace(['/', '\\'], "_")
    }
}
