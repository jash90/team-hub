//! The module's tables. Migrations only ever get appended to.

pub const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE agent_run (
    id INTEGER PRIMARY KEY,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    instructions TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'queued',
    requested_by INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    shared INTEGER NOT NULL DEFAULT 0,
    -- Who carries the run out: 'server', or the id of a runner. The user is whose token the runner uses.
    runner_id TEXT,
    runner_name TEXT,
    runner_user_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    runner_seen_at TEXT,
    model TEXT,
    repo TEXT,
    branch TEXT,
    pull_request_url TEXT,
    summary TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd REAL,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    question_pending INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT
);

CREATE INDEX agent_run_by_issue ON agent_run (issue_id);
CREATE INDEX agent_run_by_state ON agent_run (state, id);

CREATE TABLE agent_run_event (
    id INTEGER PRIMARY KEY,
    run_id INTEGER NOT NULL REFERENCES agent_run (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    data TEXT,
    actor_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    at TEXT NOT NULL
);

CREATE INDEX agent_run_event_by_run ON agent_run_event (run_id, id);

CREATE TABLE agent_proposal (
    id INTEGER PRIMARY KEY,
    run_id INTEGER NOT NULL REFERENCES agent_run (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    -- What the proposal would change, as it looked when it was decided.
    preview TEXT,
    state TEXT NOT NULL DEFAULT 'pending',
    decided_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    decided_at TEXT,
    note TEXT,
    result TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX agent_proposal_by_run ON agent_proposal (run_id, id);

CREATE TABLE agent_runner (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    kinds TEXT NOT NULL,
    projects TEXT,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL
);
"#,
    r#"
-- A runner with nobody at it (a container) is not interactive: what its threads want to
-- push is then decided on the web, from the changes it uploads.
ALTER TABLE agent_runner ADD COLUMN interactive INTEGER NOT NULL DEFAULT 1;

-- What a run's thread has committed, as its runner last described it: one JSON document.
CREATE TABLE agent_run_changes (
    run_id INTEGER PRIMARY KEY REFERENCES agent_run (id) ON DELETE CASCADE,
    body TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#,
    r#"
-- A run sent to one runner by name waits for it and is offered to nobody else
-- (docs/runners.md). The name is the one the runner had then, for pages to show.
ALTER TABLE agent_run ADD COLUMN on_runner TEXT;
ALTER TABLE agent_run ADD COLUMN on_runner_name TEXT;

-- A runner that takes only what is sent to it by name.
ALTER TABLE agent_runner ADD COLUMN pinned_only INTEGER NOT NULL DEFAULT 0;

-- A service that works for everyone, on each person's run with that person's own keys.
ALTER TABLE agent_runner ADD COLUMN shared INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- A run may belong to a project without an issue yet: one that turns a description into
-- issues. SQLite cannot drop NOT NULL in place, and dropping the table deletes its children
-- through ON DELETE CASCADE, so they are set aside and put back. parent_key is the epic a
-- person chose for what such a run proposes.
CREATE TABLE agent_run_event_kept AS SELECT * FROM agent_run_event;
CREATE TABLE agent_proposal_kept AS SELECT * FROM agent_proposal;
CREATE TABLE agent_run_changes_kept AS SELECT * FROM agent_run_changes;

CREATE TABLE agent_run_next (
    id INTEGER PRIMARY KEY,
    -- NULL: a project's run, until it is given the issue it made.
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    instructions TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'queued',
    requested_by INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    shared INTEGER NOT NULL DEFAULT 0,
    runner_id TEXT,
    runner_name TEXT,
    runner_user_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    runner_seen_at TEXT,
    model TEXT,
    repo TEXT,
    branch TEXT,
    pull_request_url TEXT,
    summary TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd REAL,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    question_pending INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    on_runner TEXT,
    on_runner_name TEXT,
    parent_key TEXT
);
INSERT INTO agent_run_next (id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name, runner_user_id, runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd, cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name)
SELECT id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name, runner_user_id, runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd, cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name FROM agent_run;
DROP TABLE agent_run;
ALTER TABLE agent_run_next RENAME TO agent_run;
CREATE INDEX agent_run_by_issue ON agent_run (issue_id);
CREATE INDEX agent_run_by_state ON agent_run (state, id);
CREATE INDEX agent_run_by_project ON agent_run (project_id, id);

INSERT INTO agent_run_event SELECT * FROM agent_run_event_kept;
INSERT INTO agent_proposal SELECT * FROM agent_proposal_kept;
INSERT INTO agent_run_changes SELECT * FROM agent_run_changes_kept;
DROP TABLE agent_run_event_kept;
DROP TABLE agent_proposal_kept;
DROP TABLE agent_run_changes_kept;
"#,
    r#"
-- Organizations (TEAM-54): what was here belongs to organization 1. No default, so that a write
-- which forgets the organization cannot land in the first one.
ALTER TABLE agent_runner ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE agent_runner SET org_id = 1;
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE agent_runner SET org_id = 1 WHERE org_id IS NULL;
CREATE TRIGGER agent_runner_needs_org BEFORE INSERT ON agent_runner WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'agent_runner needs an organization'); END;
CREATE TRIGGER agent_runner_keeps_org BEFORE UPDATE OF org_id ON agent_runner WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'agent_runner needs an organization'); END;
"#,
    r#"
-- TEAM-68: runners get git access from the server (a person's linked GitHub account or the
-- GitHub App), so the personal GitHub key is gone; the tokens people stored go with it.
DELETE FROM secret WHERE name LIKE 'user:%:github_token';
"#,
    // Roll forward only: a version from before this one upserts `ON CONFLICT (id)`, which no
    // longer names a key of `agent_runner`, so its runners could neither announce themselves nor take work.
    r#"
-- A runner's id belongs to the organization it works for (TEAM-62): two organizations may each
-- have a runner called `ci`, and the same machine may work for both with a token of each. Until
-- now the id was the instance's. Runners already out there keep their ids, in the organization
-- they last worked for; they need no new version. `org_id` cannot be empty, as the triggers of
-- the old table made sure, and nothing points at this table, so a plain rebuild does.
CREATE TABLE agent_runner_next (
    org_id INTEGER NOT NULL REFERENCES organization (id),
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    kinds TEXT NOT NULL,
    projects TEXT,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL,
    interactive INTEGER NOT NULL DEFAULT 1,
    pinned_only INTEGER NOT NULL DEFAULT 0,
    shared INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (org_id, id)
);
INSERT INTO agent_runner_next (org_id, id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared)
SELECT org_id, id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared FROM agent_runner;
DROP TABLE agent_runner;
ALTER TABLE agent_runner_next RENAME TO agent_runner;
"#,
    r#"
-- Model providers (TEAM-9): whose model the server asked for a run it carried out. Null for runs
-- from before, which were all Anthropic's, and for runs a runner carries out with its own engine.
ALTER TABLE agent_run ADD COLUMN provider TEXT;
"#,
    r#"
-- Engines (TEAM-33): the engine a runner carries a run out with, and the provider that engine was
-- asked to use (`docs/agent-runs.md`). Runs from before were all Claude Code with Anthropic: the
-- default engine, and no provider asked, which means the engine's default one. `provider` keeps
-- what it meant: whom the server asked.
ALTER TABLE agent_run ADD COLUMN engine TEXT NOT NULL DEFAULT 'claude-code';
ALTER TABLE agent_run ADD COLUMN engine_provider TEXT;

-- What a runner announced it can run, as `engine/provider` pairs in a JSON array; null for a runner
-- from before engines, which runs Claude Code with Anthropic.
ALTER TABLE agent_runner ADD COLUMN engines TEXT;
"#,
    r#"-- foreign_keys: off
-- A run's id is never given again (TEAM-125). Without AUTOINCREMENT, SQLite gives a new row the
-- highest id there is plus one, so deleting an issue whose runs held the highest ids handed those
-- ids to the next runs; a runner that still had a thread for the old run took the new one and
-- left it, claimed, without a word. AUTOINCREMENT takes an id once, whatever is deleted later.
-- The columns stay in their order and are copied by name with their ids; the events, proposals
-- and changes stay where they are, foreign keys being off; the indexes come back by themselves.
CREATE TABLE agent_run_next (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- NULL: a project's run, until it is given the issue it made.
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    instructions TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'queued',
    requested_by INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    shared INTEGER NOT NULL DEFAULT 0,
    runner_id TEXT,
    runner_name TEXT,
    runner_user_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    runner_seen_at TEXT,
    model TEXT,
    repo TEXT,
    branch TEXT,
    pull_request_url TEXT,
    summary TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd REAL,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    question_pending INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    on_runner TEXT,
    on_runner_name TEXT,
    parent_key TEXT,
    provider TEXT,
    engine TEXT NOT NULL DEFAULT 'claude-code',
    engine_provider TEXT
);
INSERT INTO agent_run_next (id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name, runner_user_id, runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd, cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name, parent_key, provider, engine, engine_provider)
SELECT id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name, runner_user_id, runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd, cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name, parent_key, provider, engine, engine_provider FROM agent_run;
DROP TABLE agent_run;
ALTER TABLE agent_run_next RENAME TO agent_run;
"#,
    r#"
-- A run its requester asked for in a confined session (TEAM-220, `AuthUser::confined`), or answered for the
-- runner of: that runner is given nothing of theirs that reaches beyond the organization (`runs::credentials`).
-- Rolling back: the previous version ignores the column and starts, but gives such a run what it gives any
-- other. Before it starts, once single sign-on was switched on:
-- UPDATE agent_run SET state = 'cancelled', finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE confined = 1 AND finished_at IS NULL;
ALTER TABLE agent_run ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- A runner that signs in with a credential of its own (TEAM-221, the core's `runner_credential`) is
-- nobody's: `user_id` is then NULL. Nothing points at this table, so a plain rebuild does.
-- Rolling back: the previous version starts, but cannot list a runner without a person. Before it starts:
-- DELETE FROM agent_runner WHERE user_id IS NULL;
CREATE TABLE agent_runner_next (
    org_id INTEGER NOT NULL REFERENCES organization (id),
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    user_id INTEGER REFERENCES user (id) ON DELETE CASCADE,
    kinds TEXT NOT NULL,
    projects TEXT,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL,
    interactive INTEGER NOT NULL DEFAULT 1,
    pinned_only INTEGER NOT NULL DEFAULT 0,
    shared INTEGER NOT NULL DEFAULT 0,
    engines TEXT,
    PRIMARY KEY (org_id, id)
);
INSERT INTO agent_runner_next (org_id, id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared, engines)
SELECT org_id, id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared, engines FROM agent_runner;
DROP TABLE agent_runner;
ALTER TABLE agent_runner_next RENAME TO agent_runner;
"#,
    r#"
-- How the requester asked for a run, whoever has held it since (TEAM-220): a confined runner of theirs makes a run
-- they asked for with a password `confined` as well, for good. Once the identity provider is gone, only what was
-- asked for in a confined session is offered to no runner (`sso::still_lets_in`). No run is `confined` before this.
-- Rolling back: the previous version ignores the column.
ALTER TABLE agent_run ADD COLUMN asked_confined INTEGER NOT NULL DEFAULT 0;
"#,
];
