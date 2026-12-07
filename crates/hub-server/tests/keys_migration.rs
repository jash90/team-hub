//! Project, issue and space keys become unique within an organization (TEAM-61): the migration
//! rebuilds `project`, `issue` and `wiki_space` and keeps every row of every table, every index
//! and every trigger, in a build with every module.
//!
//! `TEAM_HUB_MIGRATE_COPY=/path/to/copy.db cargo test -p hub-server --test keys_migration --
//! --ignored --nocapture a_copied_database` runs the migration on a copy of a real database, made
//! whole into one file (`sqlite3 team-hub.db ".backup copy.db"`), since the database runs in WAL mode.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use hub_app::db::{Db, FOREIGN_KEYS_OFF};
use hub_app::schema::MIGRATIONS;
use hub_app::{App, Config, Module, ModuleMeta};
use hub_server::modules;
use rusqlite::types::Value;
use rusqlite::Connection;

fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-keys-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// A migration that rebuilds a table, with foreign keys off.
fn rebuilds(sql: &str) -> bool {
    sql.trim_start().starts_with(FOREIGN_KEYS_OFF)
}

/// The core migration that rebuilds `project` and `issue`.
fn core_rebuild() -> usize {
    MIGRATIONS.iter().position(|sql| rebuilds(sql)).expect("the core rebuild")
}

/// A module as it was before its migrations that rebuild a table.
struct Before(Arc<dyn Module>);

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        self.0.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        let migrations = self.0.migrations();
        let rebuild = migrations.iter().position(|sql| rebuilds(sql)).unwrap_or(migrations.len());

        &migrations[..rebuild]
    }
}

/// A database at the versions before the rebuild.
fn old_database(config: &Config) {
    let old = Db::open(&config.database_path()).unwrap();
    old.migrate("core", &MIGRATIONS[..core_rebuild()]).unwrap();

    for module in modules() {
        let before = Before(module);
        old.migrate(before.meta().id, before.migrations()).unwrap();
    }
}

fn strings(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    statement.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// The tables that hold rows: ordinary tables and full-text indexes, not the tables a full-text
/// index keeps its own data in, nor the list of migrations run, which is checked on its own.
fn tables(connection: &Connection) -> Vec<String> {
    let virtual_tables = strings(connection, "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%'");

    strings(connection, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name != 'migration' ORDER BY name")
        .into_iter()
        .filter(|name| !virtual_tables.iter().any(|index| name.starts_with(&format!("{index}_"))))
        .collect()
}

struct Column {
    name: String,
    kind: String,
}

fn columns(connection: &Connection, table: &str) -> Vec<Column> {
    let mut statement = connection.prepare("SELECT name, upper(type) FROM pragma_table_xinfo(?1) WHERE hidden = 0 ORDER BY cid").unwrap();

    statement
        .query_map([table], |row| Ok(Column { name: row.get(0)?, kind: row.get(1)? }))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The one value the filler puts in a column: the same for a column and every column that
/// points to it, so that one row in every table points to the row of the table it names.
fn filler(table: &str, column: &Column) -> Value {
    if column.kind.contains("INT") {
        Value::Integer(1)
    } else if column.kind.contains("REAL") || column.kind.contains("FLOA") || column.kind.contains("DOUB") {
        Value::Real(1.5)
    } else if column.kind.contains("BLOB") {
        Value::Blob(vec![1, 2, 3])
    } else {
        Value::Text(format!("{table}.{}", column.name))
    }
}

/// One more row in every table, every column filled, so that a column a copy leaves out shows; a
/// column that points to a row of its own table, such as `issue.parent_id`, points to the row
/// itself. A table the migrations already put a row 1 in, such as `organization`, keeps that row.
fn fill(path: &Path) {
    let connection = Connection::open(path).unwrap();
    connection.pragma_update(None, "foreign_keys", false).unwrap();

    for table in tables(&connection) {
        let mut statement = connection.prepare("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list(?1)").unwrap();
        let references: Vec<(String, String, Option<String>)> =
            statement.query_map([&table], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        let columns = columns(&connection, &table);
        let values: Vec<Value> = columns
            .iter()
            .map(|column| match references.iter().find(|(from, _, _)| *from == column.name) {
                Some((_, parent, to)) => {
                    let to = to.clone().unwrap_or_else(|| "id".to_string());
                    let target = self::columns(&connection, parent).into_iter().find(|candidate| candidate.name == to).expect("the column pointed to");

                    filler(parent, &target)
                }
                None => filler(&table, column),
            })
            .collect();
        let names: Vec<String> = columns.iter().map(|column| format!("\"{}\"", column.name)).collect();
        let marks: Vec<String> = (1..=columns.len()).map(|index| format!("?{index}")).collect();

        connection
            .execute(&format!("INSERT OR IGNORE INTO \"{table}\" ({}) VALUES ({})", names.join(", "), marks.join(", ")), rusqlite::params_from_iter(values))
            .unwrap_or_else(|error| panic!("a row in {table}: {error}"));
    }
}

/// Every row of every table, each value as SQL quotes it.
fn dump(connection: &Connection) -> BTreeMap<String, Vec<Vec<String>>> {
    tables(connection)
        .into_iter()
        .map(|table| {
            let quoted: Vec<String> = columns(connection, &table).iter().map(|column| format!("quote(\"{}\")", column.name)).collect();
            let mut statement = connection.prepare(&format!("SELECT {} FROM \"{table}\"", quoted.join(", "))).unwrap();
            let width = statement.column_count();
            let mut rows: Vec<Vec<String>> = statement
                .query_map([], |row| (0..width).map(|index| row.get::<_, String>(index)).collect())
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            rows.sort();

            (table, rows)
        })
        .collect()
}

/// Every object of the schema: type, name, table and SQL.
fn schema(connection: &Connection) -> BTreeSet<(String, String, String, Option<String>)> {
    let mut statement = connection.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master").unwrap();

    statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// The indexes and triggers written in the migrations, by name.
fn attached(connection: &Connection) -> BTreeMap<String, String> {
    let mut statement =
        connection.prepare("SELECT name, sql FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL").unwrap();

    statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// The column lists of the unique indexes of `table`.
fn unique(connection: &Connection, table: &str) -> BTreeSet<String> {
    strings(
        connection,
        &format!(
            "SELECT (SELECT group_concat(name, ',') FROM (SELECT name FROM pragma_index_info(l.name) ORDER BY seqno))
             FROM pragma_index_list('{table}') l WHERE l.\"unique\" = 1 AND l.origin != 'pk'"
        ),
    )
    .into_iter()
    .collect()
}

/// What the rebuilt tables are: each column with its type, NOT NULL, default and place in the
/// primary key, and each foreign key with what it does on update and delete.
fn definitions(connection: &Connection) -> BTreeMap<&'static str, (Vec<String>, BTreeSet<String>)> {
    ["project", "issue", "wiki_space"]
        .into_iter()
        .map(|table| {
            let columns = strings(
                connection,
                &format!("SELECT name || ' ' || type || ' notnull=' || \"notnull\" || ' default=' || coalesce(dflt_value, '-') || ' pk=' || pk
                          FROM pragma_table_xinfo('{table}') ORDER BY cid"),
            );
            let references = strings(
                connection,
                &format!("SELECT \"from\" || ' -> ' || \"table\" || '.' || coalesce(\"to\", '-') || ' ' || on_update || ' ' || on_delete || ' ' || \"match\"
                          FROM pragma_foreign_key_list('{table}')"),
            );

            (table, (columns, references.into_iter().collect()))
        })
        .collect()
}

fn violations(connection: &Connection) -> Vec<String> {
    strings(connection, "SELECT DISTINCT \"table\" || ' -> ' || parent FROM pragma_foreign_key_check")
}

fn migrations(connection: &Connection) -> Vec<String> {
    strings(connection, "SELECT namespace || ' ' || version FROM migration ORDER BY namespace, version")
}

#[test]
fn every_row_index_and_trigger_survives_the_rebuild() {
    let config = Config::for_tests(directory());
    old_database(&config);
    fill(&config.database_path());

    let (before, attached_before, migrations_before, definitions_before) = {
        let connection = Connection::open(config.database_path()).unwrap();
        let before = dump(&connection);

        let empty: Vec<&String> = before.iter().filter(|(_, rows)| rows.is_empty()).map(|(table, _)| table).collect();
        assert!(empty.is_empty(), "every table has a row before the migration: {empty:?}");
        assert!(violations(&connection).is_empty(), "the filler points every row to a row that exists: {:?}", violations(&connection));
        assert_eq!(unique(&connection, "project"), BTreeSet::from(["key".to_string()]), "a project key was unique in the instance");

        (before, attached(&connection), migrations(&connection), definitions(&connection))
    };

    App::new(config.clone(), modules()).expect("the new version starts on the old database");

    let connection = Connection::open(config.database_path()).unwrap();
    let run: Vec<String> = migrations(&connection).into_iter().filter(|migration| !migrations_before.contains(migration)).collect();
    assert_eq!(run, [format!("core {}", core_rebuild() + 1), "wiki 4".to_string()], "the two rebuilds, and nothing else, ran");

    let after = dump(&connection);
    let changed: Vec<(&String, Option<&Vec<Vec<String>>>, Option<&Vec<Vec<String>>>)> = before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|table| before.get(*table) != after.get(*table))
        .map(|table| (table, before.get(table), after.get(table)))
        .collect();
    assert!(changed.is_empty(), "every row of every table is kept, every value as it was; changed (table, before, after): {changed:?}");
    assert!(violations(&connection).is_empty(), "{:?}", violations(&connection));

    let mut expected = attached_before.clone();
    expected.remove("project_needs_org").expect("the trigger the NOT NULL replaces");
    expected.remove("wiki_space_needs_org").expect("the trigger the NOT NULL replaces");
    expected.insert("issue_by_key".to_string(), "CREATE INDEX issue_by_key ON issue (key COLLATE NOCASE)".to_string());
    assert_eq!(attached(&connection), expected, "the same indexes and triggers, word for word, but for the intended changes");

    assert_eq!(unique(&connection, "project"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "wiki_space"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "issue"), BTreeSet::from(["project_id,number".to_string()]));

    // Every column and foreign key as it was: same type, default and ON DELETE; only org_id
    // becomes NOT NULL in place of the trigger that refused a row without one.
    let mut expected = definitions_before.clone();
    for table in ["project", "wiki_space"] {
        let org = expected.get_mut(table).unwrap().0.iter_mut().find(|column| column.starts_with("org_id ")).expect("org_id");
        assert!(org.contains(" notnull=0 "), "{org}");
        *org = org.replace(" notnull=0 ", " notnull=1 ");
    }
    assert_eq!(definitions(&connection), expected);

    let fresh = Config::for_tests(directory());
    App::new(fresh.clone(), modules()).unwrap();
    assert_eq!(schema(&connection), schema(&Connection::open(fresh.database_path()).unwrap()), "the schema is a new installation's");

    let recorded = migrations(&connection);
    drop(connection);
    App::new(config.clone(), modules()).expect("the next start");
    let connection = Connection::open(config.database_path()).unwrap();
    assert_eq!((dump(&connection), migrations(&connection)), (before, recorded), "a second start changes nothing");
}

#[test]
fn a_key_is_found_through_its_index() {
    let config = Config::for_tests(directory());
    App::new(config.clone(), modules()).unwrap();
    let connection = Connection::open(config.database_path()).unwrap();

    let mut statement = connection
        .prepare(
            "EXPLAIN QUERY PLAN SELECT i.id, i.project_id FROM issue i JOIN project p ON p.id = i.project_id
             WHERE i.key = 'web-1' COLLATE NOCASE AND p.org_id = 1",
        )
        .unwrap();
    let plan: Vec<String> = statement.query_map([], |row| row.get(3)).unwrap().collect::<rusqlite::Result<_>>().unwrap();

    assert!(plan.iter().any(|step| step.contains("issue_by_key")), "{plan:?}");
}

/// The migration on a copy of a real database: `TEAM_HUB_MIGRATE_COPY` names the copy, which is
/// copied once more into a directory of its own and migrated there, with every module. Checks
/// that every table keeps its number of rows and that nothing points to a row that is gone.
#[test]
#[ignore = "needs TEAM_HUB_MIGRATE_COPY, a copy of a real database"]
fn a_copied_database() {
    let copy = PathBuf::from(std::env::var("TEAM_HUB_MIGRATE_COPY").expect("TEAM_HUB_MIGRATE_COPY names a copy of a database"));
    let counts = |connection: &Connection| -> BTreeMap<String, i64> {
        tables(connection)
            .into_iter()
            .map(|table| {
                let count = connection.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| row.get(0)).unwrap();
                (table, count)
            })
            .collect()
    };

    let before = counts(&Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap());
    let directory = directory();
    std::fs::copy(&copy, directory.join("team-hub.db")).expect("the copy copied once more, next to a key of its own");
    let config = Config::for_tests(directory.clone());
    assert_eq!(config.database_path(), directory.join("team-hub.db"));

    App::new(config.clone(), modules()).expect("the migration");

    let connection = Connection::open(config.database_path()).unwrap();
    assert_eq!(counts(&connection), before, "every table has as many rows as before");
    assert!(violations(&connection).is_empty(), "{:?}", violations(&connection));
    assert_eq!(unique(&connection, "project"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "wiki_space"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "issue"), BTreeSet::from(["project_id,number".to_string()]));
    println!("migrated: {}", migrations(&connection).join(", "));
    println!("the migrated copy: {}", config.database_path().display());
}
