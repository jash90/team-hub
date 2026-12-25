pub const MIGRATIONS: &[&str] = &[
    // The columns here are named apart from what an organization's export takes for a secret: the token
    // itself is sealed among the organization's secrets, and `expires_at` is only its last day.
    r#"
-- The GitLab an organization reads its merge requests from: one address and one token, which is sealed
-- among the organization's secrets. `connected_at` changes with every new token and is NULL once the
-- token was removed; the row stays while projects are connected, so that only the same GitLab can be
-- connected to them again. `error` says why reading stopped, `held_until` how long GitLab asked to wait.
--
-- Rolling back: the version before has no GitLab and never reads the table; it can stay.
CREATE TABLE gl_connection (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    base_url TEXT NOT NULL,
    username TEXT,
    expires_at TEXT,
    error TEXT,
    held_until TEXT,
    connected_at TEXT
);
-- What makes a repository of the code tables a GitLab project: its number there, which a rename or a move
-- leaves alone. A project of GitLab is connected once in an organization; what another organization
-- connected is neither a reason to refuse nor told. `tried_at` says when its last read began, however that
-- ended: the project tried longest ago is read next. A project with more merge requests than one read takes
-- is read over several: those changed until `older_than` are still to come.
--
-- Rolling back: remove the repositories on GitLab first (see the GitHub module's last migration); then
-- the table is empty and can stay.
CREATE TABLE gl_project (
    repo_id INTEGER PRIMARY KEY REFERENCES gh_repo (id) ON DELETE CASCADE,
    org_id INTEGER NOT NULL REFERENCES organization (id) ON DELETE CASCADE,
    remote_id INTEGER NOT NULL,
    tried_at TEXT,
    older_than TEXT,
    UNIQUE (org_id, remote_id)
);
"#,
];
