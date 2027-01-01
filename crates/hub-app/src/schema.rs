//! Core tables. Migrations only ever get appended to.

pub const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE user (
    id INTEGER PRIMARY KEY,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name TEXT NOT NULL,
    password_hash TEXT,
    role TEXT NOT NULL DEFAULT 'member',
    active INTEGER NOT NULL DEFAULT 1,
    color TEXT NOT NULL,
    github_login TEXT COLLATE NOCASE,
    created_at TEXT NOT NULL
);

CREATE TABLE session (
    id TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    csrf TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE TABLE api_token (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT
);

CREATE TABLE project (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    lead_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    issue_seq INTEGER NOT NULL DEFAULT 0,
    board_mode TEXT NOT NULL DEFAULT 'scrum',
    strict_workflow INTEGER NOT NULL DEFAULT 0,
    is_private INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE TABLE project_member (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    PRIMARY KEY (project_id, user_id)
);

CREATE TABLE issue_type (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    level TEXT NOT NULL,
    icon TEXT NOT NULL,
    position INTEGER NOT NULL,
    UNIQUE (project_id, name)
);

CREATE TABLE status (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    category TEXT NOT NULL,
    position INTEGER NOT NULL,
    on_board INTEGER NOT NULL DEFAULT 1,
    wip_limit INTEGER,
    UNIQUE (project_id, name)
);

CREATE TABLE transition (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    from_status_id INTEGER REFERENCES status (id) ON DELETE CASCADE,
    to_status_id INTEGER NOT NULL REFERENCES status (id) ON DELETE CASCADE,
    name TEXT NOT NULL DEFAULT ''
);

CREATE TABLE component (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    lead_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    UNIQUE (project_id, name)
);

CREATE TABLE version (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    start_date TEXT,
    release_date TEXT,
    released INTEGER NOT NULL DEFAULT 0,
    released_at TEXT,
    archived INTEGER NOT NULL DEFAULT 0,
    UNIQUE (project_id, name)
);

CREATE TABLE sprint (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    goal TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'future',
    start_date TEXT,
    end_date TEXT,
    completed_at TEXT,
    position INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE issue (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    key TEXT NOT NULL UNIQUE,
    type_id INTEGER NOT NULL REFERENCES issue_type (id),
    status_id INTEGER NOT NULL REFERENCES status (id),
    priority INTEGER NOT NULL DEFAULT 3,
    summary TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    assignee_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    reporter_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    parent_id INTEGER REFERENCES issue (id) ON DELETE SET NULL,
    sprint_id INTEGER REFERENCES sprint (id) ON DELETE SET NULL,
    version_id INTEGER REFERENCES version (id) ON DELETE SET NULL,
    points REAL,
    due_date TEXT,
    estimate_minutes INTEGER,
    rank TEXT NOT NULL,
    status_since TEXT NOT NULL,
    resolved_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (project_id, number)
);

CREATE INDEX issue_by_status ON issue (project_id, status_id);
CREATE INDEX issue_by_sprint ON issue (sprint_id);
CREATE INDEX issue_by_assignee ON issue (assignee_id);
CREATE INDEX issue_by_parent ON issue (parent_id);
CREATE INDEX issue_by_version ON issue (version_id);
CREATE INDEX issue_by_updated ON issue (updated_at);

CREATE TABLE issue_label (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    label TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY (issue_id, label)
);

CREATE TABLE issue_component (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    component_id INTEGER NOT NULL REFERENCES component (id) ON DELETE CASCADE,
    PRIMARY KEY (issue_id, component_id)
);

CREATE TABLE issue_link (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    type TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (source_id, target_id, type)
);

CREATE TABLE comment (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    author_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    author_label TEXT,
    body TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX comment_by_issue ON comment (issue_id);

CREATE TABLE attachment (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    mime TEXT NOT NULL,
    size INTEGER NOT NULL,
    path TEXT NOT NULL,
    uploader_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE watcher (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    PRIMARY KEY (issue_id, user_id)
);

CREATE TABLE change (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    actor_label TEXT,
    field TEXT NOT NULL,
    old_value TEXT,
    new_value TEXT,
    old_ref TEXT,
    new_ref TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX change_by_issue ON change (issue_id);
CREATE INDEX change_by_field ON change (field, created_at);

CREATE TABLE worklog (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    user_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    minutes INTEGER NOT NULL,
    started_at TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT ''
);

CREATE TABLE filter (
    id INTEGER PRIMARY KEY,
    owner_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    query TEXT NOT NULL,
    shared INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE TABLE notification (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    text TEXT NOT NULL,
    created_at TEXT NOT NULL,
    read_at TEXT
);

CREATE INDEX notification_by_user ON notification (user_id, read_at);

-- Append-only journal of everything that happened; modules and the live stream read it.
CREATE TABLE event (
    id INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    actor_id INTEGER,
    actor_label TEXT,
    kind TEXT NOT NULL,
    project_id INTEGER,
    issue_id INTEGER,
    payload TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX event_by_project ON event (project_id, id);
CREATE INDEX event_by_issue ON event (issue_id, id);

-- Edges between things of any kind (issue, page, pull request, ...), so a new kind of
-- relation never needs a new table.
CREATE TABLE link (
    id INTEGER PRIMARY KEY,
    from_kind TEXT NOT NULL,
    from_id TEXT NOT NULL,
    to_kind TEXT NOT NULL,
    to_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (from_kind, from_id, to_kind, to_id, relation)
);

CREATE INDEX link_by_target ON link (to_kind, to_id);

CREATE TABLE setting (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE secret (
    name TEXT PRIMARY KEY,
    nonce BLOB NOT NULL,
    sealed BLOB NOT NULL,
    hint TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE VIRTUAL TABLE issue_fts USING fts5 (key, summary, description, comments, tokenize = 'unicode61');
"#,
    r#"
-- Modules switched off in one project. No row means the module is on there, so a new
-- module or a new project needs nothing here.
CREATE TABLE project_module_off (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    module_id TEXT NOT NULL,
    PRIMARY KEY (project_id, module_id)
) WITHOUT ROWID;
"#,
    r#"
-- Recurring work of a project (docs/schedule.md). What a task does is its kind's business,
-- and the kind belongs to a module: `config` is whatever that kind's form holds.
CREATE TABLE scheduled_task (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    config TEXT NOT NULL DEFAULT '{}',
    slot TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    run_as INTEGER NOT NULL REFERENCES user (id),
    state TEXT NOT NULL DEFAULT 'idle',
    last_started_at TEXT,
    last_finished_at TEXT,
    last_error TEXT,
    -- What the module said when it started work that is still going on.
    progress TEXT,
    -- The last attempt that worked; a failure leaves these three alone.
    result_at TEXT,
    result_summary TEXT,
    result_link TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX scheduled_task_by_project ON scheduled_task (project_id, id);

-- The day, in the schedule's time zone, a project's slot last ran for. A slot is due when
-- its time has passed today and this is not today yet.
CREATE TABLE schedule_slot_run (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    slot TEXT NOT NULL,
    ran_for TEXT NOT NULL,
    ran_at TEXT NOT NULL,
    PRIMARY KEY (project_id, slot)
) WITHOUT ROWID;
"#,
    r#"
-- A desktop app asking to act as a person (docs/desktop-pairing.md). The app holds the
-- secret, the person sees the code; a row lives ten minutes at most and is gone once the
-- app has its token. `user_id` is who said yes, and is empty until somebody has.
CREATE TABLE desktop_pairing (
    id TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    secret_hash TEXT NOT NULL,
    name TEXT NOT NULL,
    runner_id TEXT NOT NULL DEFAULT '',
    user_id INTEGER REFERENCES user (id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
"#,
    r#"
-- An invitation somebody has not answered yet: one for each account. Of the link only the
-- digest is kept. `email` becomes the account's once its owner has come in through it.
CREATE TABLE invitation (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    invited_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    sent_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
"#,
    r#"
-- A kanban project with a backlog: its board shows only what was put on it (`issue.on_board`),
-- whatever the status, and everything else waits in the backlog.
ALTER TABLE project ADD COLUMN kanban_backlog INTEGER NOT NULL DEFAULT 0;
ALTER TABLE issue ADD COLUMN on_board INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- A link can also set a new password for an account somebody already uses (`password`),
-- which an administrator sends instead of typing a password for them.
ALTER TABLE invitation ADD COLUMN kind TEXT NOT NULL DEFAULT 'invite';
-- Where a desktop app asked from, so one address cannot fill every place in the queue.
ALTER TABLE desktop_pairing ADD COLUMN client_ip TEXT;
"#,
    r#"
-- A status where merged work waits for review or QA: drift does not call an issue in it
-- "merged, not done" (TEAM-23). Existing statuses are guessed from their names, roughly as
-- `workflow::looks_like_review` guesses a new one.
ALTER TABLE status ADD COLUMN review_after_merge INTEGER NOT NULL DEFAULT 0;
UPDATE status SET review_after_merge = 1
WHERE category = 'in_progress'
  AND (name LIKE '%review%' OR name LIKE '%sprawdz%' OR name LIKE '%weryfik%' OR name LIKE '%test%'
       OR name LIKE '%akcept%' OR name LIKE '%odbi%r%' OR name LIKE '%verif%' OR name LIKE '%approv%'
       OR name = 'QA' OR name LIKE 'QA %' OR name LIKE '% QA' OR name LIKE '% QA %' OR name LIKE '%UAT%');
"#,
    r#"
-- How the branch for an issue of the project is named (TEAM-67); empty is the default pattern.
ALTER TABLE project ADD COLUMN branch_pattern TEXT NOT NULL DEFAULT '';
"#,
    r#"
-- Mail about issues (TEAM-69). The language a person reads ('' until their browser says), how
-- they want each kind of news (a missing row is the default, `now`), and the queue the sender
-- works through. A queued mail keeps the news, not words: it is written when it goes out, in
-- the language the person has then, and only if they may still read the issue.
ALTER TABLE user ADD COLUMN language TEXT NOT NULL DEFAULT '';
CREATE TABLE mail_preference (
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    delivery TEXT NOT NULL,
    PRIMARY KEY (user_id, kind)
);
CREATE TABLE mail_outbox (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    excerpt TEXT NOT NULL DEFAULT '',
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    sent_at TEXT,
    given_up_at TEXT,
    error TEXT
);
CREATE INDEX mail_outbox_due ON mail_outbox (next_attempt_at) WHERE sent_at IS NULL AND given_up_at IS NULL;
"#,
    r#"
-- Addresses no notification mail goes to (TEAM-70): Resend said a mail to them bounced for
-- good, or that its reader called it spam. An administrator can lift one.
CREATE TABLE mail_suppression (
    email TEXT PRIMARY KEY COLLATE NOCASE,
    reason TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    at TEXT NOT NULL
);
"#,
    r#"
-- News about issues a person watches comes in one mail per issue for a few minutes' changes
-- (TEAM-70): the first row of such a group, when it is first tried, takes the others in
-- (`batch_id` = its id), and they go and fail together from then on.
ALTER TABLE mail_outbox ADD COLUMN batch_id INTEGER;
"#,
    r#"
-- The daily summary (TEAM-70): when each person's last went out, and when one was last tried
-- and failed, so that a failing one waits before it is tried again.
CREATE TABLE mail_digest (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    sent_at TEXT,
    tried_at TEXT,
    error TEXT
);
"#,
    r#"
-- Organizations (TEAM-54): each company sees only its own. Everything there is so far belongs
-- to organization 1, and everybody is its member; administrators of the instance are its owners.
-- `org_id` has no default: a write that forgets the organization must fail, not land in the
-- first one (the triggers come in a migration of their own).
CREATE TABLE organization (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    join_code TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
);
CREATE TABLE org_member (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    role TEXT NOT NULL DEFAULT 'member',
    active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    PRIMARY KEY (org_id, user_id)
);
CREATE INDEX org_member_by_user ON org_member (user_id);
-- Somebody asking to join with an organization's code; it gives no access until an owner says yes.
CREATE TABLE org_join_request (
    id INTEGER PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    decided_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    decided_at TEXT,
    decision TEXT
);
CREATE TABLE org_setting (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (org_id, key)
);
CREATE TABLE org_secret (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (org_id, key)
);

INSERT INTO organization (id, name, join_code, created_at)
VALUES (1, 'team-hub', lower(hex(randomblob(16))), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
INSERT INTO org_member (org_id, user_id, role, active, created_at)
SELECT 1, id, CASE WHEN role = 'admin' THEN 'owner' ELSE 'member' END, 1, created_at FROM user;

ALTER TABLE project ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE filter ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE notification ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE event ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE session ADD COLUMN org_id INTEGER REFERENCES organization (id);
ALTER TABLE api_token ADD COLUMN org_id INTEGER REFERENCES organization (id);
-- Empty until somebody says yes: the organization of the session that did.
ALTER TABLE desktop_pairing ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE project SET org_id = 1;
UPDATE filter SET org_id = 1;
UPDATE notification SET org_id = 1;
UPDATE event SET org_id = 1;
UPDATE session SET org_id = 1;
UPDATE api_token SET org_id = 1;
UPDATE desktop_pairing SET org_id = 1 WHERE user_id IS NOT NULL;
CREATE INDEX project_by_org ON project (org_id);
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE project SET org_id = 1 WHERE org_id IS NULL;
UPDATE filter SET org_id = 1 WHERE org_id IS NULL;
UPDATE notification SET org_id = 1 WHERE org_id IS NULL;
UPDATE event SET org_id = 1 WHERE org_id IS NULL;
UPDATE session SET org_id = 1 WHERE org_id IS NULL;
UPDATE api_token SET org_id = 1 WHERE org_id IS NULL;
CREATE TRIGGER project_needs_org BEFORE INSERT ON project WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'project needs an organization'); END;
CREATE TRIGGER project_keeps_org BEFORE UPDATE OF org_id ON project WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'project needs an organization'); END;
CREATE TRIGGER filter_needs_org BEFORE INSERT ON filter WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'filter needs an organization'); END;
CREATE TRIGGER filter_keeps_org BEFORE UPDATE OF org_id ON filter WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'filter needs an organization'); END;
CREATE TRIGGER notification_needs_org BEFORE INSERT ON notification WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'notification needs an organization'); END;
CREATE TRIGGER notification_keeps_org BEFORE UPDATE OF org_id ON notification WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'notification needs an organization'); END;
CREATE TRIGGER event_needs_org BEFORE INSERT ON event WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'event needs an organization'); END;
CREATE TRIGGER event_keeps_org BEFORE UPDATE OF org_id ON event WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'event needs an organization'); END;
CREATE TRIGGER session_needs_org BEFORE INSERT ON session WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'session needs an organization'); END;
CREATE TRIGGER session_keeps_org BEFORE UPDATE OF org_id ON session WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'session needs an organization'); END;
CREATE TRIGGER api_token_needs_org BEFORE INSERT ON api_token WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'api_token needs an organization'); END;
CREATE TRIGGER api_token_keeps_org BEFORE UPDATE OF org_id ON api_token WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'api_token needs an organization'); END;
UPDATE desktop_pairing SET org_id = 1 WHERE org_id IS NULL AND user_id IS NOT NULL;
CREATE TRIGGER desktop_pairing_needs_org BEFORE INSERT ON desktop_pairing WHEN NEW.user_id IS NOT NULL AND NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'desktop_pairing needs an organization'); END;
CREATE TRIGGER desktop_pairing_keeps_org BEFORE UPDATE OF user_id, org_id ON desktop_pairing WHEN NEW.user_id IS NOT NULL AND NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'desktop_pairing needs an organization'); END;
-- Every account belongs to an organization, or it cannot sign in.
INSERT INTO org_member (org_id, user_id, role, active, created_at)
SELECT 1, id, CASE WHEN role = 'admin' THEN 'owner' ELSE 'member' END, 1, created_at FROM user
WHERE id NOT IN (SELECT user_id FROM org_member);
"#,
    r#"
-- Settings of each organization (TEAM-55). A token is sealed with the instance key, like one in
-- `secret`; the table was empty until now.
DROP TABLE org_secret;
CREATE TABLE org_secret (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    nonce BLOB NOT NULL,
    sealed BLOB NOT NULL,
    hint TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (org_id, name)
);
-- What the instance had set becomes the setting of organization 1. The rows stay where they were,
-- so that a rollback to the previous version still finds its AI, Jira and Confluence connections.
INSERT INTO org_setting (org_id, key, value)
SELECT 1, key, value FROM setting
WHERE key IN ('agents:api_url', 'agents:default_model', 'agents:server_kinds', 'agents:monthly_cap_usd',
              'jira:base_url', 'jira:email', 'confluence:base_url', 'confluence:email', 'schedule');
INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at)
SELECT 1, name, nonce, sealed, hint, updated_at FROM secret
WHERE name IN ('agents.api_key', 'jira.token', 'confluence.token');
"#,
    r#"
-- foreign_keys: off
-- Keys are unique within an organization (TEAM-61): two companies can each have project WEB and
-- issue WEB-1. SQLite cannot change a table's constraints, so `project` and `issue` are made again
-- and their rows copied with their ids: whatever points to them points to the same rows. Their
-- indexes and triggers, the modules' among them, come back by themselves (`Db::migrate`). A
-- project's organization becomes NOT NULL, in place of the trigger `project_needs_org`.
CREATE TABLE project_next (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    lead_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    issue_seq INTEGER NOT NULL DEFAULT 0,
    board_mode TEXT NOT NULL DEFAULT 'scrum',
    strict_workflow INTEGER NOT NULL DEFAULT 0,
    is_private INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    kanban_backlog INTEGER NOT NULL DEFAULT 0,
    branch_pattern TEXT NOT NULL DEFAULT '',
    org_id INTEGER NOT NULL REFERENCES organization (id),
    UNIQUE (org_id, key)
);
INSERT INTO project_next (id, key, name, description, lead_id, issue_seq, board_mode, strict_workflow, is_private, archived, created_at,
                          kanban_backlog, branch_pattern, org_id)
SELECT id, key, name, description, lead_id, issue_seq, board_mode, strict_workflow, is_private, archived, created_at,
       kanban_backlog, branch_pattern, org_id
FROM project;
DROP TABLE project;
ALTER TABLE project_next RENAME TO project;

-- An issue's key is its project's key and its number, so `UNIQUE (project_id, number)` keeps it
-- unique within the organization.
CREATE TABLE issue_next (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,
    type_id INTEGER NOT NULL REFERENCES issue_type (id),
    status_id INTEGER NOT NULL REFERENCES status (id),
    priority INTEGER NOT NULL DEFAULT 3,
    summary TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    assignee_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    reporter_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    parent_id INTEGER REFERENCES issue (id) ON DELETE SET NULL,
    sprint_id INTEGER REFERENCES sprint (id) ON DELETE SET NULL,
    version_id INTEGER REFERENCES version (id) ON DELETE SET NULL,
    points REAL,
    due_date TEXT,
    estimate_minutes INTEGER,
    rank TEXT NOT NULL,
    status_since TEXT NOT NULL,
    resolved_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    on_board INTEGER NOT NULL DEFAULT 0,
    UNIQUE (project_id, number)
);
INSERT INTO issue_next (id, project_id, number, key, type_id, status_id, priority, summary, description, assignee_id, reporter_id,
                        parent_id, sprint_id, version_id, points, due_date, estimate_minutes, rank, status_since, resolved_at,
                        created_at, updated_at, on_board)
SELECT id, project_id, number, key, type_id, status_id, priority, summary, description, assignee_id, reporter_id,
       parent_id, sprint_id, version_id, points, due_date, estimate_minutes, rank, status_since, resolved_at,
       created_at, updated_at, on_board
FROM issue;
DROP TABLE issue;
ALTER TABLE issue_next RENAME TO issue;
-- indexes and triggers come back here
DROP TRIGGER project_needs_org;
-- Lookups by key compare with COLLATE NOCASE, so that they use this index.
CREATE INDEX issue_by_key ON issue (key COLLATE NOCASE);
"#,
    r#"
-- Owners run an organization, not the instance's administrators (TEAM-62). Until now every
-- check read `user.role` and `user.active`; from now on an organization's powers read
-- `org_member.role` and `org_member.active`. TEAM-54 copied the roles into `org_member` once,
-- and nothing has kept them in step since: whoever was promoted, demoted, deactivated or
-- reactivated afterwards would silently gain or lose powers with this version. So the
-- memberships of organization 1, the only one there was, are set from the account once more:
-- its owners are the instance's administrators, and a deactivated account is an inactive member.
UPDATE org_member
SET role = CASE WHEN (SELECT u.role FROM user u WHERE u.id = org_member.user_id) = 'admin' THEN 'owner' ELSE 'member' END,
    active = (SELECT u.active FROM user u WHERE u.id = org_member.user_id)
WHERE org_id = 1;
"#,
    r#"
-- Whether somebody is active belongs to their membership, each organization's own (TEAM-62):
-- an owner switches a person off in one organization, and the person stays in their others.
-- Until now switching off wrote the account too (`user.active`), and version 18 copied that into
-- organization 1's memberships. An account switched off that way is switched off in every
-- organization it is in, and the account itself is active again: from now on only the memberships
-- say who may come in, so reactivating a membership lets the person in. Nobody gains anything:
-- a session and an API token need an active membership.
UPDATE org_member SET active = 0 WHERE user_id IN (SELECT id FROM user WHERE active = 0);
UPDATE user SET active = 1 WHERE active = 0;
"#,
    r#"
-- Who has left an organization, or was removed from it (TEAM-62). Their account stays, and the
-- organization's issues, comments, changes, work logs and files still name them: the pages show
-- them as former members, with their name and colour, and offer them for nothing. Kept here
-- rather than searched for in all of those on every load. Somebody who comes back is a member
-- again, and no longer shown as a former one.
CREATE TABLE org_former_member (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    left_at TEXT NOT NULL,
    PRIMARY KEY (org_id, user_id)
);
"#,
    r#"
-- Invitations belong to an organization (TEAM-62), so that two companies can each invite the
-- same person, and each sees only its own. A link to set a new password belongs to no
-- organization: it is about the account, so it gets a table of its own, one link for each
-- account. `org_id` there is only who sent it, so that an organization's owners see and withdraw
-- the links they sent; one made on the command line has none. Nothing points to `invitation`, so
-- it is made again with the key (org_id, user_id) and its rows copied, digests and all: every link
-- that went out keeps working.
CREATE TABLE password_link (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    sent_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    org_id INTEGER REFERENCES organization (id) ON DELETE SET NULL,
    sent_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
INSERT INTO password_link (user_id, token_hash, email, sent_by, org_id, sent_at, expires_at)
SELECT i.user_id, i.token_hash, i.email, i.invited_by,
       CASE WHEN i.invited_by IS NULL THEN NULL ELSE
           (SELECT min(m.org_id) FROM org_member m WHERE m.user_id = i.user_id
              AND m.org_id IN (SELECT s.org_id FROM org_member s WHERE s.user_id = i.invited_by)) END,
       i.sent_at, i.expires_at
FROM invitation i WHERE i.kind = 'password';

-- `name` is what the owner typed for an address, shown to the organization instead of the
-- account's own name, and `role` what the person becomes in it on accepting. Until now only an
-- organization that had the person to itself invited them, so the one they are a member of sent
-- an invitation; failing that the sender's, failing that organization 1.
CREATE TABLE invitation_next (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'member',
    invited_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    sent_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (org_id, user_id)
);
INSERT INTO invitation_next (org_id, user_id, token_hash, email, role, invited_by, sent_at, expires_at)
SELECT o.org_id, i.user_id, i.token_hash, i.email,
       COALESCE((SELECT m.role FROM org_member m WHERE m.org_id = o.org_id AND m.user_id = i.user_id), 'member'),
       i.invited_by, i.sent_at, i.expires_at
FROM invitation i
JOIN (SELECT i2.user_id,
             COALESCE((SELECT min(m.org_id) FROM org_member m WHERE m.user_id = i2.user_id),
                      (SELECT min(m.org_id) FROM org_member m WHERE m.user_id = i2.invited_by),
                      1) AS org_id
      FROM invitation i2) o ON o.user_id = i.user_id
WHERE i.kind != 'password';
DROP TABLE invitation;
ALTER TABLE invitation_next RENAME TO invitation;
CREATE INDEX invitation_by_user ON invitation (user_id);
"#,
    r#"
-- Whether whoever holds the account has shown they read the mail of its address: they set its
-- password through a link sent there, or accepted an invitation with one. A change of address
-- clears it. An address an owner typed, or somebody registered or wrote into their profile, proves
-- nothing, so only an account with this set accepts an invitation without its link (TEAM-62):
-- otherwise whoever made an account for somebody else's address would answer what is sent there.
ALTER TABLE user ADD COLUMN email_proven INTEGER NOT NULL DEFAULT 0;
-- Whether the link of an invitation went out by mail. Without e-mail an owner hands one over
-- themselves, to somebody whose account is blank (`invitations::is_blank`): answering it sets
-- a password but proves no address. Every invitation before this one was mailed.
ALTER TABLE invitation ADD COLUMN mailed INTEGER NOT NULL DEFAULT 1;
"#,
    r#"
-- Asking to join an organization with its code (TEAM-62). `asked_from` is the organization the
-- person acted in when they asked: the answer is told there, where they see it. At most one
-- request of a person to an organization waits at a time.
ALTER TABLE org_join_request ADD COLUMN asked_from INTEGER REFERENCES organization (id) ON DELETE SET NULL;
CREATE UNIQUE INDEX org_join_request_waiting ON org_join_request (org_id, user_id) WHERE decision IS NULL;
CREATE INDEX org_join_request_by_user ON org_join_request (user_id);

-- The mail queue carries news that is about no issue: a request to join, to the organization's
-- owners, and the answer, to whoever asked. SQLite cannot drop the NOT NULL of `issue_id`, so
-- the table is made again and its rows copied with their ids; nothing points to it.
-- Rolling back: the previous version reads `issue_id` as never empty, and a row about a request
-- among its due ones stops all its mail. Before starting it, give such rows up:
--   UPDATE mail_outbox SET given_up_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), error = 'rolled back'
--   WHERE issue_id IS NULL AND sent_at IS NULL AND given_up_at IS NULL;
CREATE TABLE mail_outbox_next (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    excerpt TEXT NOT NULL DEFAULT '',
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    sent_at TEXT,
    given_up_at TEXT,
    error TEXT,
    batch_id INTEGER,
    request_id INTEGER REFERENCES org_join_request (id) ON DELETE CASCADE,
    CHECK (issue_id IS NOT NULL OR request_id IS NOT NULL)
);
INSERT INTO mail_outbox_next (id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at,
                              given_up_at, error, batch_id)
SELECT id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at, given_up_at, error, batch_id
FROM mail_outbox;
DROP TABLE mail_outbox;
ALTER TABLE mail_outbox_next RENAME TO mail_outbox;
CREATE INDEX mail_outbox_due ON mail_outbox (next_attempt_at) WHERE sent_at IS NULL AND given_up_at IS NULL;
"#,
    r#"
-- The examples a project started from a template holds (TEAM-65): its sample issues, sprints and
-- versions, `kind` saying which table `item_id` is in. "Remove examples" deletes these and nothing
-- else, so the tables of issues, sprints and versions are left as they are. A row goes with its
-- project and with the item it names: SQLite gives the id of a deleted row to the next one, and an
-- issue somebody writes later must never count as an example.
CREATE TABLE project_example (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    item_id INTEGER NOT NULL,
    PRIMARY KEY (project_id, kind, item_id)
);
CREATE TRIGGER project_example_issue_gone AFTER DELETE ON issue BEGIN
    DELETE FROM project_example WHERE project_id = OLD.project_id AND kind = 'issue' AND item_id = OLD.id;
END;
CREATE TRIGGER project_example_sprint_gone AFTER DELETE ON sprint BEGIN
    DELETE FROM project_example WHERE project_id = OLD.project_id AND kind = 'sprint' AND item_id = OLD.id;
END;
CREATE TRIGGER project_example_version_gone AFTER DELETE ON version BEGIN
    DELETE FROM project_example WHERE project_id = OLD.project_id AND kind = 'version' AND item_id = OLD.id;
END;
"#,
    r#"
-- An organization's connection to Atlassian Cloud through the instance's OAuth app (TEAM-56): one
-- site, for Jira and Confluence together. Its tokens are sealed in `org_secret`
-- (`atlassian.access_token`, `atlassian.refresh_token`); this row says what they reach, until
-- when the access token works, and who granted them. `state` is `choosing` while an owner picks
-- one of several sites (`sites`, as Atlassian listed them), `connected`, or `broken` once
-- Atlassian refused to renew the access: `problem` is then a code (`refused`, `expired`) and
-- `problem_detail` what Atlassian said, and the tokens are gone.
CREATE TABLE atlassian_connection (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    cloud_id TEXT,
    site_url TEXT,
    site_name TEXT,
    sites TEXT NOT NULL DEFAULT '[]',
    scopes TEXT NOT NULL DEFAULT '',
    expires_at TEXT,
    connected_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    connected_at TEXT NOT NULL,
    refreshed_at TEXT,
    problem TEXT,
    problem_detail TEXT,
    problem_at TEXT
);
-- A trip to Atlassian and back that connects an organization. Only the digest of the value handed
-- to Atlassian is kept. It counts once, for the owner who started it, from the same browser
-- session (`session_hash`), while that session still acts in the same organization, for 15
-- minutes; older ones are pruned when a new one starts.
CREATE TABLE atlassian_oauth_state (
    state_hash TEXT PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    session_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    r#"
-- The cleanup of old notifications (TEAM-63) looks for an organization's read ones by when they
-- were read, and its unread ones by when they came.
CREATE INDEX notification_by_org ON notification (org_id, read_at, created_at);
"#,
    r#"
-- A new account belongs to no organization until it founds one or an owner lets it in (TEAM-64).
-- Its session acts in none: `org_id` is empty, and such a session reaches only the bootstrap,
-- signing out, its own profile and the way into an organization (`auth::Account`). Every other
-- route joins the membership of the session's organization, so it finds no caller there.
-- Rolling back: the previous version finds no such session, so whoever holds one is signed out,
-- and it lets no account in no organization sign in (`CAN_SIGN_IN`) nor register again with its
-- address: newcomers are locked out until this version is back. Their accounts, requests to join
-- and founded organizations stay, and work again then; nothing needs undoing.
DROP TRIGGER session_needs_org;
DROP TRIGGER session_keeps_org;
-- Who founded an organization through the application; one account founds one at most. The
-- first organization came with the instance and has nobody here.
ALTER TABLE organization ADD COLUMN founded_by INTEGER REFERENCES user (id) ON DELETE SET NULL;
CREATE UNIQUE INDEX organization_founded_by ON organization (founded_by) WHERE founded_by IS NOT NULL;
-- A link mailed to an account's address to confirm that whoever holds the account reads its mail
-- (`user.email_proven`), one for each account. It is for the address it went to: once the account
-- has another, the link goes.
CREATE TABLE address_link (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    sent_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
"#,
    r#"
-- What each organization's attachments take on disk, and its storage quota (TEAM-63).
-- `attachment_bytes` is a running total that triggers keep on every attachment, however the row
-- comes or goes: an upload, a deletion, an issue or project deleted with everything in it. A module
-- that keeps files keeps a total of its own (the e2e module's `e2e_storage`); what counts against
-- the quota is their sum (`services::storage`), which also counts them again from the rows.
-- `quota_bytes` is NULL for the instance's default.
--
-- The attachment keeps its organization in `org_id`, filled in when it is written: by the time it
-- goes with its issue and project (`ON DELETE CASCADE`), those are gone and could no longer say
-- whose it was.
CREATE TABLE org_storage (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    attachment_bytes INTEGER NOT NULL DEFAULT 0,
    quota_bytes INTEGER
);
ALTER TABLE attachment ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE attachment SET org_id = (SELECT p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = attachment.issue_id);
INSERT INTO org_storage (org_id, attachment_bytes)
SELECT org_id, sum(size) FROM attachment WHERE org_id IN (SELECT id FROM organization) GROUP BY org_id;
CREATE TRIGGER attachment_counted AFTER INSERT ON attachment BEGIN
    UPDATE attachment SET org_id = (SELECT p.org_id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.id = NEW.issue_id)
    WHERE id = NEW.id AND org_id IS NULL;
    INSERT OR IGNORE INTO org_storage (org_id) SELECT org_id FROM attachment WHERE id = NEW.id AND org_id IS NOT NULL;
    UPDATE org_storage SET attachment_bytes = attachment_bytes + NEW.size WHERE org_id = (SELECT org_id FROM attachment WHERE id = NEW.id);
END;
CREATE TRIGGER attachment_uncounted AFTER DELETE ON attachment WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE org_storage SET attachment_bytes = max(0, attachment_bytes - OLD.size) WHERE org_id = OLD.org_id;
END;
-- Filling in `org_id` above starts from NULL and counts nothing here: the insert counted it.
CREATE TRIGGER attachment_recounted AFTER UPDATE OF size, org_id ON attachment WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE org_storage SET attachment_bytes = max(0, attachment_bytes - OLD.size) WHERE org_id = OLD.org_id;
    INSERT OR IGNORE INTO org_storage (org_id) SELECT NEW.org_id WHERE NEW.org_id IS NOT NULL;
    UPDATE org_storage SET attachment_bytes = attachment_bytes + NEW.size WHERE org_id = NEW.org_id;
END;
"#,
    r#"
-- The audit log of each organization (TEAM-63): who changed its people, settings, keys,
-- connections and projects, and when, written in the transaction of the change itself. Rows are
-- only ever added; the cleanup removes them a year later (`services::retention`), and they go with
-- their organization. Whoever acted, and what it was done to, are kept as ids with their names as
-- they were, not as foreign keys: the log outlives deleted projects and accounts. A key is named,
-- never its value nor its hint.
CREATE TABLE org_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    at TEXT NOT NULL,
    actor_id INTEGER,
    actor_name TEXT,
    actor_label TEXT,
    kind TEXT NOT NULL,
    target_type TEXT NOT NULL DEFAULT '',
    target_id INTEGER,
    target_label TEXT NOT NULL DEFAULT '',
    project TEXT,
    detail TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX org_audit_by_org ON org_audit (org_id, id);
CREATE INDEX org_audit_by_age ON org_audit (org_id, at);
CREATE TRIGGER org_audit_append_only BEFORE UPDATE ON org_audit
BEGIN SELECT RAISE(ABORT, 'the audit log is only ever added to'); END;
"#,
    r#"
-- The code of the organization somebody asked to join while registering, through its link
-- (TEAM-64). Kept for a new account until its address is confirmed: confirming sends the request,
-- once, and an owner still answers it. Only an account made by registering has one, never an
-- address that had an account already; it goes when the account is taken back through a mailed
-- link, and is not sent once the account has been in an organization. Rolling back: the previous version reads none, so such a
-- newcomer asks with the code themselves; nothing needs undoing.
CREATE TABLE signup_join_code (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    code TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    r#"
-- Archives of an organization's data and files that its owners ask for (TEAM-63,
-- `services::exports`). One is made on a thread of its own (`running`), then can be downloaded
-- (`ready`) until `expires_at`, seven days later, when the cleanup of old data deletes the row and
-- the file; or it `failed`, and `error` says why, for the log. `file` is where it is under the
-- data directory's `exports` folder. At most one of an organization is being made at a time.
CREATE TABLE org_export (
    id INTEGER PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    requested_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    finished_at TEXT,
    expires_at TEXT,
    size_bytes INTEGER,
    file TEXT NOT NULL,
    error TEXT
);
CREATE UNIQUE INDEX org_export_running ON org_export (org_id) WHERE state = 'running';
CREATE INDEX org_export_by_org ON org_export (org_id, id);
"#,
    r#"
-- Deleting an organization (TEAM-63). An owner asks (`deletion_requested_at`, by
-- `deletion_requested_by`); until `delete_after`, seven days later, the organization can only be
-- read and any owner can take the request back. Then the cleanup deletes it in small batches
-- (`services::org_deletion`), starting by writing `deleting_since`, after which there is no way
-- back. The row itself goes last: while it is there, a deletion that stopped half way (a restart)
-- is carried on.
ALTER TABLE organization ADD COLUMN deletion_requested_at TEXT;
ALTER TABLE organization ADD COLUMN deletion_requested_by INTEGER REFERENCES user (id) ON DELETE SET NULL;
ALTER TABLE organization ADD COLUMN delete_after TEXT;
ALTER TABLE organization ADD COLUMN deleting_since TEXT;
CREATE INDEX organization_to_delete ON organization (delete_after) WHERE delete_after IS NOT NULL;
-- Files of a deleted organization still on disk: written in the transaction that deletes the rows
-- naming them, and removed once it has committed. One left here (the process stopped in between)
-- is removed by the next round. `path` is relative to the data directory; `deleted_org` is not
-- called `org_id`, so that the sweep of every table with that column leaves it alone. Nothing points here and
-- this points nowhere: a file outlives the rows it belonged to.
CREATE TABLE org_deletion_file (
    id INTEGER PRIMARY KEY,
    deleted_org INTEGER NOT NULL,
    path TEXT NOT NULL,
    noted_at TEXT NOT NULL
);
"#,
    r#"
-- Apps that act as a person through OAuth 2.1 (TEAM-83, `services::oauth`, docs/oauth.md): ChatGPT
-- or Claude.ai connecting to the MCP endpoint. An app registers itself (`oauth_client`, RFC 7591)
-- signed in as nobody; only the digest of its secret is kept, and a public app has none. A person
-- signed in in a browser says yes to one request (`oauth_request`): until then the row has no
-- `user_id`, after it a code whose digest is `code_hash`, which the app exchanges once. What the
-- app holds then is a grant (`oauth_grant`): an access token and a refresh token of one person in
-- one organization, kept as digests, replaced together on every refresh. Rolling back: the previous
-- version reads none of these, so apps are disconnected; nothing needs undoing.
CREATE TABLE oauth_client (
    id TEXT PRIMARY KEY,
    secret_hash TEXT,
    name TEXT NOT NULL,
    redirect_uris TEXT NOT NULL,
    created_at TEXT NOT NULL,
    client_ip TEXT
);
CREATE TABLE oauth_request (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES oauth_client (id) ON DELETE CASCADE,
    redirect_uri TEXT NOT NULL,
    state TEXT,
    code_challenge TEXT NOT NULL,
    resource TEXT NOT NULL,
    scope TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    user_id INTEGER REFERENCES user (id) ON DELETE CASCADE,
    org_id INTEGER REFERENCES organization (id) ON DELETE CASCADE,
    code_hash TEXT UNIQUE
);
CREATE TABLE oauth_grant (
    id INTEGER PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES oauth_client (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    resource TEXT NOT NULL,
    access_hash TEXT NOT NULL UNIQUE,
    access_expires_at TEXT NOT NULL,
    refresh_hash TEXT NOT NULL UNIQUE,
    refresh_expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT
);
CREATE INDEX oauth_grant_by_user ON oauth_grant (user_id, org_id);
CREATE INDEX oauth_grant_by_client ON oauth_grant (client_id);
"#,
    r#"
-- The mail queue carries news of somebody who joined an organization by accepting an invitation:
-- to each of its active owners, about the organization `org_id` and the person `actor_id`, with
-- the role they joined with in `topic`. The invitation itself is gone by then, so nothing else can
-- name it. SQLite cannot change a CHECK, so the table is made again and its rows copied with their
-- ids; nothing points to it. Deleting the organization takes its rows with it.
-- Rolling back: the previous version reads such a row as about an issue that is gone and gives it
-- up; nothing needs undoing.
CREATE TABLE mail_outbox_next (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    excerpt TEXT NOT NULL DEFAULT '',
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    sent_at TEXT,
    given_up_at TEXT,
    error TEXT,
    batch_id INTEGER,
    request_id INTEGER REFERENCES org_join_request (id) ON DELETE CASCADE,
    org_id INTEGER REFERENCES organization (id) ON DELETE CASCADE,
    CHECK (issue_id IS NOT NULL OR request_id IS NOT NULL OR org_id IS NOT NULL)
);
INSERT INTO mail_outbox_next (id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at,
                              given_up_at, error, batch_id, request_id)
SELECT id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at, given_up_at, error, batch_id,
       request_id
FROM mail_outbox;
DROP TABLE mail_outbox;
ALTER TABLE mail_outbox_next RENAME TO mail_outbox;
CREATE INDEX mail_outbox_due ON mail_outbox (next_attempt_at) WHERE sent_at IS NULL AND given_up_at IS NULL;
"#,
    r#"
-- The administrator of the instance suspends an organization (TEAM-178): since `suspended_at` its data
-- can only be read, for the reason its people are shown, until the administrator restores it. Both are
-- set together and emptied together (`services::suspension`).
-- Rolling back: the previous version starts, warns that the database is newer than itself, and knows
-- neither column, so a suspended organization works there as any other: its people write, its schedule
-- and its syncs run, and nobody is told. The columns stay as they are, so once this version is back
-- the same organizations are suspended again. Nothing needs undoing; lifting a suspension before a
-- rollback keeps the two versions in agreement.
ALTER TABLE organization ADD COLUMN suspended_at TEXT;
ALTER TABLE organization ADD COLUMN suspension_reason TEXT;
"#,
    r#"
-- The administrator of the instance suspends an account (TEAM-181): `active`, which every way in asks
-- for, is 0 while it lasts, and `suspended_at` and `suspension_reason` say since when and why, the
-- reason for the administrators alone. The three are set together and undone together
-- (`services::accounts`).
-- Rolling back: the previous version starts, warns that the database is newer than itself, and asks
-- for `active` too, so a suspended person stays out there with their tokens and apps. It does not know
-- why, though: an invitation, or the link `team-hub reset-password` prints, sets a password and
-- `active` with it, which lets them back in, and their queued agent runs and test jobs go to runners.
-- Whoever was let back in so is not suspended once this version is back either, whatever the two
-- columns still say, and the administrator suspends them again. Nothing needs undoing.
ALTER TABLE user ADD COLUMN suspended_at TEXT;
ALTER TABLE user ADD COLUMN suspension_reason TEXT;
"#,
    r#"
-- An account is deleted (TEAM-184): since `deleted_at` its row names nobody and lets nobody in, and is
-- there only for what still points at it: issues, comments and files in the organizations that stay
-- (`services::account_deletion`). The row itself is never deleted: tasks and test jobs hold on to it,
-- agent runs would go with it, and SQLite could give its number to the next account.
-- `barred_address` is the keyed digest of the address of an account that was suspended when it was
-- deleted, so that deleting it does not open the address to a new account (`services::accounts`).
-- Rolling back: the previous version starts, warns that the database is newer than itself, and knows
-- neither column. A deleted account has no password and is not active, so nobody signs in to it there
-- either. It is listed there among the suspended ones as "Deleted account" and could be restored, which
-- still lets nobody in, but leaves it switched on once this version is back, still deleted. The address
-- it has there can be registered in that version, which removes a row nothing points at; and an address
-- kept from new accounts is free there. Nothing needs undoing, as long as nobody is restored.
ALTER TABLE user ADD COLUMN deleted_at TEXT;
ALTER TABLE user ADD COLUMN barred_address TEXT;
"#,
    r#"
-- The projects an invitation gives a role in besides the organization (TEAM-131), given in the
-- transaction that makes the person one of its people (`services::invitations`). A row goes with its
-- invitation, however that ends, and with its project.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and does not
-- know the table. Whoever accepts there joins the organization without the project, and somebody adds
-- them to it by hand. The rows still go with the invitation and the project, so none is left to act
-- once this version is back. Nothing needs undoing.
CREATE TABLE invitation_project (
    org_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    PRIMARY KEY (org_id, user_id, project_id),
    FOREIGN KEY (org_id, user_id) REFERENCES invitation (org_id, user_id) ON DELETE CASCADE
);
"#,
    r#"
-- Which terms of whoever runs the instance an account accepted, and when (TEAM-198): one row for each
-- version, so that new terms leave the record of the old ones. A version is a digest of the texts in both
-- languages (`services::signup::record_terms`), kept here from the first time somebody accepts it, since
-- the files on the disk are replaced. An account from before this has no row: nobody knows what it accepted.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and knows
-- neither table. Whoever registers or accepts an invitation there accepts the terms and leaves no record,
-- which nothing makes up for later. An account deleted there keeps its rows, so once this version is back:
-- DELETE FROM terms_acceptance WHERE user_id IN (SELECT id FROM user WHERE deleted_at IS NOT NULL).
CREATE TABLE terms_text (
    version TEXT PRIMARY KEY,
    english BLOB NOT NULL,
    polish BLOB NOT NULL
);
CREATE TABLE terms_acceptance (
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    version TEXT NOT NULL REFERENCES terms_text (version),
    accepted_at TEXT NOT NULL,
    PRIMARY KEY (user_id, version)
);
"#,
    r#"
-- A message of the instance's administrator to every account or to owners of organizations (TEAM-200),
-- in both languages. `key` is made by the page, so that a request sent twice makes one message. Each mail
-- of it is a row of `mail_outbox`, one for an account, which is also the record of whom it went to and
-- when (`services::messages`): `address` is where it went, and `bounced_at` says that
-- Resend told later that it did not arrive. SQLite cannot change a CHECK, so the table is made again.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and goes on
-- with the queue. It does not know these rows for what they are: it gives up the ones that still wait, so
-- those people do not get the message. Do not roll back while a message is on its way. Nothing needs undoing.
CREATE TABLE instance_message (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    audience TEXT NOT NULL,
    org_id INTEGER REFERENCES organization (id) ON DELETE SET NULL,
    subject_pl TEXT NOT NULL,
    body_pl TEXT NOT NULL,
    subject_en TEXT NOT NULL,
    body_en TEXT NOT NULL,
    author_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE mail_outbox_next (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    excerpt TEXT NOT NULL DEFAULT '',
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    sent_at TEXT,
    given_up_at TEXT,
    error TEXT,
    batch_id INTEGER,
    request_id INTEGER REFERENCES org_join_request (id) ON DELETE CASCADE,
    org_id INTEGER REFERENCES organization (id) ON DELETE CASCADE,
    message_id INTEGER REFERENCES instance_message (id) ON DELETE CASCADE,
    address TEXT,
    bounced_at TEXT,
    CHECK (issue_id IS NOT NULL OR request_id IS NOT NULL OR org_id IS NOT NULL OR message_id IS NOT NULL)
);
INSERT INTO mail_outbox_next
    (id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at, given_up_at, error, batch_id, request_id, org_id)
SELECT id, user_id, issue_id, kind, topic, excerpt, actor_id, created_at, attempts, next_attempt_at, sent_at, given_up_at, error, batch_id, request_id, org_id
FROM mail_outbox;
DROP TABLE mail_outbox;
ALTER TABLE mail_outbox_next RENAME TO mail_outbox;
CREATE INDEX mail_outbox_due ON mail_outbox (next_attempt_at) WHERE sent_at IS NULL AND given_up_at IS NULL;
CREATE UNIQUE INDEX mail_outbox_message ON mail_outbox (message_id, user_id) WHERE message_id IS NOT NULL;
"#,
    r#"
-- Who a person is at the identity provider of an organization (TEAM-220): `issuer` and `subject` name them
-- there, and the account is found by them, never by its address. An account with an identity is claimed, as
-- one with a password is (`services::membership::CLAIMED`). The row outlives the membership, so that nobody
-- else is handed the account of somebody who left; it goes with the organization and with the account.
-- `session.sso_org_id` is the organization whose identity provider let the session in: it acts in no other,
-- and for no administrator of the instance (`auth`). `confined` marks the API tokens, connected apps and
-- desktop apps such a session made, which reach no further than it does, and the scheduled tasks it saved.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and takes such a
-- session, token or app for any other, and an account with an identity alone for one nobody claimed, which an
-- invitation link gives away. Nothing makes these rows before single sign-on is switched on. After it was, run
-- this before the previous version starts; '!' fits no password, and may stay once this version is back:
-- DELETE FROM session WHERE sso_org_id IS NOT NULL;
-- DELETE FROM api_token WHERE confined = 1;
-- DELETE FROM oauth_grant WHERE confined = 1;
-- DELETE FROM oauth_request WHERE confined = 1;
-- DELETE FROM desktop_pairing WHERE confined = 1;
-- UPDATE scheduled_task SET enabled = 0 WHERE confined = 1;
-- UPDATE user SET password_hash = '!' WHERE password_hash IS NULL AND id IN (SELECT user_id FROM user_identity);
CREATE TABLE user_identity (
    id INTEGER PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (org_id, issuer, subject),
    UNIQUE (org_id, issuer, user_id)
);
CREATE INDEX user_identity_by_user ON user_identity (user_id);
ALTER TABLE session ADD COLUMN sso_org_id INTEGER REFERENCES organization (id) ON DELETE CASCADE;
ALTER TABLE api_token ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
ALTER TABLE desktop_pairing ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scheduled_task ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
ALTER TABLE oauth_request ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
ALTER TABLE oauth_grant ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- What a shared runner signs in with (TEAM-221): a credential for one organization, which acts as the runner
-- `runner_id` and as no person. `user_id` is the owner who made it: it works while they own the organization
-- (`services::runner_credentials`). `agent_runs_by` is the instance's administrator who let it take agent
-- runs, with the model keys of whoever asks for one; NULL: test jobs alone. `confined` as in `api_token`.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and refuses these
-- credentials as unknown tokens, so their runners stop until this version is back or they are given an API token.
CREATE TABLE runner_credential (
    id INTEGER PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    runner_id TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    agent_runs_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    confined INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    UNIQUE (org_id, runner_id)
);
CREATE INDEX runner_credential_by_user ON runner_credential (user_id);
"#,
    r#"
-- An organization's identity provider, while the instance offers single sign-on (TEAM-220, `services::sso`): the
-- issuer and the client id its owner entered; the secret is in `org_secret`, as `sso.client_secret`. `tested_at` is
-- when a sign-in there last came back as it should, `problem` why the last one did not, `updated_at` when the
-- provider was last changed. `org_domain` holds the domains an organization says are its own, each with what it
-- publishes in DNS to prove it: a domain is proven (`verified_at`) for one organization at a time. `sso_state` is a
-- trip to the provider under way, bound to the browser session that started it and to the organization it acts in.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and reads none of
-- this. A deleted organization or account takes its rows along there too.
CREATE TABLE org_sso (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    tested_at TEXT,
    problem TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE org_domain (
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    domain TEXT NOT NULL,
    proof_token TEXT NOT NULL,
    verified_at TEXT,
    PRIMARY KEY (org_id, domain)
);
CREATE UNIQUE INDEX org_domain_proven ON org_domain (domain) WHERE verified_at IS NOT NULL;
CREATE TABLE sso_state (
    state_hash TEXT PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    session_hash TEXT NOT NULL,
    nonce TEXT NOT NULL,
    verifier TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    r#"
-- Which organization's identity provider let in the session that saved a person's own key (TEAM-220,
-- `services::personal_keys`): joining another organization removes such a key, so that one organization's provider
-- does not choose what the person works with in the next. Empty for a key saved after signing in with a password and
-- for every other secret; a deleted organization's number is never given again, so nothing has to follow it.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and reads none of this: a
-- key stays when its owner joins another organization, as it did there. One saved there over a marked key keeps the
-- mark, and after the next update goes with the next organization its owner joins.
ALTER TABLE secret ADD COLUMN confined_to INTEGER;
"#,
    r#"
-- Signing in through an organization's identity provider (TEAM-220, `services::sso`). `enabled`: its people may
-- sign in that way. `jit`: whoever the provider lets in with an address in a proven domain gets an account and joins
-- as a member. `sso_sign_in` is a person's sign-in under way, for whom there is no session yet: bound to the browser
-- that started it (`browser_hash`), the digest of a cookie of its own. Once they are back and still have something to
-- say yes to, `subject`, `email` and `name` hold what the provider said of them, and `nonce` and `verifier` are empty.
-- `sso_state.purpose` tells an owner's test (`test`) from a person connecting their own account (`link`).
-- Rolling back: the previous version starts, warns that the database is newer than itself, and lets nobody sign in
-- through a provider; sessions a provider let in go on there until they end, within a day. Another provider entered
-- there keeps both switches, so before this version is back:
-- UPDATE org_sso SET enabled = 0, jit = 0 WHERE tested_at IS NULL;
ALTER TABLE org_sso ADD COLUMN enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE org_sso ADD COLUMN jit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sso_state ADD COLUMN purpose TEXT NOT NULL DEFAULT 'test';
CREATE TABLE sso_sign_in (
    state_hash TEXT PRIMARY KEY,
    browser_hash TEXT NOT NULL,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    nonce TEXT NOT NULL,
    verifier TEXT NOT NULL,
    subject TEXT,
    email TEXT,
    name TEXT,
    created_at TEXT NOT NULL
);
"#,
    r#"
-- An organization that lets its members in only through its identity provider (TEAM-220, `services::sso::required`).
-- `required`: a member's password opens no session there; its owners and the instance's administrator keep theirs.
-- `sso_sign_in.user_id` is whose password was right when the sign-in began: once back, it is their account that the
-- company account is connected to. `password_digest` is a digest of that password as it is stored, so that a password
-- changed meanwhile ends the sign-in. Both are empty for whoever began with an address alone.
-- Rolling back: the previous version starts, warns that the database is newer than itself, and lets everybody sign in
-- with a password again. What it switches off, or another provider entered there, keeps `required`, so before this
-- version is back: UPDATE org_sso SET required = 0 WHERE enabled = 0 OR tested_at IS NULL;
ALTER TABLE org_sso ADD COLUMN required INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sso_sign_in ADD COLUMN user_id INTEGER REFERENCES user (id) ON DELETE CASCADE;
ALTER TABLE sso_sign_in ADD COLUMN password_digest TEXT;
"#,
    r#"
ALTER TABLE status ADD COLUMN require_version INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
CREATE TABLE issue_triage (
    issue_id INTEGER PRIMARY KEY REFERENCES issue(id) ON DELETE CASCADE,
    decision TEXT NOT NULL, resume_at TEXT, decided_at TEXT NOT NULL,
    decided_by INTEGER REFERENCES user(id) ON DELETE SET NULL
);
CREATE TABLE customer_request (
    id INTEGER PRIMARY KEY, issue_id INTEGER NOT NULL REFERENCES issue(id) ON DELETE CASCADE,
    customer TEXT NOT NULL, source TEXT NOT NULL, created_at TEXT NOT NULL,
    UNIQUE(issue_id, customer, source)
);
CREATE TABLE response_pause (
    id INTEGER PRIMARY KEY, issue_id INTEGER NOT NULL REFERENCES issue(id) ON DELETE CASCADE,
    started_at TEXT NOT NULL, ended_at TEXT
);
CREATE UNIQUE INDEX one_response_pause ON response_pause(issue_id) WHERE ended_at IS NULL;
CREATE INDEX pauses_by_issue ON response_pause(issue_id);
CREATE TABLE project_plan (
    project_id INTEGER PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    capacity_minutes INTEGER, response_minutes INTEGER, opens INTEGER NOT NULL, closes INTEGER NOT NULL,
    holidays TEXT NOT NULL
);
CREATE TABLE initiative_update (
    id INTEGER PRIMARY KEY, org_id INTEGER NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    owner_id INTEGER REFERENCES user(id) ON DELETE SET NULL, name TEXT NOT NULL,
    projects TEXT NOT NULL, health TEXT NOT NULL, summary TEXT NOT NULL,
    created_at TEXT NOT NULL, next_at TEXT NOT NULL, reminded INTEGER NOT NULL DEFAULT 0
);
CREATE TRIGGER initiative_project_removed BEFORE DELETE ON project BEGIN
    DELETE FROM initiative_update WHERE org_id=OLD.org_id AND EXISTS
        (SELECT 1 FROM json_each(initiative_update.projects) WHERE value=OLD.id);
END;
CREATE INDEX initiative_by_owner ON initiative_update(org_id,owner_id,name,id);
CREATE INDEX initiative_due ON initiative_update(next_at) WHERE reminded=0;
"#,
    r#"
-- Restricted tasks never enter the issue index, feed, exports or module hooks.
CREATE TABLE restricted_issue (
    id INTEGER PRIMARY KEY AUTOINCREMENT, project_id INTEGER NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    owner_id INTEGER NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    summary TEXT NOT NULL, description TEXT NOT NULL, state TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE INDEX restricted_project ON restricted_issue(project_id, owner_id);
CREATE TABLE restricted_reader (
    issue_id INTEGER NOT NULL REFERENCES restricted_issue(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    PRIMARY KEY(issue_id,user_id)
);
CREATE TRIGGER restricted_member_removed AFTER DELETE ON org_member BEGIN
    DELETE FROM restricted_reader WHERE user_id=OLD.user_id AND issue_id IN
        (SELECT id FROM restricted_issue WHERE project_id IN (SELECT id FROM project WHERE org_id=OLD.org_id));
END;
"#,
    r#"
ALTER TABLE worklog ADD COLUMN billable_minutes INTEGER NOT NULL DEFAULT 0 CHECK(billable_minutes BETWEEN 0 AND minutes);
CREATE INDEX worklog_by_start ON worklog(started_at);
CREATE TABLE time_period (
    project_id INTEGER NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    week TEXT NOT NULL, state TEXT NOT NULL, changed_at TEXT NOT NULL,
    changed_by INTEGER REFERENCES user(id) ON DELETE SET NULL,
    PRIMARY KEY(project_id,user_id,week)
);
"#,
];
