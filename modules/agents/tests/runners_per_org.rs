//! A runner's id belongs to its organization (TEAM-62). The migration that makes it so rebuilds
//! `agent_runner`: a runner already out there keeps its id, its person and what it said about itself,
//! in the organization it worked for, and needs no new version.

use std::sync::Arc;

use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{Actor, App, Config, Module, ModuleMeta};
use hub_mod_agents::AgentsModule;
use rusqlite::types::Value;

/// The module as it was before runner ids were each organization's.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        AgentsModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        &AgentsModule.migrations()[..7]
    }
}

const COLUMNS: &str = "id, name, user_id, kinds, projects, version, last_seen_at, interactive, pinned_only, shared, org_id";

fn runners(app: &App) -> Vec<Vec<Value>> {
    app.read(|connection| {
        let mut statement = connection.prepare(&format!("SELECT {COLUMNS} FROM agent_runner ORDER BY org_id, id"))?;
        let width = statement.column_count();
        let rows = statement.query_map([], |row| (0..width).map(|index| row.get::<_, Value>(index)).collect())?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .expect("the runners")
}

#[test]
fn a_runner_keeps_its_id_and_the_same_id_may_then_be_another_organizations_runner() {
    let directory = std::env::temp_dir().join(format!("team-hub-agents-runners-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    let before = {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).expect("the application before");
        let new = NewUser { name: "Ada".to_string(), email: "ada@example.com".to_string(), password: None, role: None };
        app.write(Actor::default(), |tx| create_user(tx, FIRST_ORG, OrgRole::Owner, &new)).expect("a user");
        app.db.write(|tx| Ok(tx.execute(&format!(r#"INSERT INTO agent_runner ({COLUMNS}) VALUES ('r-1', 'Mac', 1, '["implement"]', '["WEB"]', '0.1.0', '2026-12-01T10:00:00Z', 0, 1, 1, 1)"#), [])?)).expect("a runner");

        runners(&app)
    };

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(AgentsModule)]).expect("the application after");

    assert_eq!(runners(&app), before, "the runner as it was");
    assert_eq!(before.len(), 1);

    // Another organization's runner of the same id is another runner; one without an organization
    // is refused, as before.
    let other = app.db.write(|tx| {
        tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?;
        Ok(tx.execute(&format!("INSERT INTO agent_runner ({COLUMNS}) SELECT {} FROM agent_runner", COLUMNS.replace("org_id", "2")), [])?)
    });
    assert_eq!(other.expect("the same id in organization 2"), 1);
    assert_eq!(runners(&app).len(), 2);
    let homeless = app.db.write(|tx| Ok(tx.execute(&format!("INSERT INTO agent_runner ({COLUMNS}) SELECT {} FROM agent_runner WHERE org_id = 1", COLUMNS.replace("org_id", "NULL")), [])?));
    assert!(homeless.is_err());
    let twice = app.db.write(|tx| Ok(tx.execute(&format!("INSERT INTO agent_runner ({COLUMNS}) SELECT {COLUMNS} FROM agent_runner WHERE org_id = 1"), [])?));
    assert!(twice.is_err(), "one id once in an organization");

    let _ = std::fs::remove_dir_all(&directory);
}
