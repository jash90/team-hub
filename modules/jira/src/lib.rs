//! Imports Jira projects (Cloud and Server/Data Center, or a CSV export) with their issue
//! keys, history, comments, sprints and versions, and brings them up to date on request.
//! `routes.rs` lists the routes.

pub mod adf;
mod client;
mod create;
pub mod csv;
mod import;
mod jobs;
pub mod link;
mod mapping;
mod md;
mod order;
mod placement;
pub mod push;
pub mod registration;
mod remote;
pub mod roundtrip;
mod routes;
pub mod structure;
pub mod synced;
pub mod to_adf;
pub mod types;
pub mod webhook;
pub mod wiki;
pub mod write_back;

use axum::Router;
use chrono::{DateTime, Utc};
use hub_app::db::query_one;
use hub_app::services::retention::{self, Removed};
use hub_app::{AfterDeletion, ApiResult, App, AuthUser, Event, KeySource, Module, ModuleMeta, Tx};
use hub_app::services::exports::{OrgTable, ORG_ISSUES, ORG_PROJECTS};
use hub_core::{Id, IssueRow, User};
use rusqlite::Connection;

use crate::types::JiraIssuePanel;

pub use crate::import::{set_unattended_file_time, site_link};

pub struct JiraModule;

/// Run once, over what the importer before the versions said their zone left behind. An issue
/// from a file has no address in Jira's API.
pub const FILE_VERSIONS_SAY_NO_ZONE: &str = r#"
UPDATE jira_issue SET remote_updated = rtrim(remote_updated, 'Z') WHERE self_url = '';
"#;

/// What imports before the write-back left wrong. Public for the tests, which live outside the crate.
pub const MEND_IMPORTS: &str = r#"
-- Items whose comment or work log was deleted before anything here noticed.
UPDATE jira_item SET local_id = 0 WHERE
    (kind = 'comment' AND NOT EXISTS (SELECT 1 FROM comment WHERE id = jira_item.local_id AND issue_id = jira_item.issue_id))
    OR (kind = 'worklog' AND NOT EXISTS (SELECT 1 FROM worklog WHERE id = jira_item.local_id AND issue_id = jira_item.issue_id));

-- The mark went on past issues that were skipped, and no list of them was kept: the next import
-- reads the whole project once.
UPDATE jira_project SET cursor = NULL;
"#;

/// The order Jira last had a project's open issues in: their keys.
const ORDER: &str = "ALTER TABLE jira_project ADD COLUMN remote_order TEXT;";

/// The board of Jira's that is split into what is on it and a backlog, what Jira last said of each
/// issue or was last told (nothing yet: NULL) and when it was told, where it would not move the issue,
/// and the issues whose move from one to the other is to be sent.
const PLACEMENT: &str = "
ALTER TABLE jira_project ADD COLUMN remote_board TEXT;
ALTER TABLE jira_issue ADD COLUMN on_board INTEGER;
ALTER TABLE jira_issue ADD COLUMN placed_at TEXT;
ALTER TABLE jira_issue ADD COLUMN refused INTEGER;
ALTER TABLE jira_dirty ADD COLUMN placed INTEGER NOT NULL DEFAULT 0;
";

const WRITE_BACK: &str = r#"
-- Whether changes made here go to Jira, who said so, and what stands in the way of it now.
ALTER TABLE jira_project ADD COLUMN write_back INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jira_project ADD COLUMN write_back_by INTEGER REFERENCES user (id) ON DELETE SET NULL;
ALTER TABLE jira_project ADD COLUMN write_back_error TEXT;

-- The state of the issue both sides last agreed on (synced.rs).
ALTER TABLE jira_issue ADD COLUMN synced TEXT;

-- Issues that may have something for Jira; `rank` says that their place in the order is part of it.
CREATE TABLE jira_dirty (
    issue_id INTEGER PRIMARY KEY REFERENCES issue (id) ON DELETE CASCADE,
    since TEXT NOT NULL,
    -- Counts the changes, so that one made while the issue is being sent is not forgotten.
    serial INTEGER NOT NULL DEFAULT 1,
    rank INTEGER NOT NULL DEFAULT 0,
    tried_at TEXT
);

-- Fields changed here and in Jira to different values, until a person decides.
CREATE TABLE jira_conflict (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    field TEXT NOT NULL,
    local TEXT NOT NULL,
    remote TEXT NOT NULL,
    since TEXT NOT NULL,
    PRIMARY KEY (issue_id, field)
);

-- What Jira would not take, and why.
CREATE TABLE jira_problem (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    reason TEXT NOT NULL,
    since TEXT NOT NULL
);

CREATE INDEX jira_problem_by_issue ON jira_problem (issue_id);

-- Issues being created in Jira. Without a key it is not known yet what became of it; while
-- there is such a row, an import leaves issues it has never seen for the next one.
CREATE TABLE jira_creation (
    reference TEXT PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_key TEXT,
    created_at TEXT NOT NULL
);

-- What was here before the project's changes went to Jira, and stays here.
CREATE TABLE jira_local (
    kind TEXT NOT NULL,
    local_id INTEGER NOT NULL,
    PRIMARY KEY (kind, local_id)
);

CREATE INDEX jira_item_by_local ON jira_item (kind, local_id);

-- The id of something deleted may be given out again; what was said of the one is not about the other.
CREATE TRIGGER jira_comment_gone AFTER DELETE ON comment BEGIN
    UPDATE jira_item SET local_id = 0 WHERE kind = 'comment' AND local_id = OLD.id;
    DELETE FROM jira_local WHERE kind = 'comment' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_worklog_gone AFTER DELETE ON worklog BEGIN
    UPDATE jira_item SET local_id = 0 WHERE kind = 'worklog' AND local_id = OLD.id;
    DELETE FROM jira_local WHERE kind = 'worklog' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_attachment_gone AFTER DELETE ON attachment BEGIN
    UPDATE jira_item SET local_id = 0 WHERE kind = 'attachment' AND local_id = OLD.id;
    DELETE FROM jira_local WHERE kind = 'attachment' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_issue_link_gone AFTER DELETE ON issue_link BEGIN
    DELETE FROM jira_local WHERE kind = 'link' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_version_gone AFTER DELETE ON version BEGIN
    DELETE FROM jira_local WHERE kind = 'version' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_component_gone AFTER DELETE ON component BEGIN
    DELETE FROM jira_local WHERE kind = 'component' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_sprint_gone AFTER DELETE ON sprint BEGIN
    DELETE FROM jira_local WHERE kind = 'sprint' AND local_id = OLD.id;
END;

CREATE TRIGGER jira_issue_gone AFTER DELETE ON issue BEGIN
    DELETE FROM jira_local WHERE kind = 'issue' AND local_id = OLD.id;
END;

-- Links both sides have.
CREATE TABLE jira_link (
    source_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    type TEXT NOT NULL,
    PRIMARY KEY (source_id, target_id, type)
);

-- What was deleted here and Jira still has (an issue by its key, the others as `kind:id`): an
-- import does not bring it back.
CREATE TABLE jira_deleted (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_key TEXT NOT NULL,
    PRIMARY KEY (project_id, remote_key)
);

-- Deleted along with its project there is nothing to remember: the project is gone by then.
CREATE TRIGGER jira_issue_deleted BEFORE DELETE ON issue
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id AND write_back = 1)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key) SELECT OLD.project_id, remote_key FROM jira_issue WHERE issue_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(synced, '$.local.parent', NULL, '$.remote.parent', NULL)
    WHERE json_extract(synced, '$.local.parent') = OLD.id;
END;

-- Versions and components and what both sides last agreed they were.
CREATE TABLE jira_version (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    version_id INTEGER NOT NULL REFERENCES version (id) ON DELETE CASCADE,
    snapshot TEXT NOT NULL,
    PRIMARY KEY (project_id, remote_id)
);

CREATE TABLE jira_component (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    component_id INTEGER NOT NULL REFERENCES component (id) ON DELETE CASCADE,
    snapshot TEXT NOT NULL,
    PRIMARY KEY (project_id, remote_id)
);

-- Deleted here, a version, component or sprint stays in Jira, and so do the issues in it there:
-- both sides then agree that the issue has none.
CREATE TRIGGER jira_version_deleted BEFORE DELETE ON version
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id AND write_back = 1)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key)
    SELECT project_id, 'version:' || remote_id FROM jira_version WHERE version_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(synced, '$.local.version', NULL, '$.remote.version', NULL)
    WHERE json_extract(synced, '$.local.version') = OLD.id;
END;

CREATE TRIGGER jira_sprint_deleted BEFORE DELETE ON sprint
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id AND write_back = 1)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key)
    SELECT project_id, 'sprint:' || remote_id FROM jira_sprint WHERE sprint_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(synced, '$.local.sprint', NULL, '$.remote.sprint', NULL)
    WHERE json_extract(synced, '$.local.sprint') = OLD.id;
END;

CREATE TRIGGER jira_component_deleted BEFORE DELETE ON component
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id AND write_back = 1)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key)
    SELECT project_id, 'component:' || remote_id FROM jira_component WHERE component_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(
        synced,
        '$.local.components', (SELECT json_group_array(value) FROM json_each(synced, '$.local.components') WHERE value != OLD.id),
        '$.remote.components', (SELECT json_group_array(value) FROM json_each(synced, '$.remote.components') WHERE value != OLD.id)
    )
    WHERE EXISTS (SELECT 1 FROM json_each(synced, '$.local.components') WHERE value = OLD.id);
END;
"#;

const MIGRATIONS: &[&str] = &[
    r#"
-- A project that was imported: where from, how its vocabulary was mapped, and the mark the
-- next import continues from.
CREATE TABLE jira_project (
    project_id INTEGER PRIMARY KEY REFERENCES project (id) ON DELETE CASCADE,
    remote_key TEXT NOT NULL,
    base_url TEXT NOT NULL DEFAULT '',
    cursor TEXT,
    last_import_at TEXT,
    mapping TEXT NOT NULL DEFAULT '{}'
);

-- An imported issue and its original. `fingerprint` is the state the import left; when the
-- issue no longer matches it, somebody has edited it here.
CREATE TABLE jira_issue (
    issue_id INTEGER PRIMARY KEY REFERENCES issue (id) ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    remote_key TEXT NOT NULL,
    self_url TEXT NOT NULL DEFAULT '',
    browse_url TEXT NOT NULL DEFAULT '',
    imported_at TEXT NOT NULL,
    remote_updated TEXT,
    fingerprint TEXT NOT NULL DEFAULT '',
    last_history INTEGER NOT NULL DEFAULT 0,
    history_through TEXT NOT NULL DEFAULT ''
);

CREATE INDEX jira_issue_by_key ON jira_issue (remote_key);

-- Comments and work logs that were imported, so a second import does not add them twice.
CREATE TABLE jira_item (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    remote_id TEXT NOT NULL,
    local_id INTEGER NOT NULL,
    remote_updated TEXT,
    PRIMARY KEY (issue_id, kind, remote_id)
);

CREATE TABLE jira_sprint (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    sprint_id INTEGER NOT NULL REFERENCES sprint (id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, remote_id)
);

-- Who a person of Jira is here.
CREATE TABLE jira_user (
    account TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL DEFAULT ''
);

CREATE TABLE jira_job (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    project_key TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued',
    step TEXT NOT NULL DEFAULT 'waiting',
    total INTEGER,
    processed INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL DEFAULT 0,
    updated INTEGER NOT NULL DEFAULT 0,
    unchanged INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    -- The whole report, with the lists of skipped and failed issues and their reasons.
    report TEXT NOT NULL DEFAULT '{}',
    error TEXT,
    cancel INTEGER NOT NULL DEFAULT 0,
    started_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    finished_at TEXT
);

-- An uploaded CSV export, kept between its preview and its import.
CREATE TABLE jira_upload (
    id INTEGER PRIMARY KEY,
    filename TEXT NOT NULL,
    content TEXT NOT NULL,
    uploaded_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
);
"#,
    r#"
-- What the import last wrote to a comment: a digest of the body. When the comment no longer
-- matches it, somebody has edited it here.
ALTER TABLE jira_item ADD COLUMN body_digest TEXT;
"#,
    r#"
-- What the import last wrote to a sprint (name, goal, state, dates, completion), and the
-- state Jira's sprint had. When the row no longer matches it, the sprint was planned here.
ALTER TABLE jira_sprint ADD COLUMN snapshot TEXT;
"#,
    r#"
-- Issues an import from Jira did not get through whole: skipped, failed, or with comments, work
-- logs, history or a parent missing. The mark goes on past them; the next import reads each again
-- on its own, the one that waited longest since it was last tried first. `remote_updated` is
-- Jira's version of the issue as its fields were stored here, and only then: an issue Jira left
-- alone since is only made whole, never overwritten. `missing` counts how many imports in a row
-- Jira answered that it no longer has the issue; `awaits_parent` says that its parent is (also)
-- what it waits for.
CREATE TABLE jira_pending (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    remote_key TEXT NOT NULL,
    reason TEXT NOT NULL,
    remote_updated TEXT,
    since TEXT NOT NULL,
    tried_at TEXT,
    missing INTEGER NOT NULL DEFAULT 0,
    awaits_parent INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (project_id, remote_key)
);

-- Entries of Jira's changelog made by a push from here. They are history here already; how far
-- the written history goes says nothing of them, as older entries may not have come through yet.
CREATE TABLE jira_pushed_change (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    history_id INTEGER NOT NULL,
    PRIMARY KEY (issue_id, history_id)
);
"#,
    FILE_VERSIONS_SAY_NO_ZONE,
    WRITE_BACK,
    MEND_IMPORTS,
    ORDER,
    PLACEMENT,
    r#"
-- Organizations (TEAM-54): what was here belongs to organization 1. No default, so that a write
-- which forgets the organization cannot land in the first one.
ALTER TABLE jira_job ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE jira_upload ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE jira_user ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE jira_job SET org_id = 1;
UPDATE jira_upload SET org_id = 1;
UPDATE jira_user SET org_id = 1;
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE jira_job SET org_id = 1 WHERE org_id IS NULL;
UPDATE jira_upload SET org_id = 1 WHERE org_id IS NULL;
UPDATE jira_user SET org_id = 1 WHERE org_id IS NULL;
CREATE TRIGGER jira_job_needs_org BEFORE INSERT ON jira_job WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_job needs an organization'); END;
CREATE TRIGGER jira_job_keeps_org BEFORE UPDATE OF org_id ON jira_job WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_job needs an organization'); END;
CREATE TRIGGER jira_upload_needs_org BEFORE INSERT ON jira_upload WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_upload needs an organization'); END;
CREATE TRIGGER jira_upload_keeps_org BEFORE UPDATE OF org_id ON jira_upload WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_upload needs an organization'); END;
CREATE TRIGGER jira_user_needs_org BEFORE INSERT ON jira_user WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_user needs an organization'); END;
CREATE TRIGGER jira_user_keeps_org BEFORE UPDATE OF org_id ON jira_user WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'jira_user needs an organization'); END;
"#,
    r#"
-- Organizations (TEAM-60): a person of Jira is somebody in each organization that imported them,
-- not the same person everywhere. Nothing refers to this table, so it is simply rebuilt; its
-- triggers go with it, and the organization is now required by the column itself.
CREATE TABLE jira_user_by_org (
    org_id INTEGER NOT NULL REFERENCES organization (id),
    account TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (org_id, account)
);
INSERT INTO jira_user_by_org (org_id, account, user_id, name) SELECT org_id, account, user_id, name FROM jira_user;
DROP TABLE jira_user;
ALTER TABLE jira_user_by_org RENAME TO jira_user;
CREATE INDEX jira_user_by_user ON jira_user (user_id);
"#,
    r#"
-- Organizations (TEAM-61): a job knows the project here it imports into by its id. `project_key` is
-- Jira's key, which another organization's project here may share. Empty until the import has found
-- or created the project. A past job gets the project of its own organization with that key, or else
-- the one imported from Jira's project with that key.
ALTER TABLE jira_job ADD COLUMN project_id INTEGER REFERENCES project (id) ON DELETE SET NULL;
UPDATE jira_job SET project_id = coalesce(
    (SELECT p.id FROM project p WHERE p.org_id = jira_job.org_id AND p.key = jira_job.project_key COLLATE NOCASE ORDER BY p.id LIMIT 1),
    (SELECT p.id FROM jira_project j JOIN project p ON p.id = j.project_id
     WHERE p.org_id = jira_job.org_id AND j.remote_key = jira_job.project_key COLLATE NOCASE ORDER BY p.id LIMIT 1)
);
"#,
    WEBHOOKS,
    WEBHOOK_TRIES,
    WEBHOOK_URL,
    DELETIONS_OF_EVERY_TIE,
    FILES_FROM_JIRA,
];

/// Files attached in Jira are brought here (TEAM-87). Until then an import only listed them under
/// the description, with links that may go through Atlassian's API gateway, which no browser opens.
/// Each project with such a list is read whole once, so that the next read brings its issues'
/// files, and replaces the list, whether Jira changed an issue since or not. Public for the tests.
pub const FILES_FROM_JIRA: &str = "
UPDATE jira_project SET cursor = NULL WHERE project_id IN (
    SELECT i.project_id FROM issue i JOIN jira_issue j ON j.issue_id = i.id WHERE i.description LIKE '%## Attachments in Jira%'
);
";

/// Jira's webhooks (TEAM-57). An organization's one dynamic registration, made through its
/// Atlassian connection by a later step, which also refreshes it before Jira lets it run out after
/// 30 days: the site, the ids Jira gave the webhooks, the filter they were registered with, when
/// they run out, who registered them and when, and what went wrong last. Deliveries come to
/// `/hooks/jira/events` (webhook.rs): `webhook_at` is when one last named a project, and
/// `pull_wanted` that the worker reads the project from Jira at its next round.
const WEBHOOKS: &str = "
CREATE TABLE jira_webhook (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    cloud_id TEXT NOT NULL,
    webhook_ids TEXT NOT NULL DEFAULT '[]',
    jql TEXT NOT NULL DEFAULT '',
    expires_at TEXT,
    registered_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    registered_at TEXT NOT NULL,
    error TEXT
);
ALTER TABLE jira_project ADD COLUMN webhook_at TEXT;
ALTER TABLE jira_project ADD COLUMN pull_wanted INTEGER NOT NULL DEFAULT 0;
";

/// When Jira was last asked to register or refresh an organization's webhooks (registration.rs):
/// a failure is tried again an hour after it.
const WEBHOOK_TRIES: &str = "ALTER TABLE jira_webhook ADD COLUMN tried_at TEXT;";

/// Where an organization's webhooks send their deliveries (registration.rs): when the instance's
/// address changes, they are registered again.
const WEBHOOK_URL: &str = "ALTER TABLE jira_webhook ADD COLUMN url TEXT NOT NULL DEFAULT '';";

/// An issue or a sprint deleted here stays deleted when its project is read from Jira, whether the
/// project's changes go to Jira or it only reads Jira, which the worker now does by itself
/// (TEAM-57). Versions and components of a project that only reads Jira are not paired with
/// Jira's, so there is nothing of theirs to remember. The children of a deleted issue are found
/// through an index: the deletion of an organization (TEAM-63) deletes the issues of its tied
/// projects one by one too, and each would otherwise look through every imported issue of the
/// instance while every other organization waits to write.
///
/// Issues of a project that only reads Jira deleted before this, which nothing remembered, are
/// remembered from their `issue.deleted` events: the number here is Jira's, and the key of a
/// `jira.issue` event, which an import announces, is Jira's own. Not one that was made here and
/// never read from Jira, whose number Jira may give to another issue. A sprint's event
/// names only its id here, so a sprint deleted before this may still come back.
const DELETIONS_OF_EVERY_TIE: &str = "
CREATE INDEX jira_issue_by_parent ON jira_issue (json_extract(synced, '$.local.parent')) WHERE json_valid(synced);
DROP TRIGGER jira_issue_deleted;
CREATE TRIGGER jira_issue_deleted BEFORE DELETE ON issue
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key) SELECT OLD.project_id, remote_key FROM jira_issue WHERE issue_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(synced, '$.local.parent', NULL, '$.remote.parent', NULL)
    WHERE json_valid(synced) AND json_extract(synced, '$.local.parent') = OLD.id;
END;
DROP TRIGGER jira_sprint_deleted;
CREATE TRIGGER jira_sprint_deleted BEFORE DELETE ON sprint
WHEN EXISTS (SELECT 1 FROM jira_project WHERE project_id = OLD.project_id)
    AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id)
BEGIN
    INSERT OR IGNORE INTO jira_deleted (project_id, remote_key)
    SELECT project_id, 'sprint:' || remote_id FROM jira_sprint WHERE sprint_id = OLD.id;
    UPDATE jira_issue SET synced = json_set(synced, '$.local.sprint', NULL, '$.remote.sprint', NULL)
    WHERE json_extract(synced, '$.local.sprint') = OLD.id;
END;
INSERT OR IGNORE INTO jira_deleted (project_id, remote_key)
SELECT d.project_id, d.remote_key || '-' || d.number
FROM (
    SELECT j.project_id, j.remote_key, CAST(substr(e.key, instr(e.key, '-') + 1) AS INTEGER) AS number
    FROM jira_project j JOIN (SELECT project_id, json_extract(payload, '$.key') AS key FROM event WHERE kind = 'issue.deleted') e ON e.project_id = j.project_id
    WHERE j.write_back = 0 AND instr(e.key, '-') > 0
) d
WHERE (d.project_id, d.number) NOT IN (
        SELECT project_id, CAST(substr(key, instr(key, '-') + 1) AS INTEGER)
        FROM (SELECT project_id, json_extract(payload, '$.key') AS key FROM event WHERE kind = 'issue.created')
        WHERE project_id IS NOT NULL AND instr(key, '-') > 0
    )
    OR (d.project_id, d.number) IN (
        SELECT project_id, CAST(substr(key, instr(key, '-') + 1) AS INTEGER)
        FROM (SELECT project_id, json_extract(payload, '$.key') AS key FROM event WHERE kind = 'jira.issue')
        WHERE instr(key, '-') > 0
    );
";

impl Module for JiraModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: "jira",
            name: "Jira import",
            description: "Brings projects over from Jira with their issue keys, history, comments, sprints and versions.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        let of_issues = |table: &str| format!("SELECT id FROM {table} WHERE issue_id IN ({ORG_ISSUES})");
        let of_projects = |table: &str| format!("SELECT id FROM {table} WHERE project_id IN ({ORG_PROJECTS})");
        let local = format!(
            "SELECT * FROM jira_local WHERE (kind = 'issue' AND local_id IN ({ORG_ISSUES}))
                OR (kind = 'comment' AND local_id IN ({}))
                OR (kind = 'worklog' AND local_id IN ({}))
                OR (kind = 'attachment' AND local_id IN ({}))
                OR (kind = 'link' AND local_id IN (SELECT id FROM issue_link WHERE source_id IN ({ORG_ISSUES}) OR target_id IN ({ORG_ISSUES})))
                OR (kind = 'version' AND local_id IN ({}))
                OR (kind = 'component' AND local_id IN ({}))
                OR (kind = 'sprint' AND local_id IN ({}))",
            of_issues("comment"),
            of_issues("worklog"),
            of_issues("attachment"),
            of_projects("version"),
            of_projects("component"),
            of_projects("sprint"),
        );

        vec![
            OrgTable::of_projects("jira_project"),
            OrgTable::of_issues("jira_issue"),
            OrgTable::of_issues("jira_item"),
            OrgTable::of_projects("jira_sprint"),
            OrgTable::of_projects("jira_version"),
            OrgTable::of_projects("jira_component"),
            OrgTable::of_projects("jira_creation"),
            OrgTable::of_projects("jira_problem"),
            OrgTable::of_projects("jira_deleted"),
            OrgTable::of_projects("jira_pending"),
            OrgTable::of_issues("jira_dirty"),
            OrgTable::of_issues("jira_conflict"),
            OrgTable::of_issues("jira_pushed_change"),
            OrgTable::rows("jira_link", format!("SELECT * FROM jira_link WHERE source_id IN ({ORG_ISSUES}) AND target_id IN ({ORG_ISSUES})")),
            OrgTable::rows("jira_local", local),
            OrgTable::of_org("jira_user"),
            OrgTable::of_org("jira_job"),
            OrgTable::of_org("jira_upload"),
            OrgTable::of_org("jira_webhook"),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::router())
    }

    /// Deliveries of Jira's webhooks, which wake the pull of the project they name.
    fn hooks(&self) -> Option<Router<App>> {
        Some(webhook::hooks())
    }

    /// An organization is not deleted while an import of it waits or runs, nor asked to be while
    /// changes of one of its projects go to Jira (TEAM-63), which its owners switch off first.
    /// Nothing is deleted in Jira either way.
    fn org_deletion_refused(&self, app: &App, connection: &Connection, org_id: Id) -> ApiResult<()> {
        write_back::org_let_go(app, connection, org_id)
    }

    /// Which account of Jira they are stays known, so that an import goes on finding them rather than
    /// making the person again; the name and address it had from Jira go.
    fn account_deleting(&self, tx: &Tx, person: &User) -> ApiResult<Option<AfterDeletion>> {
        import::forget_name(tx, person)?;

        Ok(None)
    }

    /// The files uploaded for an import, once older than `JIRA_UPLOAD_DAYS`.
    fn clean_up(&self, app: &App, org_id: Option<Id>, now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
        let before = retention::cutoff(now, retention::JIRA_UPLOAD_DAYS);
        let rows = retention::in_batches(app, |tx| {
            Ok(tx.execute(
                "DELETE FROM jira_upload WHERE id IN (
                     SELECT id FROM jira_upload WHERE org_id IS ?1 AND created_at < ?2 ORDER BY id LIMIT ?3)",
                (org_id, &before, retention::BATCH as i64),
            )?)
        })?;

        Ok(vec![Removed::rows("files uploaded from Jira", rows)])
    }

    /// Changes of the projects of an organization that is being deleted go to Jira no more
    /// (TEAM-63): what was left on while the module was switched off, for the instance or the
    /// project, when the deletion was asked for. Its imports, accounts and uploads go with the rest
    /// of its rows.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        let stopped = app.db.write(|tx| {
            Ok(tx.execute("UPDATE jira_project SET write_back = 0 WHERE write_back = 1 AND project_id IN (SELECT id FROM project WHERE org_id = ?1)", [org_id])?)
        })?;

        Ok(vec![Removed::rows("projects sending changes to Jira", stopped as u64)])
    }

    fn key_source(&self) -> Option<&dyn KeySource> {
        Some(&create::JiraKeys)
    }

    /// Nothing is deleted in Jira. While the project is being read from there or sent, it stays.
    fn project_deleting(&self, tx: &Tx, project_id: Id) -> ApiResult<()> {
        write_back::let_go(tx, project_id)
    }

    /// Says where to look for what is to be sent; the sending is the worker's.
    fn on_event(&self, app: &App, event: &Event) {
        if let Err(error) = write_back::heard(app, event) {
            tracing::error!("a change was not noted for Jira: {}", error.message);
        }
    }

    /// An import runs on a thread of the process that started it; one that was running when
    /// the server stopped is over.
    fn start(&self, app: &App) {
        match app.db.write(|tx| jobs::fail_interrupted(tx)) {
            Ok(0) => {}
            Ok(count) => tracing::warn!("{count} Jira import(s) were interrupted by the restart"),
            Err(error) => tracing::error!("could not look for interrupted Jira imports: {}", error.message),
        }

        write_back::start(app);
        registration::start(app);
    }

    /// The organization's webhooks go from Jira while the connection still works.
    fn atlassian_disconnecting(&self, app: &App, org_id: Id) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(registration::disconnecting(app, org_id)))
    }

    fn issue_presentation(&self) -> &dyn hub_app::module::IssuePresentation {
        self
    }
}

impl hub_app::module::IssuePresentation for JiraModule {
    /// "Imported from Jira", with the way back to the original.
    fn issue_panel(&self, _app: &App, connection: &Connection, issue: &IssueRow, _viewer: &AuthUser) -> ApiResult<Option<serde_json::Value>> {
        let panel = query_one(
            connection,
            "SELECT remote_key, browse_url, imported_at, remote_updated FROM jira_issue WHERE issue_id = ?1",
            [issue.id],
            |row| {
                let url: String = row.get(1)?;

                Ok(JiraIssuePanel {
                    key: row.get(0)?,
                    url: Some(url).filter(|url| !url.is_empty()),
                    imported_at: row.get(2)?,
                    remote_updated: row.get(3)?,
                })
            },
        )?;

        Ok(panel.map(serde_json::to_value).transpose()?)
    }
}
