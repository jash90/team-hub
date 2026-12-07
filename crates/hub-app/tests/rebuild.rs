//! A migration that rebuilds a table runs with foreign keys off (TEAM-61). A row that points to
//! a row that does not exist stops it: nothing is changed, the migration is not recorded, and the
//! writing connection checks foreign keys again.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use hub_app::db::Db;
use hub_app::schema::MIGRATIONS;
use hub_app::{App, Config};
use rusqlite::Connection;

fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-rebuild-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// How many core migrations there were before the one that rebuilds `project` and `issue`.
fn before_the_rebuild() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE project_next")).expect("the rebuild")
}

fn pragma(db: &Db, name: &str) -> i64 {
    db.write(|tx| Ok(tx.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))?)).unwrap()
}

#[test]
fn a_row_pointing_nowhere_stops_the_rebuild_and_changes_nothing() {
    let config = Config::for_tests(directory());
    let db = Db::open(&config.database_path()).unwrap();
    db.migrate("core", &MIGRATIONS[..before_the_rebuild()]).unwrap();

    // Written by hand with foreign keys off, as an old version or a person with sqlite3 might have.
    let by_hand = Connection::open(config.database_path()).unwrap();
    by_hand
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO project (id, key, name, created_at, org_id) VALUES (1, 'WEB', 'Web', '2026-01-01', 1);
             INSERT INTO notification (user_id, kind, text, created_at, org_id) VALUES (999, 'mention', 'Hi', '2026-01-01', 1);",
        )
        .unwrap();
    drop(by_hand);

    let project_before: String = db.read(|connection| Ok(connection.query_row("SELECT sql FROM sqlite_master WHERE name = 'project'", [], |row| row.get(0))?)).unwrap();

    let error = db.migrate("core", MIGRATIONS).expect_err("the rebuild refuses a row that points nowhere");
    assert!(error.to_string().contains("notification → user"), "the error names the table and what it points to: {error}");

    db.read(|connection| {
        let project: String = connection.query_row("SELECT sql FROM sqlite_master WHERE name = 'project'", [], |row| row.get(0))?;
        assert_eq!(project, project_before, "project is as it was");

        let leftovers: i64 = connection.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('project_next', 'issue_next')", [], |row| row.get(0))?;
        assert_eq!(leftovers, 0);

        let trigger: i64 = connection.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'project_needs_org'", [], |row| row.get(0))?;
        assert_eq!(trigger, 1, "the trigger the rebuild drops is still there");

        let recorded: i64 = connection.query_row("SELECT max(version) FROM migration WHERE namespace = 'core'", [], |row| row.get(0))?;
        assert_eq!(recorded, before_the_rebuild() as i64, "the rebuild is not recorded");

        let rows: i64 = connection.query_row("SELECT (SELECT count(*) FROM project) + (SELECT count(*) FROM notification)", [], |row| row.get(0))?;
        assert_eq!(rows, 2, "every row is still there");

        Ok(())
    })
    .unwrap();

    assert_eq!(pragma(&db, "foreign_keys"), 1, "the writing connection checks foreign keys again");
    assert_eq!(pragma(&db, "legacy_alter_table"), 0, "and renames tables the usual way again");

    let refused = db.write(|tx| {
        tx.execute("INSERT INTO notification (user_id, kind, text, created_at, org_id) VALUES (998, 'mention', 'Hi', '2026-01-01', 1)", [])?;
        Ok(())
    });
    assert!(refused.is_err(), "a new row that points nowhere is refused");

    db.write(|tx| {
        tx.execute("DELETE FROM notification WHERE user_id = 999", [])?;
        Ok(())
    })
    .unwrap();
    drop(db);

    let app = App::new(config, Vec::new()).expect("once the row is gone, the rebuild runs");
    let key_unique_in: String =
        app.read(|connection| Ok(connection.query_row("SELECT sql FROM sqlite_master WHERE name = 'project'", [], |row| row.get(0))?)).unwrap();
    assert!(key_unique_in.contains("UNIQUE (org_id, key)"), "{key_unique_in}");
}

#[test]
fn a_migration_already_run_leaves_foreign_keys_alone() {
    let config = Config::for_tests(directory());
    let db = Db::open(&config.database_path()).unwrap();
    db.migrate("core", MIGRATIONS).unwrap();
    db.migrate("core", MIGRATIONS).unwrap();

    assert_eq!(pragma(&db, "foreign_keys"), 1);
    assert_eq!(pragma(&db, "legacy_alter_table"), 0);
}
