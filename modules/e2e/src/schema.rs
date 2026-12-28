pub const MIGRATIONS: &[&str] = &[
    r#"
-- One run of a test suite, as a report posted by CI (or by hand) describes it.
CREATE TABLE e2e_run (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    -- The run id the report carries; posting the same report twice stores it once.
    external_id TEXT,
    name TEXT,
    format TEXT NOT NULL,
    status TEXT NOT NULL,
    branch TEXT,
    commit_sha TEXT,
    pr_number INTEGER,
    ci_url TEXT,
    runner TEXT,
    -- What kept the run from reaching its tests, when something did.
    error TEXT,
    started_at TEXT NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL DEFAULT 0,
    passed INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    flaky INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    agent_steps INTEGER NOT NULL DEFAULT 0,
    model_calls INTEGER NOT NULL DEFAULT 0,
    model_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL,
    created_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL
);

CREATE UNIQUE INDEX e2e_run_by_external ON e2e_run (project_id, external_id) WHERE external_id IS NOT NULL;
CREATE INDEX e2e_run_by_project ON e2e_run (project_id, started_at);

-- A test, the same one across runs: its file and its full title. The `last_*` columns
-- repeat its result in the newest run that ran it, so issues can be asked about their tests cheaply.
CREATE TABLE e2e_test (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    file TEXT NOT NULL,
    title TEXT NOT NULL,
    tags TEXT NOT NULL DEFAULT '[]',
    line INTEGER,
    last_run_id INTEGER REFERENCES e2e_run (id) ON DELETE SET NULL,
    last_status TEXT,
    last_at TEXT,
    last_duration_ms INTEGER,
    last_attempts INTEGER,
    last_message TEXT,
    last_error_code TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (project_id, file, title)
);

-- A test in a run. `variant` tells apart the targets (browsers, devices) and agents one run
-- ran the test on; it is empty when there is only one.
CREATE TABLE e2e_result (
    id INTEGER PRIMARY KEY,
    run_id INTEGER NOT NULL REFERENCES e2e_run (id) ON DELETE CASCADE,
    test_id INTEGER NOT NULL REFERENCES e2e_test (id) ON DELETE CASCADE,
    variant TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    line INTEGER,
    message TEXT,
    error_code TEXT,
    agent_steps INTEGER NOT NULL DEFAULT 0,
    model_calls INTEGER NOT NULL DEFAULT 0,
    model_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL,
    UNIQUE (run_id, test_id, variant)
);

CREATE INDEX e2e_result_by_test ON e2e_result (test_id, run_id);

-- Test → issue edges live in the shared `link` table (from_kind 'e2e_test', to_kind 'issue',
-- relation 'verifies' when read from the title or tags, 'verifies_manual' when set by hand).
-- This table remembers the ones a person removed, so the next run does not bring them back.
CREATE TABLE e2e_unlinked (
    test_id INTEGER NOT NULL REFERENCES e2e_test (id) ON DELETE CASCADE,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    PRIMARY KEY (test_id, issue_id)
);
"#,
    // Test jobs: a project's test settings, the jobs runners carry out, what a job logs, the
    // files a run's report names, and what a result remembers of its session.
    r#"
-- How a project's suite is run. No row: the defaults, and no repository.
CREATE TABLE e2e_settings (
    project_id INTEGER PRIMARY KEY REFERENCES project (id) ON DELETE CASCADE,
    repo TEXT,
    git_ref TEXT NOT NULL,
    directory TEXT NOT NULL,
    install_command TEXT NOT NULL,
    run_args TEXT NOT NULL,
    video TEXT NOT NULL,
    trace TEXT NOT NULL,
    -- Plain variables as a JSON object. Secret values are in the core's `secret` table,
    -- named `e2e:<project id>:<name>`.
    env TEXT NOT NULL DEFAULT '{}',
    timeout_minutes INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);

-- One request to run the suite, from the moment somebody asks to the moment a runner is done.
CREATE TABLE e2e_job (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    repo TEXT NOT NULL,
    git_ref TEXT NOT NULL,
    commit_sha TEXT,
    filter TEXT,
    video TEXT NOT NULL,
    trace TEXT NOT NULL,
    requested_by INTEGER NOT NULL REFERENCES user (id),
    -- The scheduled task that asked for the job, when one did.
    task_id INTEGER,
    -- Who claimed it: the name it gave, and the person whose token it sent. Only that
    -- person's token may write to the job.
    runner_id TEXT,
    runner_name TEXT,
    runner_user_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    run_id INTEGER REFERENCES e2e_run (id) ON DELETE SET NULL,
    error TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    step TEXT,
    -- The number of the newest log line, and the newest one open pages were told about.
    log_seq INTEGER NOT NULL DEFAULT 0,
    log_announced_seq INTEGER NOT NULL DEFAULT 0,
    log_announced_at TEXT,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    -- When the runner last wrote to the job; a runner that goes quiet fails it.
    heard_at TEXT
);

CREATE INDEX e2e_job_by_project ON e2e_job (project_id, id);
CREATE INDEX e2e_job_by_state ON e2e_job (state, id);

-- The newest lines of a job's output; older ones are dropped as new ones arrive.
CREATE TABLE e2e_job_log (
    job_id INTEGER NOT NULL REFERENCES e2e_job (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (job_id, seq)
) WITHOUT ROWID;

-- A file a run's report names, uploaded after the report. `path` is the report's own; the
-- bytes are on disk under <data>/e2e-artifacts/<run id>/<stored>, a name made here.
CREATE TABLE e2e_artifact (
    -- Never given twice: a browser may still hold the bytes of an artifact that was replaced.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id INTEGER NOT NULL REFERENCES e2e_run (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    kind TEXT NOT NULL,
    size INTEGER NOT NULL,
    stored TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (run_id, path)
);

-- What the report says happened in the test, attempt by attempt, as JSON (see `session.rs`);
-- and how many recordings and screenshots it names, so a list can say without reading that.
ALTER TABLE e2e_result ADD COLUMN session TEXT;
ALTER TABLE e2e_result ADD COLUMN videos INTEGER NOT NULL DEFAULT 0;
ALTER TABLE e2e_result ADD COLUMN screenshots INTEGER NOT NULL DEFAULT 0;
"#,
    // Runners (`docs/runners.md`): who takes test jobs, and jobs sent to one of them by name.
    r#"
-- A runner that has asked for a test job, as it last described itself.
CREATE TABLE e2e_runner (
    id TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- Project keys it works for, as a JSON list; NULL: any its person can edit.
    projects TEXT,
    interactive INTEGER NOT NULL DEFAULT 1,
    pinned_only INTEGER NOT NULL DEFAULT 0,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL
);

-- The runner a job waits for, when it was sent to one by name, and that runner's name then.
ALTER TABLE e2e_job ADD COLUMN on_runner TEXT;
ALTER TABLE e2e_job ADD COLUMN on_runner_name TEXT;
"#,
    // A runner the whole team shares (`docs/runners.md` → "Shared runners and people's own keys").
    r#"
ALTER TABLE e2e_runner ADD COLUMN shared INTEGER NOT NULL DEFAULT 0;
"#,
    // Tests found on a branch before they are run (`docs/e2e-jobs.md` → "Listing a branch's tests").
    r#"
-- 'run' runs the suite; 'list' only lists its tests (`e2e list`), for the catalog below.
ALTER TABLE e2e_job ADD COLUMN kind TEXT NOT NULL DEFAULT 'run';
-- The branch a job was asked for, when its ref is the commit that branch pointed at.
ALTER TABLE e2e_job ADD COLUMN branch TEXT;
-- The kinds of job a runner said it can do, as a JSON list.
ALTER TABLE e2e_runner ADD COLUMN kinds TEXT NOT NULL DEFAULT '["run"]';

-- The tests `e2e list` found in one commit of the suite, as JSON (`catalog.rs`). Kept apart
-- from `e2e_test`, which holds what reports said and belongs to no branch.
CREATE TABLE e2e_catalog (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    commit_sha TEXT NOT NULL,
    directory TEXT NOT NULL,
    git_ref TEXT NOT NULL,
    job_id INTEGER REFERENCES e2e_job (id) ON DELETE SET NULL,
    tests TEXT NOT NULL,
    listed_at TEXT NOT NULL,
    UNIQUE (project_id, commit_sha, directory)
);
"#,
    // Runners find the suites on the commit themselves (`docs/e2e-jobs.md` → "Finding the suites").
    r#"
-- The folder of the suite a run is for, relative to the repository's root ('' for the root), when
-- its tests were picked from a listing; NULL: the runner finds the suite on the commit.
ALTER TABLE e2e_job ADD COLUMN suite TEXT;
"#,
    // An empty install command: the runner picks it from the lockfile (`docs/e2e-jobs.md` →
    // "Finding the suites"). "npm ci" was only the default, and the lockfile picks it wherever
    // it still fits.
    r#"
UPDATE e2e_settings SET install_command = '' WHERE install_command = 'npm ci';
"#,    r#"
-- Organizations (TEAM-54): what was here belongs to organization 1. No default, so that a write
-- which forgets the organization cannot land in the first one.
ALTER TABLE e2e_runner ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE e2e_runner SET org_id = 1;
"#,
    r#"
-- Organizations (TEAM-54), second step. A version from before organizations may have run on this
-- database after the first step, during a rollback: what it wrote gets organization 1 here. From
-- now on a row without an organization is refused.
UPDATE e2e_runner SET org_id = 1 WHERE org_id IS NULL;
CREATE TRIGGER e2e_runner_needs_org BEFORE INSERT ON e2e_runner WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'e2e_runner needs an organization'); END;
CREATE TRIGGER e2e_runner_keeps_org BEFORE UPDATE OF org_id ON e2e_runner WHEN NEW.org_id IS NULL
BEGIN SELECT RAISE(ABORT, 'e2e_runner needs an organization'); END;
"#,
    // Roll forward only: a version from before this one upserts `ON CONFLICT (id)`, which no
    // longer names a key of `e2e_runner`, so its runners could neither announce themselves nor take work.
    r#"
-- A runner's id belongs to the organization it works for (TEAM-62): two organizations may each
-- have a runner called `ci`, and the same machine may work for both with a token of each. Until
-- now the id was the instance's. Runners already out there keep their ids, in the organization
-- they last worked for; they need no new version. `org_id` cannot be empty, as the triggers of
-- the old table made sure, and nothing points at this table, so a plain rebuild does.
CREATE TABLE e2e_runner_next (
    org_id INTEGER NOT NULL REFERENCES organization (id),
    id TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    projects TEXT,
    interactive INTEGER NOT NULL DEFAULT 1,
    pinned_only INTEGER NOT NULL DEFAULT 0,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL,
    shared INTEGER NOT NULL DEFAULT 0,
    kinds TEXT NOT NULL DEFAULT '["run"]',
    PRIMARY KEY (org_id, id)
);
INSERT INTO e2e_runner_next (org_id, id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds)
SELECT org_id, id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds FROM e2e_runner;
DROP TABLE e2e_runner;
ALTER TABLE e2e_runner_next RENAME TO e2e_runner;
"#,
    r#"
-- The recordings of old runs go after 30 days (TEAM-63): the cleanup finds them by kind and by
-- when they came, and notes each path it removed, so that a page says that file was removed
-- rather than never sent.
CREATE INDEX e2e_artifact_by_kind_created ON e2e_artifact (kind, created_at);
CREATE TABLE e2e_artifact_removed (
    run_id INTEGER NOT NULL REFERENCES e2e_run (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    removed_at TEXT NOT NULL,
    PRIMARY KEY (run_id, path)
);
"#,
    r#"
-- The files of test runs count against their organization's storage quota (TEAM-63), besides its
-- attachments (`services::storage`). `e2e_storage.used_bytes` is a running total of each
-- organization's artifacts, kept by triggers however the row comes or goes: an upload, a replaced
-- file, a run or project deleted with everything in it, the cleanup of old recordings. The module
-- keeps its own total, so this needs no table of a newer core. The artifact keeps its organization
-- in `org_id`, filled in when it is written: by the time it goes with its run and project, those
-- are gone and could no longer say whose it was.
CREATE TABLE e2e_storage (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    used_bytes INTEGER NOT NULL DEFAULT 0
);
ALTER TABLE e2e_artifact ADD COLUMN org_id INTEGER REFERENCES organization (id);
UPDATE e2e_artifact SET org_id = (SELECT p.org_id FROM e2e_run r JOIN project p ON p.id = r.project_id WHERE r.id = e2e_artifact.run_id);
INSERT INTO e2e_storage (org_id, used_bytes)
SELECT org_id, sum(size) FROM e2e_artifact WHERE org_id IN (SELECT id FROM organization) GROUP BY org_id;
CREATE TRIGGER e2e_artifact_counted AFTER INSERT ON e2e_artifact BEGIN
    UPDATE e2e_artifact SET org_id = (SELECT p.org_id FROM e2e_run r JOIN project p ON p.id = r.project_id WHERE r.id = NEW.run_id)
    WHERE id = NEW.id AND org_id IS NULL;
    INSERT OR IGNORE INTO e2e_storage (org_id) SELECT org_id FROM e2e_artifact WHERE id = NEW.id AND org_id IS NOT NULL;
    UPDATE e2e_storage SET used_bytes = used_bytes + NEW.size WHERE org_id = (SELECT org_id FROM e2e_artifact WHERE id = NEW.id);
END;
CREATE TRIGGER e2e_artifact_uncounted AFTER DELETE ON e2e_artifact WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE e2e_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE org_id = OLD.org_id;
END;
-- Filling in `org_id` above starts from NULL and counts nothing here: the insert counted it.
CREATE TRIGGER e2e_artifact_recounted AFTER UPDATE OF size, org_id ON e2e_artifact WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE e2e_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE org_id = OLD.org_id;
    INSERT OR IGNORE INTO e2e_storage (org_id) SELECT NEW.org_id WHERE NEW.org_id IS NOT NULL;
    UPDATE e2e_storage SET used_bytes = used_bytes + NEW.size WHERE org_id = NEW.org_id;
END;
"#,
    // Explorations (TEAM-25, `docs/e2e-jobs.md` → "Exploring the app"): a runner explores the app
    // at the project's address toward a goal a person typed, with `e2e explore`, and the report's
    // record of it comes back with the run.
    r#"
-- The address of the app an exploration opens: a project administrator sets it; NULL: none.
ALTER TABLE e2e_settings ADD COLUMN app_url TEXT;
-- What an 'explore' job explores: the goal as typed, and the address as it was when it was asked for.
ALTER TABLE e2e_job ADD COLUMN goal TEXT;
ALTER TABLE e2e_job ADD COLUMN app_url TEXT;
-- The report's `run.explore` as it came (goal, budgets, why it ended, summary, steps, findings), as
-- JSON; NULL for a run that explored nothing.
ALTER TABLE e2e_run ADD COLUMN explore TEXT;
"#,
    // An exploration with the organization's model (TEAM-27, `docs/e2e-jobs.md` → "Exploring the
    // app"): the runner is handed the model and key an owner set in the agents settings, and what
    // the model cost counts toward the organization's monthly cap.
    r#"
-- The model the job asked for, or the one its runner was handed; NULL: the suite's own.
ALTER TABLE e2e_job ADD COLUMN model TEXT;
-- The provider whose key (the organization's) went to the runner with the job; NULL: none went.
ALTER TABLE e2e_job ADD COLUMN model_provider TEXT;
-- What the job's model cost the organization's key, from the report's tokens, once it arrived.
ALTER TABLE e2e_job ADD COLUMN model_cost_usd REAL;
-- The session the exploration starts signed in as (`e2e explore --session`); NULL: none.
ALTER TABLE e2e_job ADD COLUMN session TEXT;
"#,
    // Explorations started signed in, and findings filed as issues (TEAM-28 follow-up,
    // `docs/e2e-jobs.md` → "Exploring the app").
    r#"
-- A setup test (`kind: "setup"` in the report): a sign-in that saves a session. An exploration
-- started signed in (`e2e explore --session`) runs one before it explores, and stays an
-- exploration. Results stored before this are told by the framework's convention for the file of
-- a setup test: `.setup.` in its name, as in `setup/owner.setup.e2e.ts`.
ALTER TABLE e2e_result ADD COLUMN setup INTEGER NOT NULL DEFAULT 0;
UPDATE e2e_result SET setup = 1 WHERE test_id IN (
    SELECT id FROM e2e_test WHERE replace(file, rtrim(file, replace(file, '/', '')), '') LIKE '%.setup.%'
);
-- A run is an exploration when an 'explore' job produced it; that is asked of every run listed.
CREATE INDEX e2e_job_by_run ON e2e_job (run_id) WHERE run_id IS NOT NULL;
-- The issue a finding of an exploration was filed as. `finding_key` is the finding's `id` in the
-- record the run keeps (`e2e_run.explore`), else `#` and its index. An issue that is deleted takes
-- its row with it, so the finding can be filed again.
CREATE TABLE e2e_finding_issue (
    run_id INTEGER NOT NULL REFERENCES e2e_run (id) ON DELETE CASCADE,
    finding_key TEXT NOT NULL,
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    created_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    UNIQUE (run_id, finding_key)
);
CREATE INDEX e2e_finding_issue_by_issue ON e2e_finding_issue (issue_id);
"#,
    // Scenarios: e2e tests made from an exploration, verified on a runner and delivered as a pull
    // request (TEAM-30, `docs/e2e-jobs.md` → "Scenarios from an exploration").
    r#"
-- The exploration (its run) a 'scenarios' job made its tests from; NULL for another kind of job.
ALTER TABLE e2e_job ADD COLUMN source_run_id INTEGER REFERENCES e2e_run (id) ON DELETE SET NULL;
-- The folder of the suite the tests go into, relative to the suite's own ('' for the suite's folder).
ALTER TABLE e2e_job ADD COLUMN scenario_folder TEXT;
-- The folder of the suite, relative to the repository's root, the runner verified the tests in:
-- set when it sent their report.
ALTER TABLE e2e_job ADD COLUMN scenario_suite TEXT;
-- The pull request of the verified tests: 'opening', 'opened', 'failed', or 'none' (none verified).
ALTER TABLE e2e_job ADD COLUMN pull_request_state TEXT;
ALTER TABLE e2e_job ADD COLUMN pull_request_url TEXT;
ALTER TABLE e2e_job ADD COLUMN pull_request_number INTEGER;
ALTER TABLE e2e_job ADD COLUMN pull_request_branch TEXT;
ALTER TABLE e2e_job ADD COLUMN pull_request_error TEXT;
CREATE INDEX e2e_job_by_source_run ON e2e_job (source_run_id) WHERE source_run_id IS NOT NULL;
-- One test of a 'scenarios' job, in the order of its files: what it was made from (a step's index
-- or a finding's key), its file relative to the suite's folder, its title, its code (the test's
-- block of the file) and how its verification went.
CREATE TABLE e2e_scenario (
    job_id INTEGER NOT NULL REFERENCES e2e_job (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    kind TEXT NOT NULL,
    step INTEGER,
    finding_key TEXT,
    file TEXT NOT NULL,
    title TEXT NOT NULL,
    code TEXT NOT NULL,
    verdict TEXT NOT NULL DEFAULT 'pending',
    reason TEXT,
    PRIMARY KEY (job_id, position)
);
"#,
    // Explorations and scenarios for any repository, and for a project with only an app (TEAM-24,
    // `docs/e2e-jobs.md` → "Without a suite in the repository"): a runner explores in a suite of its
    // own made from team-hub's scaffold, and the tests made from an exploration bring that suite
    // into a repository that has none.
    r#"
-- The project's named test accounts, as JSON: [{"name", "usernameSecret", "passwordSecret"}], each
-- naming two of the project's secrets.
ALTER TABLE e2e_settings ADD COLUMN accounts TEXT NOT NULL DEFAULT '[]';
-- The job may need a suite the runner makes itself: the project has no repository (the job then
-- has an empty repo and ref), or nothing shows yet that its repository has a suite. Only a runner
-- that says it makes one ('own-suite') is handed such a job.
ALTER TABLE e2e_job ADD COLUMN own_suite INTEGER NOT NULL DEFAULT 0;
-- A 'scenarios' job whose runner found no suite in the repository and verified the tests in one
-- it made from team-hub's scaffold: the pull request adds that suite with them.
ALTER TABLE e2e_job ADD COLUMN scenario_scaffold INTEGER NOT NULL DEFAULT 0;
"#,
    // A 'scenarios' job keeps the scaffold its runner was handed, so that its pull request adds the
    // suite the tests were verified in, whatever the project's settings say by then (TEAM-63).
    r#"
-- The folder of the repository team-hub's own suite went into, and its test accounts as JSON
-- ([{"name", "usernameSecret", "passwordSecret"}]), as the last claim of the job handed them.
-- Both are NULL for a job claimed before they were kept: the project's settings stand in.
ALTER TABLE e2e_job ADD COLUMN scaffold_folder TEXT;
ALTER TABLE e2e_job ADD COLUMN scaffold_accounts TEXT;
-- The runner of an exploration or a 'scenarios' job said it found the repository's own suite and
-- ran in it (TEAM-63): the job shows that the repository has a suite (`jobs::known_suite`).
ALTER TABLE e2e_job ADD COLUMN repo_suite INTEGER NOT NULL DEFAULT 0;
"#,
    // The project's step library (TEAM-84, `docs/e2e-jobs.md` → "The step library"): steps of
    // explorations saved once, without duplicates, each change kept as a version.
    r#"
-- A step of the project's library: 'act', an instruction the agent carries out, or 'sign_in', the
-- one built-in login step of the project (`library::ensure_sign_in`), whose text may change but
-- which is never deleted. `version` counts its changes from 1; the exploration step it was first
-- saved from, when it was one, is (`source_run_id`, `source_step_index`).
CREATE TABLE e2e_library_step (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    instruction TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    source_run_id INTEGER REFERENCES e2e_run (id) ON DELETE SET NULL,
    source_step_index INTEGER,
    created_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX e2e_library_step_by_project ON e2e_library_step (project_id, id);
CREATE UNIQUE INDEX e2e_library_step_sign_in ON e2e_library_step (project_id) WHERE kind = 'sign_in';
-- A run deleted sets `source_run_id` of the steps saved from it to NULL: found by this index.
CREATE INDEX e2e_library_step_by_source_run ON e2e_library_step (source_run_id) WHERE source_run_id IS NOT NULL;
-- Every version of a library step, the first included, as it was saved and by whom.
CREATE TABLE e2e_library_step_revision (
    id INTEGER PRIMARY KEY,
    step_id INTEGER NOT NULL REFERENCES e2e_library_step (id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    instruction TEXT NOT NULL,
    author_id INTEGER REFERENCES user (id) ON DELETE SET NULL,
    author_label TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (step_id, version)
);
"#,
    // A scenario composed in team-hub of the steps of the project's library runs on a runner in
    // team-hub's own suite (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"): the job keeps the
    // test team-hub wrote for it, handed with each claim, and the names of the secrets its steps use.
    r#"
-- A file a 'scenario-run' job hands its runner, by its path relative to team-hub's own suite: the
-- test of the scenario ('tests/scenario.e2e.ts'), and 'secret-names.json', the JSON list of the
-- secrets its steps name, which the run's config registers. No secret's value is in either.
CREATE TABLE e2e_job_file (
    job_id INTEGER NOT NULL REFERENCES e2e_job (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    code TEXT NOT NULL,
    PRIMARY KEY (job_id, path)
);
"#,
    // Scenarios composed in team-hub of the steps of the project's library, their runs and the
    // result of each step of a run (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario").
    r#"
-- A scenario of the project's library: a name, a description, and its steps in order.
CREATE TABLE e2e_library_scenario (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    created_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX e2e_library_scenario_by_project ON e2e_library_scenario (project_id, id);
-- A step of a scenario: a step of the library, always in its latest version, at `position` (1..n,
-- contiguous, rewritten on every save), and for the login step the test account it signs in as.
-- `step_id` has no ON DELETE: a step a scenario uses is not deleted (`library::delete_step`
-- refuses it), and the default NO ACTION, unlike RESTRICT, is checked at the end of a statement,
-- so deleting the project deletes its scenarios and its library together.
CREATE TABLE e2e_library_scenario_step (
    scenario_id INTEGER NOT NULL REFERENCES e2e_library_scenario (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    step_id INTEGER NOT NULL REFERENCES e2e_library_step (id),
    account TEXT,
    PRIMARY KEY (scenario_id, position)
);
CREATE INDEX e2e_library_scenario_step_by_step ON e2e_library_scenario_step (step_id);
-- The 'scenario-run' job that ran a scenario.
CREATE TABLE e2e_library_scenario_run (
    job_id INTEGER PRIMARY KEY REFERENCES e2e_job (id) ON DELETE CASCADE,
    scenario_id INTEGER NOT NULL REFERENCES e2e_library_scenario (id) ON DELETE CASCADE
);
CREATE INDEX e2e_library_scenario_run_by_scenario ON e2e_library_scenario_run (scenario_id, job_id);
-- Each step of a scenario's run, as it was when the run started (its library step and version,
-- title and account), and how it went once the report arrived: `status` NULL until then.
CREATE TABLE e2e_library_run_step (
    job_id INTEGER NOT NULL REFERENCES e2e_job (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    step_id INTEGER REFERENCES e2e_library_step (id) ON DELETE SET NULL,
    step_version INTEGER NOT NULL,
    title TEXT NOT NULL,
    account TEXT,
    status TEXT,
    started_at TEXT,
    duration_ms INTEGER,
    error_code TEXT,
    error TEXT,
    PRIMARY KEY (job_id, position)
);
CREATE INDEX e2e_library_run_step_by_step ON e2e_library_run_step (step_id) WHERE step_id IS NOT NULL;
"#,
    // Test accounts with a login and a password of their own (TEAM-89, `docs/e2e-jobs.md` →
    // "Without a suite in the repository"): `e2e_settings.accounts` holds [{"name", "login"}] and each
    // password is sealed for its account (`settings::account_key`). The accounts of the old shape are
    // turned into the new one by `settings::migrate_accounts`, which keeps the secrets they named.
    r#"
-- A secret of the project that held a test account's user name or password before accounts had
-- their own: no account uses it any more, and it is shown as such until a person removes it.
CREATE TABLE e2e_former_account_secret (
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    PRIMARY KEY (project_id, name)
);
"#,
    // Test files (TEAM-89, `docs/e2e-jobs.md` → "Test files"): files a project keeps for its
    // scenarios, which the built-in upload step of the library uploads on the runner.
    r#"
-- A file of a project's tests: its name (also its name under `fixtures/` on the runner), media type,
-- size and SHA-256 as uploaded, and where its bytes are, under <data>/e2e-test-files/<project id>/<stored>,
-- a name made here. Its size counts toward the organization's storage quota, kept in `org_id` like
-- `e2e_artifact`'s. Test files never expire.
CREATE TABLE e2e_test_file (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    org_id INTEGER REFERENCES organization (id),
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    stored TEXT NOT NULL,
    uploaded_by INTEGER REFERENCES user (id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    UNIQUE (project_id, name COLLATE NOCASE)
);
CREATE TRIGGER e2e_test_file_counted AFTER INSERT ON e2e_test_file BEGIN
    UPDATE e2e_test_file SET org_id = (SELECT org_id FROM project WHERE id = NEW.project_id) WHERE id = NEW.id AND org_id IS NULL;
    INSERT OR IGNORE INTO e2e_storage (org_id) SELECT org_id FROM e2e_test_file WHERE id = NEW.id AND org_id IS NOT NULL;
    UPDATE e2e_storage SET used_bytes = used_bytes + NEW.size WHERE org_id = (SELECT org_id FROM e2e_test_file WHERE id = NEW.id);
END;
CREATE TRIGGER e2e_test_file_uncounted AFTER DELETE ON e2e_test_file WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE e2e_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE org_id = OLD.org_id;
END;
-- Filling in `org_id` above starts from NULL and counts nothing here: the insert counted it.
CREATE TRIGGER e2e_test_file_recounted AFTER UPDATE OF size, org_id ON e2e_test_file WHEN OLD.org_id IS NOT NULL BEGIN
    UPDATE e2e_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE org_id = OLD.org_id;
    INSERT OR IGNORE INTO e2e_storage (org_id) SELECT NEW.org_id WHERE NEW.org_id IS NOT NULL;
    UPDATE e2e_storage SET used_bytes = used_bytes + NEW.size WHERE org_id = NEW.org_id;
END;
-- The project's one built-in upload step (`library::ensure_built_in`), beside its login step:
-- `e2e_library_step.kind` has no CHECK, so 'upload' is stored as it is.
CREATE UNIQUE INDEX e2e_library_step_upload ON e2e_library_step (project_id) WHERE kind = 'upload';
-- The test file the upload step of a scenario uploads. No ON DELETE: a file a scenario uses is not
-- deleted (`test_files::delete`), and NO ACTION is checked at the end of a statement, so deleting
-- the project deletes its scenarios and its files together.
ALTER TABLE e2e_library_scenario_step ADD COLUMN test_file_id INTEGER REFERENCES e2e_test_file (id);
CREATE INDEX e2e_library_scenario_step_by_test_file ON e2e_library_scenario_step (test_file_id) WHERE test_file_id IS NOT NULL;
-- The name of the file an upload step of a scenario's run uploaded, as it was when the run started.
ALTER TABLE e2e_library_run_step ADD COLUMN test_file TEXT;
-- The test files a 'scenario-run' job hands its runner, as they were when it was queued: the runner
-- downloads each (`GET /jobs/{id}/test-files/{fileId}`) and checks its size and SHA-256. A file
-- deleted once the job has ended takes its rows with it; one an open job needs is not deleted.
CREATE TABLE e2e_job_test_file (
    job_id INTEGER NOT NULL REFERENCES e2e_job (id) ON DELETE CASCADE,
    file_id INTEGER NOT NULL REFERENCES e2e_test_file (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    PRIMARY KEY (job_id, file_id)
);
CREATE INDEX e2e_job_test_file_by_file ON e2e_job_test_file (file_id);
"#,
    r#"
-- The expected result of a scenario (TEAM-89): one of the project's test files, compared by content
-- with what the app offered for download in each run, and the step of the scenario that downloads it
-- (NULL: the last step). A file a scenario expects is not deleted (`test_files::delete_file`); SET
-- NULL lets an organization's deletion take its test files before its projects and their scenarios.
ALTER TABLE e2e_library_scenario ADD COLUMN expected_file_id INTEGER REFERENCES e2e_test_file (id) ON DELETE SET NULL;
ALTER TABLE e2e_library_scenario ADD COLUMN download_position INTEGER;
-- The check of a scenario's run against its expected file, as the scenario was when the run started:
-- the file (its name, SHA-256 and where its bytes are, a name made by `test_files`), the step that
-- downloads; the download the report named (`library_scenarios::record_step_results`); and once the
-- job has ended the outcome (`result_check`): matches, differs, missing (no file was downloaded, or
-- no report came) or unreadable, with what differs as a JSON list of texts, and the artifact compared.
CREATE TABLE e2e_scenario_run_check (
    job_id INTEGER PRIMARY KEY REFERENCES e2e_job (id) ON DELETE CASCADE,
    expected_file_id INTEGER REFERENCES e2e_test_file (id) ON DELETE SET NULL,
    expected_name TEXT NOT NULL,
    expected_sha256 TEXT NOT NULL,
    expected_stored TEXT NOT NULL,
    download_position INTEGER NOT NULL,
    download_path TEXT,
    download_redaction TEXT,
    outcome TEXT,
    differences TEXT NOT NULL DEFAULT '[]',
    download_artifact_id INTEGER REFERENCES e2e_artifact (id) ON DELETE SET NULL,
    checked_at TEXT
);
-- Found by the file and the artifact they name, for a file or an artifact deleted (SET NULL).
CREATE INDEX e2e_library_scenario_by_expected_file ON e2e_library_scenario (expected_file_id);
CREATE INDEX e2e_scenario_run_check_by_expected_file ON e2e_scenario_run_check (expected_file_id);
CREATE INDEX e2e_scenario_run_check_by_artifact ON e2e_scenario_run_check (download_artifact_id);
"#,
    r#"
-- When the comparison of a run's check with its expected file started (`result_check::compare_job`).
-- A check started and never decided was being compared when the server stopped, perhaps because the
-- comparison took it down: it is decided as unreadable when the server starts, never compared again.
ALTER TABLE e2e_scenario_run_check ADD COLUMN compare_started_at TEXT;
"#,
    r#"
-- What the next exploration starts with (TEAM-29, `brief.rs`): `without_brief`, the person asked for
-- an exploration without the knowledge of earlier runs; `brief`, that knowledge as the runner that
-- claimed the job was handed it for the exploring agent (the titles of the project's library steps
-- and its known findings, redacted), made anew at each claim. NULL: none was handed (asked for none,
-- nothing known yet, or a runner that takes none).
ALTER TABLE e2e_job ADD COLUMN without_brief INTEGER NOT NULL DEFAULT 0;
ALTER TABLE e2e_job ADD COLUMN brief TEXT;
"#,
    r#"
-- Known paths that may no longer work (TEAM-29, `stale.rs`): `verdict_at`, when the newest use of the
-- library step that ended with a verdict on it (passed or failed, in a scenario's run or an
-- exploration) happened; `stale_at` and `stale_run_id`, when that use failed and in which run, while
-- it did. A use older than `verdict_at` changes nothing, so a report that arrives late cannot undo a
-- newer one. Neither touches `version` or `updated_at`: the mark is no change of the step.
ALTER TABLE e2e_library_step ADD COLUMN verdict_at TEXT;
ALTER TABLE e2e_library_step ADD COLUMN stale_at TEXT;
ALTER TABLE e2e_library_step ADD COLUMN stale_run_id INTEGER REFERENCES e2e_run (id) ON DELETE SET NULL;
-- A run deleted sets `stale_run_id` of the steps whose failed use it was to NULL: found by this index.
CREATE INDEX e2e_library_step_by_stale_run ON e2e_library_step (stale_run_id) WHERE stale_run_id IS NOT NULL;
"#,
    // The scenarios' runs before the marks were kept leave theirs (`stale::BACKFILL`).
    crate::stale::BACKFILL,
    r#"
-- An exploration's budgets (TEAM-133, `e2e explore --max-steps` and `--timeout`): the steps it takes
-- at most and its time limit in ms. NULL: e2e's defaults (8 steps, 600000 ms).
ALTER TABLE e2e_job ADD COLUMN max_steps INTEGER;
ALTER TABLE e2e_job ADD COLUMN timeout_ms INTEGER;
"#,
    r#"
-- Whose model an exploration runs on (TEAM-134): 'codex-login', the requester's own Codex (ChatGPT)
-- sign-in on their desktop app, which hands the organization nothing and is charged nothing. NULL: the
-- organization's model, as before (or the suite's own).
ALTER TABLE e2e_job ADD COLUMN model_source TEXT;
"#,
    r#"
-- Storage nodes (`storage_nodes.rs`): Linux servers reached over SSH, where recordings are kept
-- instead of under the data directory, chosen by a rule the instance's operator sets. The key the
-- server signs in with is a sealed secret (`e2e_storage_node:<id>:key`), never a column.
CREATE TABLE e2e_storage_node (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 22,
    username TEXT NOT NULL,
    -- The folder the recordings go into, a folder per run inside it.
    root_path TEXT NOT NULL,
    -- The fingerprint of the host key the operator confirmed (`SHA256:…`): no other is talked to.
    host_key_sha256 TEXT NOT NULL,
    -- What the mover leaves free on the node's disk, when its SFTP server says what is free.
    reserve_bytes INTEGER NOT NULL DEFAULT 0,
    -- A node switched off takes no new recordings; those on it are still served and removed.
    enabled INTEGER NOT NULL DEFAULT 1,
    last_ok_at TEXT,
    last_error TEXT,
    -- After a failure the node is tried again from then on; NULL: whenever there is work.
    retry_after TEXT,
    -- The host key the node showed when it was not the confirmed one, until the operator confirms one again.
    host_key_seen TEXT,
    created_at TEXT NOT NULL
);
-- Where an artifact's bytes are: NULL, under the data directory; else on that node, under the same
-- run folder and name. Only recordings ever move.
ALTER TABLE e2e_artifact ADD COLUMN node_id INTEGER REFERENCES e2e_storage_node (id);
CREATE INDEX e2e_artifact_by_node ON e2e_artifact (node_id) WHERE node_id IS NOT NULL;
CREATE INDEX e2e_artifact_local_recordings ON e2e_artifact (id) WHERE node_id IS NULL AND kind = 'video';
-- The node an organization's recordings go to. No row: the instance's default (the setting
-- `e2e:default_storage_node`, none: the data directory); a row with no node: the data directory.
CREATE TABLE e2e_org_storage_node (
    org_id INTEGER PRIMARY KEY REFERENCES organization (id) ON DELETE CASCADE,
    node_id INTEGER REFERENCES e2e_storage_node (id)
);
-- Files on nodes whose rows are gone, to be removed there. A trigger fills it however the row goes
-- (the cleanup of old recordings, a replaced upload, a run, project or organization deleted), so no
-- way of deleting needs to know about nodes; the removal worker empties it.
CREATE TABLE e2e_storage_node_removal (
    id INTEGER PRIMARY KEY,
    node_id INTEGER NOT NULL REFERENCES e2e_storage_node (id),
    run_id INTEGER NOT NULL,
    stored TEXT NOT NULL,
    queued_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE INDEX e2e_storage_node_removal_by_node ON e2e_storage_node_removal (node_id, id);
CREATE TRIGGER e2e_artifact_removed_from_node AFTER DELETE ON e2e_artifact WHEN OLD.node_id IS NOT NULL BEGIN
    INSERT INTO e2e_storage_node_removal (node_id, run_id, stored, queued_at)
    VALUES (OLD.node_id, OLD.run_id, OLD.stored, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
END;
"#,
    r#"
-- What each project's files take, and the limits the instance's operator sets for it (`limits.rs`,
-- docs/architecture.md → "Storage and quotas"). `e2e_project_storage.used_bytes` is a running total
-- of the project's artifacts and test files, kept by triggers beside the organization's total in
-- `e2e_storage`, however a row comes or goes. The artifact keeps its project in `project_id`, filled
-- in when it is written, as it keeps `org_id`: by the time it goes with its run, the run is gone and
-- could no longer say whose it was. No REFERENCES on it: the run's own reference already ties the
-- row to the project, and deleting the project deletes both in one statement.
ALTER TABLE e2e_artifact ADD COLUMN project_id INTEGER;
UPDATE e2e_artifact SET project_id = (SELECT r.project_id FROM e2e_run r WHERE r.id = e2e_artifact.run_id);
CREATE TABLE e2e_project_storage (
    project_id INTEGER PRIMARY KEY REFERENCES project (id) ON DELETE CASCADE,
    used_bytes INTEGER NOT NULL DEFAULT 0
);
INSERT INTO e2e_project_storage (project_id, used_bytes)
SELECT p.id, (SELECT coalesce(sum(size), 0) FROM e2e_artifact a WHERE a.project_id = p.id) + (SELECT coalesce(sum(size), 0) FROM e2e_test_file f WHERE f.project_id = p.id)
FROM project p WHERE true;
-- The operator's limits of one project. NULL: the project has no quota of its own (only the
-- organization's applies), and the instance's default per file and per run.
CREATE TABLE e2e_project_limit (
    project_id INTEGER PRIMARY KEY REFERENCES project (id) ON DELETE CASCADE,
    quota_bytes INTEGER,
    max_file_bytes INTEGER,
    max_run_bytes INTEGER
);
-- These run beside the triggers that keep `e2e_storage`, in no set order, so each finds the project
-- from the run itself rather than from what another trigger wrote. Filling in `project_id` changes
-- no size and fires nothing here.
CREATE TRIGGER e2e_artifact_project_counted AFTER INSERT ON e2e_artifact BEGIN
    UPDATE e2e_artifact SET project_id = (SELECT project_id FROM e2e_run WHERE id = NEW.run_id) WHERE id = NEW.id AND project_id IS NULL;
    INSERT OR IGNORE INTO e2e_project_storage (project_id) SELECT project_id FROM e2e_run WHERE id = NEW.run_id;
    UPDATE e2e_project_storage SET used_bytes = used_bytes + NEW.size WHERE project_id = (SELECT project_id FROM e2e_run WHERE id = NEW.run_id);
END;
CREATE TRIGGER e2e_artifact_project_uncounted AFTER DELETE ON e2e_artifact WHEN OLD.project_id IS NOT NULL BEGIN
    UPDATE e2e_project_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE project_id = OLD.project_id;
END;
CREATE TRIGGER e2e_artifact_project_recounted AFTER UPDATE OF size ON e2e_artifact WHEN OLD.project_id IS NOT NULL BEGIN
    UPDATE e2e_project_storage SET used_bytes = max(0, used_bytes - OLD.size + NEW.size) WHERE project_id = OLD.project_id;
END;
CREATE TRIGGER e2e_test_file_project_counted AFTER INSERT ON e2e_test_file BEGIN
    INSERT OR IGNORE INTO e2e_project_storage (project_id) VALUES (NEW.project_id);
    UPDATE e2e_project_storage SET used_bytes = used_bytes + NEW.size WHERE project_id = NEW.project_id;
END;
CREATE TRIGGER e2e_test_file_project_uncounted AFTER DELETE ON e2e_test_file BEGIN
    UPDATE e2e_project_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE project_id = OLD.project_id;
END;
CREATE TRIGGER e2e_test_file_project_recounted AFTER UPDATE OF size, project_id ON e2e_test_file BEGIN
    UPDATE e2e_project_storage SET used_bytes = max(0, used_bytes - OLD.size) WHERE project_id = OLD.project_id;
    INSERT OR IGNORE INTO e2e_project_storage (project_id) VALUES (NEW.project_id);
    UPDATE e2e_project_storage SET used_bytes = used_bytes + NEW.size WHERE project_id = NEW.project_id;
END;
"#,
    r#"
-- An exploration on its requester's own sign-in that its runner gave back (TEAM-156, `POST
-- /jobs/{id}/release`): how many times it was given back (the third time it fails instead), and why
-- it waits and until when, as the runner said, while it is queued again. A claim clears the last two.
ALTER TABLE e2e_job ADD COLUMN released_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE e2e_job ADD COLUMN waiting_reason TEXT;
ALTER TABLE e2e_job ADD COLUMN waiting_until TEXT;
-- Until when the desktop app's Codex (ChatGPT) sign-in is at its usage limit, as its last claim said
-- (`codexLimitedUntil`); NULL: it said nothing of a limit.
ALTER TABLE e2e_runner ADD COLUMN codex_limited_until TEXT;
"#,
    r#"
-- The tests of a `scenarios` job are verified in batches (TEAM-162), each a claim and an `e2e run` of
-- its own, so each signs in anew: a session saved once does not outlive an app's short-lived token.
-- The batch of each test (from 1), set when the job starts; the batch the job's last claim handed
-- (NULL: claimed before batches, which handed every test, all in batch 1); and how many tests a batch
-- of the project holds.
ALTER TABLE e2e_scenario ADD COLUMN batch INTEGER NOT NULL DEFAULT 1;
ALTER TABLE e2e_job ADD COLUMN scenario_batch INTEGER;
ALTER TABLE e2e_settings ADD COLUMN scenario_batch_size INTEGER NOT NULL DEFAULT 10;
"#,
    r#"
-- A job a confined session (TEAM-220, `AuthUser::confined`) asked for: its runner is never given the
-- requester's own GitHub token, which reaches beyond the organization (`jobs::credentials`). Not marked
-- on the run of a scenario, which clones no repository.
-- Rolling back: the previous version ignores the column and starts, but gives such a job what it gives any
-- other. Before it starts, once single sign-on was switched on:
-- UPDATE e2e_job SET state = 'cancelled', finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE confined = 1 AND finished_at IS NULL;
ALTER TABLE e2e_job ADD COLUMN confined INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
-- A runner that signs in with a credential of its own (TEAM-221, the core's `runner_credential`) is
-- nobody's: `user_id` is then NULL. Nothing points at this table, so a plain rebuild does.
-- Rolling back: the previous version starts, but cannot list a runner without a person. Before it starts:
-- DELETE FROM e2e_runner WHERE user_id IS NULL;
CREATE TABLE e2e_runner_next (
    org_id INTEGER NOT NULL REFERENCES organization (id),
    id TEXT NOT NULL,
    user_id INTEGER REFERENCES user (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    projects TEXT,
    interactive INTEGER NOT NULL DEFAULT 1,
    pinned_only INTEGER NOT NULL DEFAULT 0,
    version TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL,
    shared INTEGER NOT NULL DEFAULT 0,
    kinds TEXT NOT NULL DEFAULT '["run"]',
    codex_limited_until TEXT,
    PRIMARY KEY (org_id, id)
);
INSERT INTO e2e_runner_next (org_id, id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds, codex_limited_until)
SELECT org_id, id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds, codex_limited_until FROM e2e_runner;
DROP TABLE e2e_runner;
ALTER TABLE e2e_runner_next RENAME TO e2e_runner;
"#,
];

#[cfg(test)]
mod tests {
    use super::MIGRATIONS;

    /// The name of the file `file` (a column of `e2e_test`) is that of a setup, as the migration that
    /// added `e2e_result.setup` tells the results stored before it.
    const SETUP_NAME: &str = "replace(file, rtrim(file, replace(file, '/', '')), '') LIKE '%.setup.%'";

    #[test]
    fn results_stored_before_setups_were_told_apart_are_setups_by_the_name_of_their_file() {
        assert!(MIGRATIONS.iter().any(|migration| migration.contains(SETUP_NAME)));

        let connection = rusqlite::Connection::open_in_memory().unwrap();
        let is_setup = |file: &str| -> bool { connection.query_row(&format!("SELECT {SETUP_NAME} FROM (SELECT ?1 AS file)"), [file], |row| row.get(0)).unwrap() };

        assert!(is_setup("setup/owner.setup.e2e.ts"));
        assert!(is_setup("auth.setup.ts"));
        assert!(is_setup("a/b/c/admin.setup.e2e.ts"));
        assert!(!is_setup("tests.setup.d/cart.e2e.ts"));
        assert!(!is_setup("tests/setup.e2e.ts"));
        assert!(!is_setup("explore"));
    }
}
