//! A job knows its project here by its id (TEAM-61): a migration gives each past job the project
//! of its own organization, never one of another organization with the same key.

use std::sync::Arc;

use hub_app::{App, Config, Module, ModuleMeta};
use hub_mod_jira::JiraModule;

const ATTACH: &str = "ALTER TABLE jira_job ADD COLUMN project_id";

/// The migrations before the one that gives a job its project's id.
fn before_attach() -> &'static [&'static str] {
    let migrations = JiraModule.migrations();
    let attach = migrations.iter().position(|sql| sql.contains(ATTACH)).expect("the migration that gives a job its project's id");

    &migrations[..attach]
}

/// The Jira module as it was before that migration.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        JiraModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        before_attach()
    }
}

#[test]
fn a_past_job_gets_the_project_of_its_own_organization() {
    let directory = std::env::temp_dir().join(format!("team-hub-jira-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    // Jira's key of each job, its organization, and the key here of the project it should get.
    let jobs: [(&str, i64, Option<&str>); 8] = [
        // Organization 2 has a project WEB here; organization 1 imported its own Jira's WEB into ABC.
        ("WEB", 1, Some("ABC")),
        ("web", 2, Some("WEB")),
        // Organization 1's DOC and the project it imported from LEGACY are no business of organization 2.
        ("DOC", 1, Some("DOC")),
        ("DOC", 2, None),
        ("LEGACY", 1, Some("OPS")),
        ("LEGACY", 2, None),
        // Organization 2 imported its Jira's APP into MOB.
        ("APP", 2, Some("MOB")),
        ("APP", 1, None),
    ];

    {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).expect("the application before");

        app.db
            .write(|tx| {
                tx.execute("INSERT OR IGNORE INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other', '2026-01-01')", [])?;

                for (key, org_id, remote_key) in [("ABC", 1, Some("WEB")), ("DOC", 1, None), ("OPS", 1, Some("LEGACY")), ("WEB", 2, None), ("MOB", 2, Some("APP"))] {
                    tx.execute("INSERT INTO project (key, name, org_id, created_at) VALUES (?1, ?1, ?2, '2026-01-01')", (key, org_id))?;

                    if let Some(remote_key) = remote_key {
                        tx.execute("INSERT INTO jira_project (project_id, remote_key) VALUES (?1, ?2)", (tx.last_insert_rowid(), remote_key))?;
                    }
                }

                for (key, org_id, _) in &jobs {
                    tx.execute(
                        "INSERT INTO jira_job (kind, project_key, state, step, created_at, finished_at, org_id) VALUES ('api', ?1, 'done', 'finished', '2026-01-01', '2026-01-01', ?2)",
                        (key, org_id),
                    )?;
                }

                Ok(())
            })
            .expect("the jobs before");
    }

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(JiraModule)]).expect("the application after");
    let found: Vec<Option<String>> = app
        .db
        .read(|connection| {
            let mut statement = connection.prepare("SELECT p.key FROM jira_job j LEFT JOIN project p ON p.id = j.project_id ORDER BY j.id")?;
            let keys = statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<Vec<Option<String>>>>()?;

            Ok(keys)
        })
        .expect("the jobs after");
    let expected: Vec<Option<String>> = jobs.iter().map(|(_, _, project)| project.map(str::to_string)).collect();

    assert_eq!(found, expected);

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
