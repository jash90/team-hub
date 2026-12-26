//! A run's id is never given again (TEAM-125). Runners keep a thread for each run they took,
//! keyed by the run's id; a deleted issue whose runs held the highest ids gave those ids to the
//! next runs, and a runner that still remembered one took the new run and left it, claimed.
//! The eleventh migration rebuilds agent_run with AUTOINCREMENT, keeping every run as it was.

use std::sync::Arc;

use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module, ModuleMeta};
use hub_core::{IssuePatch, NewIssue, Role};
use hub_mod_agents::AgentsModule;
use rusqlite::types::Value;
use rusqlite::Connection;

/// The agents module as it was with its first so many migrations: ten before the rebuild, eleven right
/// after it.
struct UpTo(usize);

impl Module for UpTo {
    fn meta(&self) -> ModuleMeta {
        AgentsModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        &AgentsModule.migrations()[..self.0]
    }
}

fn rows(connection: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut statement = connection.prepare(sql).expect("a query");
    let width = statement.column_count();

    statement
        .query_map([], |row| (0..width).map(|index| row.get::<_, Value>(index)).collect())
        .expect("rows")
        .collect::<rusqlite::Result<_>>()
        .expect("rows")
}

/// Everything the module's run tables hold, with `SELECT *` so that the columns' order counts too,
/// and how agent_run's columns are declared.
fn contents(connection: &Connection) -> Vec<Vec<Vec<Value>>> {
    [
        "SELECT * FROM agent_run ORDER BY id",
        "SELECT * FROM agent_run_event ORDER BY id",
        "SELECT * FROM agent_proposal ORDER BY id",
        "SELECT * FROM agent_run_changes ORDER BY run_id",
        "SELECT cid, name, type, \"notnull\", dflt_value, pk FROM pragma_table_info('agent_run') ORDER BY cid",
        "SELECT \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list('agent_run') ORDER BY \"from\"",
    ]
    .iter()
    .map(|sql| rows(connection, sql))
    .collect()
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).expect("a count")
}

fn insert_run(app: &App, issue: i64) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO agent_run (issue_id, project_id, kind, requested_by, created_at) VALUES (?1, 1, 'implement', 1, '2026-12-11T12:00:00Z')",
                [issue],
            )?;

            Ok(tx.last_insert_rowid())
        })
        .expect("a run")
}

/// An owner, the project WEB and the issues WEB-1 to WEB-3, on the application given.
fn seed(app: &App) {
    let new = NewUser { name: "Ada".to_string(), email: "ada@example.com".to_string(), password: None, role: Some(Role::Admin) };
    let user = app.write(Actor::default(), |tx| create_user(tx, FIRST_ORG, OrgRole::Owner, &new)).expect("a user");
    let admin = AuthUser {
        id: user.id,
        name: user.name,
        email: user.email,
        role: Role::Admin,
        org: FIRST_ORG,
        org_role: OrgRole::Owner,
        via_token: false,
        confined: false,
        runner: None,
        through: Vec::new(),
    };
    let project = NewProject {
        key: "WEB".to_string(),
        name: "Web".to_string(),
        description: String::new(),
        board_mode: None,
        is_private: false,
        lead_id: None,
        template: None,
        language: None,
    };

    app.write(admin.actor(), |tx| {
        create_project(tx, &admin, &project)?;

        for summary in ["One", "Two", "Three"] {
            let fields = IssuePatch { summary: Some(summary.to_string()), ..Default::default() };

            create_issue(tx, FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields })?;
        }

        Ok(())
    })
    .expect("WEB-1 to WEB-3");
}

fn directory(name: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-agents-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

#[test]
fn the_ids_of_a_deleted_issues_runs_are_not_given_to_the_next_runs() {
    let directory = directory("run-ids");
    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(AgentsModule)]).expect("the application");

    seed(&app);

    let kept = insert_run(&app, 1);
    let gone = [insert_run(&app, 2), insert_run(&app, 2)];

    // WEB-2 goes, and its runs with it: they held the highest ids.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM issue WHERE id = 2", [])?)).expect("WEB-2 deleted");
    assert_eq!(count(&app, "SELECT count(*) FROM agent_run"), 1);

    let next = insert_run(&app, 3);

    assert!(next > gone[1], "the next run got {next}, an id a deleted run ({:?}) had; the run kept is {kept}", gone);

    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn runs_and_what_hangs_on_them_survive_the_rebuild_and_a_deleted_runs_id_never_comes_back() {
    let directory = directory("run-ids-migration");

    let before = {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(UpTo(10))]).expect("the application before");

        seed(&app);

        app.db
            .write(|tx| {
                tx.execute_batch(
                    "INSERT INTO agent_run (id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name,
                        runner_user_id, runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd,
                        cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name, parent_key, provider,
                        engine, engine_provider) VALUES
                        (1, 1, 1, 'implement', 'Fix it', 'waiting', 1, 1, 'r-1', 'Mac', 1, '2026-12-01T10:00:00Z', 'gpt-5.5', 'acme/web',
                         'fix-1', 'https://example.com/pull/1', 'Done mostly', 120, 30, 0.25, 0, 1, '2026-12-01T09:00:00Z',
                         '2026-12-01T09:01:00Z', NULL, 'r-1', 'Mac', NULL, NULL, 'codex', 'openai'),
                        (2, NULL, 1, 'intake', '', 'succeeded', 1, 0, 'server', 'Server', NULL, NULL, NULL, NULL, NULL, NULL, NULL,
                         NULL, NULL, NULL, 0, 0, '2026-12-02T09:00:00Z', NULL, '2026-12-02T09:05:00Z', NULL, NULL, 'WEB-1', 'anthropic',
                         'claude-code', NULL),
                        (5, 3, 1, 'refine', '', 'queued', 1, 0, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
                         NULL, NULL, NULL, 1, 0, '2026-12-03T09:00:00Z', NULL, NULL, 'r-2', 'Linux', NULL, NULL, 'claude-code', NULL);
                     INSERT INTO agent_run_event (id, run_id, kind, text, data, actor_id, at) VALUES
                        (1, 1, 'message', 'Looking', '{\"a\":1}', 1, '2026-12-01T09:02:00Z'),
                        (2, 5, 'status', 'Queued', NULL, NULL, '2026-12-03T09:00:00Z');
                     INSERT INTO agent_proposal (id, run_id, kind, payload, preview, state, decided_by, decided_at, note, result, created_at) VALUES
                        (1, 1, 'comment', '{\"body\":\"Hi\"}', NULL, 'rejected', 1, '2026-12-01T11:00:00Z', 'No', NULL, '2026-12-01T10:00:00Z');
                     INSERT INTO agent_run_changes (run_id, body, updated_at) VALUES (5, '{\"commits\":[]}', '2026-12-03T10:30:00Z');",
                )?;

                Ok(())
            })
            .expect("runs, events, proposals and changes");

        app.read(|connection| Ok(contents(connection))).expect("what the tables hold")
    };

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(UpTo(11))]).expect("the application after");

    assert_eq!(app.read(|connection| Ok(contents(connection))).unwrap(), before, "every row and every column as it was");
    assert_eq!(before.iter().take(4).map(Vec::len).collect::<Vec<_>>(), [3, 2, 1, 1]);
    assert_eq!(count(&app, "SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM sqlite_master WHERE name = 'agent_run_next'"), 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name IN ('agent_run_by_issue', 'agent_run_by_state', 'agent_run_by_project')"),
        3,
        "the indexes came back"
    );
    assert_eq!(count(&app, "SELECT count(*) FROM sqlite_master WHERE name = 'agent_run' AND sql LIKE '%AUTOINCREMENT%'"), 1);

    // WEB-3 goes with its run 5, the highest id there was: the next run gets 6, not 5 again.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM issue WHERE id = 3", [])?)).expect("WEB-3 deleted");
    assert_eq!(count(&app, "SELECT count(*) FROM agent_run WHERE id = 5"), 0);
    assert_eq!(
        count(&app, "SELECT (SELECT count(*) FROM agent_run_event) * 10 + (SELECT count(*) FROM agent_run_changes)"),
        10,
        "run 5's event and changes went with it, run 1's event stayed"
    );
    assert_eq!(insert_run(&app, 1), 6);

    // Run 6, now the highest, goes too, and the server starts again, with every later migration: 6 is
    // still taken.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM agent_run WHERE id = 6", [])?)).expect("run 6 deleted");
    drop(app);
    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(AgentsModule)]).expect("the application started again");

    assert_eq!(count(&app, "SELECT count(*) FROM agent_run"), 2);
    assert_eq!(insert_run(&app, 1), 7);

    let _ = std::fs::remove_dir_all(&directory);
}
