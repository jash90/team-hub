//! The fourth migration rebuilds agent_run so that a run may have no issue: on a tracker that
//! already has runs, nothing they hold may be lost.

use std::sync::Arc;

use hub_app::services::issues::create_issue;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module, ModuleMeta};
use hub_core::{IssuePatch, NewIssue, Role};
use hub_mod_agents::AgentsModule;
use rusqlite::types::Value;
use rusqlite::Connection;

/// The agents module as it was before the fourth migration.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        AgentsModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        &AgentsModule.migrations()[..3]
    }
}

const RUN_COLUMNS: &str = "id, issue_id, project_id, kind, instructions, state, requested_by, shared, runner_id, runner_name, runner_user_id, \
                           runner_seen_at, model, repo, branch, pull_request_url, summary, input_tokens, output_tokens, cost_usd, \
                           cancel_requested, question_pending, created_at, started_at, finished_at, on_runner, on_runner_name";

fn rows(connection: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut statement = connection.prepare(sql).expect("a query");
    let width = statement.column_count();

    statement
        .query_map([], |row| (0..width).map(|index| row.get::<_, Value>(index)).collect())
        .expect("rows")
        .collect::<rusqlite::Result<_>>()
        .expect("rows")
}

/// Everything the module's tables hold, in a fixed order.
fn contents(connection: &Connection) -> Vec<Vec<Vec<Value>>> {
    [
        format!("SELECT {RUN_COLUMNS} FROM agent_run ORDER BY id"),
        "SELECT * FROM agent_run_event ORDER BY id".to_string(),
        "SELECT * FROM agent_proposal ORDER BY id".to_string(),
        "SELECT * FROM agent_run_changes ORDER BY run_id".to_string(),
    ]
    .iter()
    .map(|sql| rows(connection, sql))
    .collect()
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).expect("a count")
}

#[test]
fn runs_and_what_hangs_on_them_survive_the_rebuild_and_a_run_may_then_have_no_issue() {
    let directory = std::env::temp_dir().join(format!("team-hub-agents-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    let before = {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).expect("the application before");
        let new =
            NewUser { name: "Ada".to_string(), email: "ada@example.com".to_string(), password: None, role: Some(Role::Admin) };
        let user = app.write(Actor::default(), |tx| create_user(tx, hub_app::services::orgs::FIRST_ORG, hub_app::services::orgs::OrgRole::Owner, &new)).expect("a user");
        let admin = AuthUser { id: user.id, name: user.name, email: user.email, role: Role::Admin, org: hub_app::services::orgs::FIRST_ORG, org_role: hub_app::services::orgs::OrgRole::Owner, via_token: false, confined: false, runner: None, through: Vec::new() };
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

            for summary in ["One", "Two"] {
                let fields = IssuePatch { summary: Some(summary.to_string()), ..Default::default() };

                create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields })?;
            }

            tx.execute_batch(&format!(
                "INSERT INTO agent_run ({RUN_COLUMNS}) VALUES
                    (1, 1, 1, 'implement', 'Fix it', 'waiting', {id}, 1, 'r-1', 'Mac', {id}, '2026-12-01T10:00:00Z', 'claude-sonnet-5-5',
                     'acme/web', 'fix-1', 'https://example.com/pull/1', 'Done mostly', 120, 30, 0.25, 0, 1, '2026-12-01T09:00:00Z',
                     '2026-12-01T09:01:00Z', NULL, 'r-1', 'Mac'),
                    (2, 2, 1, 'refine', '', 'succeeded', {id}, 0, 'server', 'Server', NULL, NULL, NULL, NULL, NULL, NULL, NULL,
                     NULL, NULL, NULL, 0, 0, '2026-12-02T09:00:00Z', NULL, '2026-12-02T09:05:00Z', NULL, NULL);
                 INSERT INTO agent_run_event (id, run_id, kind, text, data, actor_id, at) VALUES
                    (1, 1, 'message', 'Looking', '{{\"a\":1}}', {id}, '2026-12-01T09:02:00Z'),
                    (2, 2, 'status', 'Asking', NULL, NULL, '2026-12-02T09:01:00Z');
                 INSERT INTO agent_proposal (id, run_id, kind, payload, preview, state, decided_by, decided_at, note, result, created_at) VALUES
                    (1, 1, 'comment', '{{\"body\":\"Hi\"}}', NULL, 'rejected', {id}, '2026-12-01T11:00:00Z', 'No', NULL, '2026-12-01T10:00:00Z'),
                    (2, 2, 'update_fields', '{{}}', '{{\"changes\":[]}}', 'approved', {id}, '2026-12-02T10:00:00Z', NULL, '{{}}', '2026-12-02T09:04:00Z');
                 INSERT INTO agent_run_changes (run_id, body, updated_at) VALUES (1, '{{\"commits\":[]}}', '2026-12-01T10:30:00Z');",
                id = admin.id
            ))?;

            Ok(())
        })
        .expect("runs, events, proposals and changes");

        app.read(|connection| Ok(contents(connection))).expect("what the tables hold")
    };

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(AgentsModule)]).expect("the application after");

    assert_eq!(app.read(|connection| Ok(contents(connection))).unwrap(), before, "every row as it was");
    assert_eq!(before.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 2, 1]);
    assert_eq!(count(&app, "SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM sqlite_master WHERE name LIKE '%_kept' OR name = 'agent_run_next'"), 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name IN ('agent_run_by_issue', 'agent_run_by_state', 'agent_run_by_project')"),
        3
    );

    // A project's run, with the epic a person chose.
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO agent_run (issue_id, project_id, kind, requested_by, created_at, parent_key) VALUES (NULL, 1, 'intake', 1, '2026-12-03T09:00:00Z', 'WEB-1')",
                [],
            )?;

            Ok(())
        })
        .expect("a run without an issue");
    assert_eq!(count(&app, "SELECT count(*) FROM agent_run WHERE issue_id IS NULL AND parent_key = 'WEB-1'"), 1);

    // An issue's runs still go with it, and what hangs on them.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM issue WHERE id = 1", [])?)).expect("WEB-1 deleted");

    assert_eq!(count(&app, "SELECT count(*) FROM agent_run WHERE id = 1"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM agent_run WHERE id IN (2, 3)"), 2);
    assert_eq!(
        count(&app, "SELECT (SELECT count(*) FROM agent_run_event) * 100 + (SELECT count(*) FROM agent_proposal) * 10 + (SELECT count(*) FROM agent_run_changes)"),
        110,
        "the second run's event and proposal are left; the first run's are gone"
    );

    let _ = std::fs::remove_dir_all(&directory);
}
