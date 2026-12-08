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

/// The migrations before the one that remembers what was deleted of every tied project.
fn before_every_tie() -> &'static [&'static str] {
    let migrations = JiraModule.migrations();
    let every_tie = migrations.iter().position(|sql| sql.contains("DROP TRIGGER jira_issue_deleted")).expect("the migration for every tie");

    &migrations[..every_tie]
}

/// The Jira module as it was before that migration.
struct BeforeEveryTie;

impl Module for BeforeEveryTie {
    fn meta(&self) -> ModuleMeta {
        JiraModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        before_every_tie()
    }
}

#[test]
fn issues_deleted_before_of_a_project_that_only_reads_jira_are_remembered_unless_made_here() {
    let directory = std::env::temp_dir().join(format!("team-hub-jira-migration-every-tie-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(BeforeEveryTie)]).expect("the application before");

        app.db
            .write(|tx| {
                // ABC reads Jira's WEB, OPS sends its changes to Jira's LEGACY, DOC is not tied.
                for (key, remote_key, write_back) in [("ABC", Some("WEB"), 0), ("OPS", Some("LEGACY"), 1), ("DOC", None, 0)] {
                    tx.execute("INSERT INTO project (key, name, org_id, created_at) VALUES (?1, ?1, 1, '2026-01-01')", [key])?;

                    if let Some(remote_key) = remote_key {
                        tx.execute(
                            "INSERT INTO jira_project (project_id, remote_key, write_back) VALUES (?1, ?2, ?3)",
                            (tx.last_insert_rowid(), remote_key, write_back),
                        )?;
                    }
                }

                let event = |kind: &str, project: &str, key: &str| {
                    tx.execute(
                        "INSERT INTO event (at, kind, project_id, payload, org_id) SELECT '2026-11-20', ?1, id, json_object('key', ?3), 1 FROM project WHERE key = ?2",
                        (kind, project, key),
                    )
                };

                // Read from Jira, then deleted here; ABC-6 after its import was announced, under Jira's key.
                event("issue.deleted", "ABC", "ABC-5")?;
                event("jira.issue", "ABC", "WEB-6")?;
                event("issue.deleted", "ABC", "ABC-6")?;
                // Made here and never read from Jira: Jira's WEB-12 is another issue.
                event("issue.created", "ABC", "ABC-12")?;
                event("issue.deleted", "ABC", "ABC-12")?;
                // Made here, sent to Jira once and read back from there.
                event("issue.created", "ABC", "ABC-13")?;
                event("jira.issue", "ABC", "WEB-13")?;
                event("issue.deleted", "ABC", "ABC-13")?;
                // Its changes go to Jira, and no project that is not tied has anything to remember.
                event("issue.deleted", "OPS", "OPS-2")?;
                event("issue.deleted", "DOC", "DOC-1")?;

                Ok(())
            })
            .expect("the deletions before");
    }

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(JiraModule)]).expect("the application after");
    let remembered: Vec<(String, String)> = app
        .db
        .read(|connection| {
            let mut statement =
                connection.prepare("SELECT p.key, d.remote_key FROM jira_deleted d JOIN project p ON p.id = d.project_id ORDER BY p.key, d.remote_key")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;

            Ok(rows)
        })
        .expect("what is remembered");

    assert_eq!(
        remembered,
        [("ABC", "WEB-13"), ("ABC", "WEB-5"), ("ABC", "WEB-6")].map(|(key, remote_key)| (key.to_string(), remote_key.to_string())).to_vec()
    );

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}

/// Deleting an issue frees its children of it; the deletion of an organization deletes every issue
/// of its tied projects so, one by one, while every other organization waits to write.
#[test]
fn the_children_of_a_deleted_issue_are_found_without_reading_every_imported_issue() {
    let directory = std::env::temp_dir().join(format!("team-hub-jira-migration-parent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(JiraModule)]).expect("the application");
    // The statement of the trigger `jira_issue_deleted` that frees the children, as it is written there.
    let plan: Vec<String> = app
        .db
        .read(|connection| {
            let trigger: String = connection.query_row("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'jira_issue_deleted'", [], |row| row.get(0))?;
            let update = &trigger[trigger.find("UPDATE jira_issue").expect("the update of the children")..];
            let update = &update[..update.find(';').expect("its end")];
            let mut statement = connection.prepare(&format!("EXPLAIN QUERY PLAN {}", update.replace("OLD.id", "1")))?;
            let steps = statement.query_map([], |row| row.get(3))?.collect::<rusqlite::Result<Vec<String>>>()?;

            Ok(steps)
        })
        .expect("the plan");

    assert!(plan.iter().any(|step| step.contains("USING INDEX jira_issue_by_parent")), "{plan:?}");

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
