pub const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE gh_repo (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    owner TEXT NOT NULL COLLATE NOCASE,
    name TEXT NOT NULL COLLATE NOCASE,
    default_branch TEXT NOT NULL DEFAULT 'main',
    created_at TEXT NOT NULL,
    last_synced_at TEXT,
    last_event_at TEXT,
    sync_error TEXT,
    UNIQUE (owner, name)
);

CREATE TABLE gh_pr (
    id INTEGER PRIMARY KEY,
    repo_id INTEGER NOT NULL REFERENCES gh_repo (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL,
    draft INTEGER NOT NULL DEFAULT 0,
    author TEXT,
    head_ref TEXT NOT NULL,
    head_sha TEXT,
    base_ref TEXT NOT NULL,
    url TEXT NOT NULL,
    review TEXT,
    checks TEXT,
    additions INTEGER,
    deletions INTEGER,
    created_at TEXT,
    updated_at TEXT NOT NULL,
    merged_at TEXT,
    closed_at TEXT,
    UNIQUE (repo_id, number)
);

CREATE INDEX gh_pr_by_sha ON gh_pr (head_sha);

CREATE TABLE gh_branch (
    id INTEGER PRIMARY KEY,
    repo_id INTEGER NOT NULL REFERENCES gh_repo (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    sha TEXT,
    url TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    UNIQUE (repo_id, name)
);

CREATE TABLE gh_commit (
    id INTEGER PRIMARY KEY,
    repo_id INTEGER NOT NULL REFERENCES gh_repo (id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    message TEXT NOT NULL,
    author_name TEXT,
    author_login TEXT,
    author_email TEXT,
    url TEXT NOT NULL,
    committed_at TEXT NOT NULL,
    UNIQUE (repo_id, sha)
);

-- Which issue a pull request, branch or commit belongs to.
CREATE TABLE gh_ref (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    ref_id INTEGER NOT NULL,
    PRIMARY KEY (issue_id, kind, ref_id)
);

CREATE INDEX gh_ref_by_target ON gh_ref (kind, ref_id);

-- What happens to an issue when something happens to its code.
CREATE TABLE gh_rule (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    trigger TEXT NOT NULL,
    status_id INTEGER NOT NULL REFERENCES status (id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, trigger)
);

CREATE TABLE gh_delivery (
    id INTEGER PRIMARY KEY,
    delivery_id TEXT UNIQUE,
    event TEXT NOT NULL,
    repo TEXT,
    received_at TEXT NOT NULL,
    outcome TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT ''
);

-- Where an issue's status and its code disagree; recomputed whenever either changes.
CREATE TABLE gh_drift (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    PRIMARY KEY (issue_id, kind)
);
"#,
    // 2: the instance's GitHub App. An installation is reported by GitHub (a signed webhook) and
    // claimed by a person whose own GitHub authorization shows they can reach it; only a claimed
    // installation's events and repositories are used.
    r#"
CREATE TABLE gh_installation (
    id INTEGER PRIMARY KEY,
    account_login TEXT NOT NULL COLLATE NOCASE,
    account_type TEXT NOT NULL,
    repository_selection TEXT NOT NULL DEFAULT 'selected',
    claimed_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    claimed_at TEXT,
    suspended_at TEXT,
    removed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- The repositories an installation can reach, as GitHub last listed them.
CREATE TABLE gh_installation_repo (
    installation_id INTEGER NOT NULL REFERENCES gh_installation (id) ON DELETE CASCADE,
    github_id INTEGER NOT NULL,
    owner TEXT NOT NULL COLLATE NOCASE,
    name TEXT NOT NULL COLLATE NOCASE,
    default_branch TEXT,
    PRIMARY KEY (installation_id, github_id)
);
CREATE INDEX gh_installation_repo_name ON gh_installation_repo (owner, name);

-- One-use values that tie a return from GitHub to the person who left for it.
CREATE TABLE gh_oauth_state (
    state TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    installation_id INTEGER,
    created_at TEXT NOT NULL
);

-- NULL: a manual repository webhook; otherwise the installation the delivery came from.
ALTER TABLE gh_delivery ADD COLUMN installation_id INTEGER;
"#,
    r#"
-- Whether a sync has read the repository's pull requests to the end once. Until then a sync
-- reads every page; a repository connected before this was read 300 pull requests deep.
ALTER TABLE gh_repo ADD COLUMN pulls_backfilled INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- For a pull request linked to an issue: NULL when it delivers the issue, otherwise what is left
-- ("Partial: WEB-12 — the export"), possibly ''. The next sync reads every pull request again so
-- that the ones already stored are judged too.
ALTER TABLE gh_ref ADD COLUMN partial TEXT;
UPDATE gh_repo SET pulls_backfilled = 0;
"#,
    r#"
-- The last rule a pull request ran: 'opened' or 'merged', NULL once it was closed unmerged. A
-- delivery that repeats it (GitHub's webhook after team-hub merged from the app) runs no rule.
ALTER TABLE gh_pr ADD COLUMN rules_ran TEXT;
"#,    r#"
-- Organizations (TEAM-54): what was here belongs to organization 1. No default, so that a write
-- which forgets the organization cannot land in the first one.
-- An installation belongs to the organization of whoever claimed it, and to none before.
ALTER TABLE gh_installation ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE gh_installation SET org_id = 1 WHERE claimed_by IS NOT NULL;
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE gh_installation SET org_id = 1 WHERE org_id IS NULL AND claimed_by IS NOT NULL;
UPDATE gh_installation SET org_id = NULL WHERE claimed_by IS NULL;
CREATE TRIGGER gh_installation_needs_org BEFORE INSERT ON gh_installation WHEN NEW.claimed_by IS NOT NULL AND NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'gh_installation needs an organization'); END;
CREATE TRIGGER gh_installation_keeps_org BEFORE UPDATE OF claimed_by, org_id ON gh_installation WHEN NEW.claimed_by IS NOT NULL AND NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'gh_installation needs an organization'); END;
"#,
    r#"
-- Organizations (TEAM-60): a delivery belongs to the organization it was read for, so that its log
-- stays that organization's even if the installation later serves another. Everything delivered
-- so far was read for organization 1, the only one there was. From now on a delivery of an
-- installation nobody has claimed (a ping, an unknown installation) belongs to none.
ALTER TABLE gh_delivery ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE gh_delivery SET org_id = 1;
CREATE INDEX gh_delivery_by_org ON gh_delivery (org_id, id);
"#,
    r#"
-- An installation an administrator started on GitHub for their organization but has not claimed
-- here yet (TEAM-60): that organization is told to finish it. The number comes from the address
-- GitHub sent the person back to and can be forged, so only the number is shown, never what it
-- names.
CREATE TABLE gh_unfinished_installation (
    installation_id INTEGER NOT NULL,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    started_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    started_at TEXT NOT NULL,
    PRIMARY KEY (installation_id, org_id)
);
"#,
    r#"
-- GitHub through the App alone (TEAM-68): the token pasted on the instance and the secret of the
-- manual repository webhook are no longer read, so they are not kept either.
DELETE FROM secret WHERE name IN ('github.token', 'github.webhook_secret');
"#,
    r#"
-- A person's own GitHub account (TEAM-68), linked through the instance's GitHub App: GitHub
-- confirmed the login, so it is the person's from now on. The tokens are kept, encrypted with the
-- instance key, among the instance's secrets as `user:{id}:github.user_token` and
-- `user:{id}:github.refresh_token`.
CREATE TABLE gh_user_link (
    user_id INTEGER PRIMARY KEY REFERENCES user (id) ON DELETE CASCADE,
    github_user_id INTEGER NOT NULL UNIQUE,
    login TEXT NOT NULL COLLATE NOCASE,
    expires_at TEXT,
    refresh_expires_at TEXT,
    linked_at TEXT NOT NULL
);

-- A login typed by hand was never confirmed: from now on only linking sets one, and one
-- GitHub account belongs to one person on the instance.
UPDATE user SET github_login = NULL;
CREATE UNIQUE INDEX user_github_login ON user (github_login) WHERE github_login IS NOT NULL;
"#,
    r#"
-- The GitHub id of the last review of a pull request whose rule ran. A delivery that repeats it
-- (GitHub's webhook after a review sent from team-hub, or a redelivery) runs no rule.
ALTER TABLE gh_pr ADD COLUMN review_id INTEGER;
"#,
    r#"
-- When that review was submitted on GitHub (TEAM-82). A review's webhook can arrive after a newer
-- review's: it changes the pull request's review only when it was submitted later than this.
ALTER TABLE gh_pr ADD COLUMN review_at TEXT;
"#,
    r#"
-- Whether anybody but its author left a review that only comments on the pull request (TEAM-127),
-- also while a verdict hides it: once that verdict is dismissed, the pull request shows `commented`.
ALTER TABLE gh_pr ADD COLUMN commented INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- foreign_keys: off
-- The code tables hold the repositories of a second host, GitLab, next to GitHub's (TEAM-219): `host`
-- says which one a repository is on, and `web_url` where it is there, as GitLab's projects can be at
-- any address (NULL for GitHub, whose addresses are made from the name). `owner` is then the group with
-- its subgroups and `name` the last part. The same name can be on both hosts, so only GitHub's are
-- unique by name. SQLite cannot take the old UNIQUE away: the table is made again and its rows copied
-- with their ids, so pull requests, branches and commits stay with their repositories.
--
-- Rolling back: the version before takes every row for a repository on GitHub, so the projects of
-- GitLab are removed before it starts. GitHub's rows work in it as they did, and a repository is still
-- connected once, which it checks itself.
CREATE TABLE gh_repo_next (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    owner TEXT NOT NULL COLLATE NOCASE,
    name TEXT NOT NULL COLLATE NOCASE,
    default_branch TEXT NOT NULL DEFAULT 'main',
    created_at TEXT NOT NULL,
    last_synced_at TEXT,
    last_event_at TEXT,
    sync_error TEXT,
    pulls_backfilled INTEGER NOT NULL DEFAULT 0,
    host TEXT NOT NULL DEFAULT 'github',
    web_url TEXT
);
INSERT INTO gh_repo_next (id, project_id, owner, name, default_branch, created_at, last_synced_at, last_event_at, sync_error, pulls_backfilled)
SELECT id, project_id, owner, name, default_branch, created_at, last_synced_at, last_event_at, sync_error, pulls_backfilled FROM gh_repo;
DROP TABLE gh_repo;
ALTER TABLE gh_repo_next RENAME TO gh_repo;
-- indexes and triggers come back here
CREATE UNIQUE INDEX gh_repo_github ON gh_repo (owner, name) WHERE host = 'github';
"#,
    r#"
-- A trip to GitHub and back (claiming an installation, linking an account, registering the app) belongs
-- to the browser session that started it, kept as a digest, and to the organization that session acted
-- in (TEAM-220), as `atlassian_oauth_state` does. Both stay empty for a trip under way during the
-- update: it finishes in no session, and is started again.
--
-- Rolling back: the version before starts trips without them and finishes any its person started, in
-- every session of theirs. Nothing has to be changed for it.
ALTER TABLE gh_oauth_state ADD COLUMN session_hash TEXT;
ALTER TABLE gh_oauth_state ADD COLUMN org_id INTEGER REFERENCES organization (id) ON DELETE CASCADE;
"#,
    r#"
-- Which organization's identity provider let in the session that linked the account (TEAM-220): joining
-- another organization ends such a link, so that one organization's provider does not choose whose
-- GitHub account the person works with in the next. Empty for a link made after signing in with a
-- password. No reference: a deleted organization's number is never given again.
--
-- Rolling back: the version before does not read it, and a link stays when its owner joins another
-- organization. Linked anew there over a marked link, it keeps the mark, and after the next update
-- goes with the next organization its owner joins.
ALTER TABLE gh_user_link ADD COLUMN confined_to INTEGER;
"#,
];
