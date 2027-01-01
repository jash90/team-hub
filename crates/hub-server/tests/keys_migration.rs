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
use hub_app::services::backups;
use hub_app::services::issues::ISSUE_ID_BY_KEY;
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

/// The migration of a module that runs after the filler too: the e2e module's that counts the
/// files of test runs per organization (TEAM-63), so that it meets artifacts already there.
fn counts_files(sql: &str) -> bool {
    sql.contains("CREATE TABLE e2e_storage")
}

/// The version of the e2e module's migration that counts its files.
/// How many migrations the e2e module has.
fn e2e_migrations() -> usize {
    modules().into_iter().find(|module| module.meta().id == "e2e").expect("the e2e module").migrations().len()
}

fn e2e_counting() -> usize {
    let e2e = modules().into_iter().find(|module| module.meta().id == "e2e").expect("the e2e module");

    e2e.migrations().iter().position(|sql| counts_files(sql)).expect("the migration that counts the files of test runs") + 1
}

/// The agents module's migrations, and the first of them that rebuilds a table (`agent_run`, TEAM-125).
fn agents_migrations() -> usize {
    modules().into_iter().find(|module| module.meta().id == "agents").expect("the agents module").migrations().len()
}

fn agents_rebuild() -> usize {
    let agents = modules().into_iter().find(|module| module.meta().id == "agents").expect("the agents module");

    agents.migrations().iter().position(|sql| rebuilds(sql)).expect("the migration that rebuilds agent_run") + 1
}

/// The github module's migrations, and the first of them that rebuilds a table (`gh_repo`, TEAM-219).
fn github_migrations() -> usize {
    modules().into_iter().find(|module| module.meta().id == "github").expect("the github module").migrations().len()
}

fn github_rebuild() -> usize {
    let github = modules().into_iter().find(|module| module.meta().id == "github").expect("the github module");

    github.migrations().iter().position(|sql| rebuilds(sql)).expect("the migration that rebuilds gh_repo") + 1
}

/// A module as it was before its migrations that rebuild a table, or count its files. The automation
/// rules (TEAM-218) came long after the rebuild: nothing of them is in the old database, and their
/// triggers name columns of `organization` that only later core migrations add.
struct Before(Arc<dyn Module>);

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        self.0.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        if self.0.meta().id == "automation" {
            return &[];
        }

        let migrations = self.0.migrations();
        let rebuild = migrations.iter().position(|sql| rebuilds(sql) || counts_files(sql)).unwrap_or(migrations.len());

        &migrations[..rebuild]
    }
}

/// Tables a core migration after the rebuild makes again with other columns: `invitation`
/// (TEAM-62), whose rows move to it and to `password_link`.
const RESHAPED_LATER: [&str; 2] = ["invitation", "password_link"];

/// Takes off the columns core migrations after the rebuild add (TEAM-62, TEAM-63): `user.email_proven`,
/// which is 0 for every account, as no address was proven before it; `mail_outbox.request_id`
/// (and `mail_outbox.org_id` and the three columns of TEAM-200 after it) and `org_join_request.asked_from`, empty for every row made before there were requests to join;
/// and `organization.founded_by` (TEAM-64), empty for every organization nobody founded through the
/// application. And those the wiki's migration after its rebuild adds (TEAM-58): `wiki_page.synced_version`,
/// the page's version for a mirrored page (every page the filler writes has a source id), and
/// `wiki_page.locked_reason`, empty.
fn without_added_columns(mut dump: BTreeMap<String, Vec<Vec<String>>>) -> BTreeMap<String, Vec<Vec<String>>> {
    for row in dump.get_mut("worklog").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("0"), "historical time is non-billable by default");
    }
    // Existing workflows keep accepting issues without a fix version.
    for row in dump.get_mut("status").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("0"), "status: require_version is off: {row:?}");
    }

    for row in dump.get_mut("user").into_iter().flatten() {
        // Suspending an account (TEAM-181), since when and why, and deleting one (TEAM-184), since when and
        // which address stays closed: for nobody.
        for _ in 0..4 {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "user: nobody is suspended or deleted: {row:?}");
        }

        assert_eq!(row.pop().as_deref(), Some("0"), "no address counts as proven: {row:?}");
    }

    // Single sign-on (TEAM-220): no session was let in by an identity provider, and nothing is confined.
    for row in dump.get_mut("session").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "session: sso_org_id is empty: {row:?}");
    }

    // `agent_run` twice: how a run was asked for (`asked_confined`) comes after what it is given.
    for table in ["api_token", "desktop_pairing", "scheduled_task", "agent_run", "agent_run", "e2e_job"] {
        for row in dump.get_mut(table).into_iter().flatten() {
            assert_eq!(row.pop().as_deref(), Some("0"), "{table}: confined is 0: {row:?}");
        }
    }

    // No key and no linked account was saved in a session an identity provider let in: they are the person's own.
    for table in ["secret", "gh_user_link"] {
        for row in dump.get_mut(table).into_iter().flatten() {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "{table}: confined_to is empty: {row:?}");
        }
    }

    // Which session and organization a trip to GitHub belongs to (TEAM-220): unknown for one under way.
    for row in dump.get_mut("gh_oauth_state").into_iter().flatten() {
        for _ in 0..2 {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "gh_oauth_state: session_hash and org_id are empty: {row:?}");
        }
    }

    // Which kind of trip to an identity provider it is, and whether an organization lets people in there, or only there: a test,
    // and no, for everything already there.
    for row in dump.get_mut("sso_state").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("'test'"), "sso_state: every trip is a test: {row:?}");
    }

    for row in dump.get_mut("org_sso").into_iter().flatten() {
        for _ in 0..3 {
            assert_eq!(row.pop().as_deref(), Some("0"), "org_sso: enabled, jit and required are 0: {row:?}");
        }
    }

    // `version` is the seventh column of `wiki_page`.
    for row in dump.get_mut("wiki_page").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "wiki_page: no page has a reason to be locked: {row:?}");
        let synced = row.pop();
        assert_eq!(synced.as_ref(), row.get(6), "wiki_page: a mirrored page is synced at its version: {row:?}");
    }

    // `mail_outbox.org_id`, after `request_id`: empty for every row made before somebody who
    // accepted an invitation was mailed about. The last three are an administrator's message (TEAM-200),
    // where it went, and when it came back: none of these rows is one.
    for row in dump.get_mut("mail_outbox").into_iter().flatten() {
        for _ in 0..4 {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "mail_outbox: what was added after request_id is empty: {row:?}");
        }
    }

    for table in ["mail_outbox", "org_join_request", "organization"] {
        for row in dump.get_mut(table).into_iter().flatten() {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "{table}: the added column is empty: {row:?}");
        }
    }

    // The scaffold a `scenarios` job was handed, and a runner that found the repository's suite
    // after all (TEAM-63), the columns before those of TEAM-29, TEAM-133 and TEAM-134: none for what
    // was there.
    // Until when a runner's Codex sign-in is at its usage limit (TEAM-156), the last: no runner said so.
    for row in dump.get_mut("e2e_runner").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_runner: codex_limited_until is empty: {row:?}");
    }

    // The batches of a `scenarios` job's tests (TEAM-162), the last columns: every test in batch 1, no
    // batch handed, and the project's default size of a batch.
    for row in dump.get_mut("e2e_scenario").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("1"), "e2e_scenario: every test is in batch 1: {row:?}");
    }

    for row in dump.get_mut("e2e_settings").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("10"), "e2e_settings: a batch holds 10 tests: {row:?}");
    }

    for row in dump.get_mut("e2e_job").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: scenario_batch is empty: {row:?}");
        // A job given back by its runner (TEAM-156), the three before: never given back, nothing to wait for.
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: waiting_until is empty: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: waiting_reason is empty: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("0"), "e2e_job: released_count is 0: {row:?}");
        // Whose model an exploration runs on (TEAM-134), the one before: the organization's, as before.
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: model_source is empty: {row:?}");
        // An exploration's budgets (TEAM-133), the two before: e2e's defaults.
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: timeout_ms is empty: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: max_steps is empty: {row:?}");
        // What the next exploration starts with (TEAM-29), the two before: none handed, none refused.
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: brief is empty: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("0"), "e2e_job: without_brief is 0: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("0"), "e2e_job: repo_suite is 0: {row:?}");

        for column in ["scaffold_accounts", "scaffold_folder"] {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_job: {column} is empty: {row:?}");
        }
    }

    // Explorations and scenarios without a suite in the repository (TEAM-24), the next columns: no
    // test accounts, and no job that may need the runner's own suite or verified its tests in it.
    for row in dump.get_mut("e2e_settings").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("'[]'"), "e2e_settings: no test accounts: {row:?}");
    }

    for row in dump.get_mut("e2e_job").into_iter().flatten() {
        for column in ["scenario_scaffold", "own_suite"] {
            assert_eq!(row.pop().as_deref(), Some("0"), "e2e_job: {column} is 0: {row:?}");
        }
    }

    // Explorations (TEAM-25): the app to explore, an exploration's goal and address, and the record
    // of one a report brings; and with the organization's model (TEAM-27), the job's model, whose
    // key went with it, what it cost and its session; and with scenarios from an exploration
    // (TEAM-30), the job's exploration, folder, suite and pull request: all empty for what was there.
    for (table, added) in [("e2e_settings", 1), ("e2e_job", 14), ("e2e_run", 1)] {
        for row in dump.get_mut(table).into_iter().flatten() {
            for _ in 0..added {
                assert_eq!(row.pop().as_deref(), Some("NULL"), "{table}: the added column is empty: {row:?}");
            }
        }
    }

    // An exploration started signed in (TEAM-28 follow-up): whether a result is a setup test, 0 for
    // every result the filler writes, whose files are not named as setups.
    for row in dump.get_mut("e2e_result").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("0"), "e2e_result: no result of the filler is a setup: {row:?}");
    }

    // Where a repository is (TEAM-219), the last two columns: every one there was is on GitHub, whose
    // addresses are made from the name.
    for row in dump.get_mut("gh_repo").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "gh_repo: web_url is empty: {row:?}");
        assert_eq!(row.pop().as_deref(), Some("'github'"), "gh_repo: every repository is on GitHub: {row:?}");
    }

    // Deleting an organization (TEAM-63), four columns, and suspending one (TEAM-178), two: none is.
    for row in dump.get_mut("organization").into_iter().flatten() {
        for _ in 0..6 {
            assert_eq!(row.pop().as_deref(), Some("NULL"), "organization: nothing is to be deleted or suspended: {row:?}");
        }
    }

    // Each test run file gets its project too, for the running total of each project's files
    // (`e2e_project_storage`, filled from them): the last column of `e2e_artifact`, added after
    // the storage nodes' `node_id`.
    for row in dump.get_mut("e2e_artifact").into_iter().flatten() {
        let project = row.pop().unwrap_or_default();
        assert!(project.parse::<i64>().is_ok(), "e2e_artifact: the row gets its project: {project} {row:?}");
    }

    // Storage nodes, the column before it: every file that was there is under the data directory.
    for row in dump.get_mut("e2e_artifact").into_iter().flatten() {
        assert_eq!(row.pop().as_deref(), Some("NULL"), "e2e_artifact: node_id is empty: {row:?}");
    }

    // The storage quota (TEAM-63): every attachment and test run file gets its organization, through
    // its issue or run and project, and `org_storage` and `e2e_storage` are filled from them
    // (checked in the test itself).
    for table in ["attachment", "e2e_artifact"] {
        for row in dump.get_mut(table).into_iter().flatten() {
            let org = row.pop().unwrap_or_default();
            assert!(org.parse::<i64>().is_ok(), "{table}: the row gets its organization: {org} {row:?}");
        }
    }

    dump.remove("org_storage");
    dump.remove("e2e_storage");
    dump.remove("e2e_project_storage");

    dump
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
    /// The column's place in the primary key, 0 outside it.
    pk: i64,
}

fn columns(connection: &Connection, table: &str) -> Vec<Column> {
    let mut statement = connection.prepare("SELECT name, upper(type), pk FROM pragma_table_xinfo(?1) WHERE hidden = 0 ORDER BY cid").unwrap();

    statement
        .query_map([table], |row| Ok(Column { name: row.get(0)?, kind: row.get(1)?, pk: row.get(2)? }))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// A table as the filler sees it: its columns and, for each foreign key, the column, the table
/// pointed to and the column pointed to there.
struct Shape {
    columns: Vec<Column>,
    references: Vec<(String, String, String)>,
}

/// The rows the filler puts in every table, every column filled, so that a column a copy leaves
/// out, swaps with another or fills from another shows:
/// - the row `row` of the table at place `index` has the id `1000 + 100 * index + 7 * row`:
///   never 1, never the id of another row, never one more than another;
/// - any other integer is `1_000_000 + 10_000 * index + 100 * column + 3 * row`, its own for every
///   column of every row; a text is `table.column.row`. No column of the schema has a CHECK
///   constraint, so none of them is held to 0 and 1;
/// - a foreign key holds the id of a row of the table it names that exists: the k-th foreign key
///   of a table to one table points from row `row` to row `(row + k + 1) % rows`, so two keys to
///   the same table, such as `issue.assignee_id` and `issue.reporter_id`, point to two rows, and
///   a key to its own table, such as `issue.parent_id`, to another row.
struct Filler {
    shapes: BTreeMap<String, Shape>,
    places: BTreeMap<String, usize>,
    /// Rows per table: one more than the most foreign keys from one table to one table.
    rows: usize,
}

impl Filler {
    fn new(connection: &Connection) -> Filler {
        let shapes: BTreeMap<String, Shape> = tables(connection)
            .into_iter()
            .map(|table| {
                let mut statement = connection.prepare("SELECT \"from\", \"table\", coalesce(\"to\", 'id') FROM pragma_foreign_key_list(?1) ORDER BY id").unwrap();
                let references =
                    statement.query_map([&table], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
                let shape = Shape { columns: columns(connection, &table), references };

                (table, shape)
            })
            .collect();
        let places = shapes.keys().enumerate().map(|(index, table)| (table.clone(), index)).collect();
        let most = shapes
            .values()
            .flat_map(|shape| shape.references.iter().map(|(_, parent, _)| shape.references.iter().filter(|(_, other, _)| other == parent).count()))
            .max()
            .unwrap_or(0);

        Filler { shapes, places, rows: most + 1 }
    }

    fn value(&self, table: &str, column: &str, row: usize) -> Value {
        let shape = &self.shapes[table];
        let index = self.places[table];
        let (cid, definition) = shape.columns.iter().enumerate().find(|(_, candidate)| candidate.name == column).expect("the column");

        if let Some(position) = shape.references.iter().position(|(from, _, _)| from == column) {
            let (_, parent, to) = &shape.references[position];
            let k = shape.references[..position].iter().filter(|(_, other, _)| other == parent).count();

            return self.value(parent, to, (row + k + 1) % self.rows);
        }

        let single_key = shape.columns.iter().filter(|candidate| candidate.pk > 0).count() == 1;
        if definition.kind.contains("INT") && definition.pk > 0 && single_key {
            Value::Integer(1000 + 100 * index as i64 + 7 * row as i64)
        } else if definition.kind.contains("INT") {
            Value::Integer(1_000_000 + 10_000 * index as i64 + 100 * cid as i64 + 3 * row as i64)
        } else if definition.kind.contains("REAL") || definition.kind.contains("FLOA") || definition.kind.contains("DOUB") {
            Value::Real(index as f64 + cid as f64 / 100.0 + row as f64 / 10_000.0)
        } else if definition.kind.contains("BLOB") {
            Value::Blob(vec![index as u8, cid as u8, row as u8])
        } else {
            Value::Text(format!("{table}.{column}.{row}"))
        }
    }
}

/// The filler's rows in every table, next to those the migrations put there, such as
/// organization 1.
fn fill(path: &Path) {
    let connection = Connection::open(path).unwrap();
    connection.pragma_update(None, "foreign_keys", false).unwrap();
    let filler = Filler::new(&connection);

    for (table, shape) in &filler.shapes {
        let names: Vec<String> = shape.columns.iter().map(|column| format!("\"{}\"", column.name)).collect();
        let marks: Vec<String> = (1..=shape.columns.len()).map(|index| format!("?{index}")).collect();
        let sql = format!("INSERT INTO \"{table}\" ({}) VALUES ({})", names.join(", "), marks.join(", "));

        for row in 0..filler.rows {
            let values: Vec<Value> = shape.columns.iter().map(|column| filler.value(table, &column.name, row)).collect();

            connection.execute(&sql, rusqlite::params_from_iter(values)).unwrap_or_else(|error| panic!("row {row} in {table}: {error}"));
        }
    }
}

/// The integer columns of the rows of `table`, by row, a NULL as 0.
fn integers(connection: &Connection, table: &str) -> Vec<Vec<i64>> {
    let names: Vec<String> = columns(connection, table).iter().filter(|column| column.kind.contains("INT")).map(|column| format!("\"{}\"", column.name)).collect();
    let mut statement = connection.prepare(&format!("SELECT {} FROM \"{table}\"", names.join(", "))).unwrap();
    let width = statement.column_count();

    statement.query_map([], |row| (0..width).map(|index| row.get::<_, Option<i64>>(index).map(|value| value.unwrap_or(0))).collect()).unwrap().collect::<rusqlite::Result<_>>().unwrap()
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
    ["project", "issue", "wiki_space", "gh_repo"]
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
        for table in ["project", "issue", "wiki_space"] {
            let rows = integers(&connection, table);
            assert!(rows.len() > 1, "{table} has more than one row: {rows:?}");
            assert!(rows.iter().flatten().all(|value| *value != 1), "no integer of {table} is 1: {rows:?}");
            for row in &rows {
                assert_eq!(row.iter().collect::<BTreeSet<_>>().len(), row.len(), "no two integer columns of a row of {table} agree: {rows:?}");
            }
            for column in 0..rows[0].len() {
                let values: BTreeSet<i64> = rows.iter().map(|row| row[column]).collect();
                assert_eq!(values.len(), rows.len(), "no two rows of {table} agree in an integer column: {rows:?}");
            }
        }
        assert_eq!(unique(&connection, "project"), BTreeSet::from(["key".to_string()]), "a project key was unique in the instance");

        (before, attached(&connection), migrations(&connection), definitions(&connection))
    };

    App::new(config.clone(), modules()).expect("the new version starts on the old database");

    // The copy from before the first of them (TEAM-175) is the old database, of every module.
    let copies: Vec<PathBuf> = std::fs::read_dir(backups::folder(&config)).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    let copy = Connection::open(&copies[0]).unwrap();
    assert!(dump(&copy) == before, "every row of every table is in the copy as it was");
    assert_eq!((attached(&copy), migrations(&copy), definitions(&copy)), (attached_before.clone(), migrations_before.clone(), definitions_before.clone()));

    let connection = Connection::open(config.database_path()).unwrap();
    let run: Vec<String> = migrations(&connection).into_iter().filter(|migration| !migrations_before.contains(migration)).collect();
    // The core migrations after the rebuild run too; none of them changes a value the filler wrote
    // (TEAM-62's set the memberships of organization 1, and no integer of the filler is 1; one
    // makes `mail_outbox` again with its rows as they were and adds empty columns, taken off by
    // `without_added_columns`). So do the wiki's migrations after its rebuild (TEAM-58), whose
    // added columns `without_added_columns` takes off too, and whose table of pages deleted here
    // comes empty.
    // The agents module's rebuild of `agent_run` that never gives a run's id again (TEAM-125), and
    // what comes after it, runs too: it copies every run as it was. And the github module's of
    // `gh_repo`, which makes room for the repositories of a second host (TEAM-219).
    // The automation rules (TEAM-218) and their delivery queue are both installed.
    let expected: Vec<String> = (agents_rebuild()..=agents_migrations())
        .map(|version| format!("agents {version}"))
        .chain(["automation 1".to_string(), "automation 2".to_string()])
        .chain((core_rebuild() + 1..=MIGRATIONS.len()).map(|version| format!("core {version}")))
        .chain((e2e_counting()..=e2e_migrations()).map(|version| format!("e2e {version}")))
        .chain((github_rebuild()..=github_migrations()).map(|version| format!("github {version}")))
        .chain(["wiki 4".to_string(), "wiki 5".to_string(), "wiki 6".to_string(), "wiki 7".to_string()])
        .collect();
    assert_eq!(run, expected, "the rebuilds, the core migrations after them, the counting of test run files and the e2e migrations after it, and nothing else, ran");

    // Each organization's attachments, counted from their rows (TEAM-63).
    let unequal = strings(
        &connection,
        "SELECT CAST(o.id AS TEXT) FROM organization o LEFT JOIN org_storage s ON s.org_id = o.id
         WHERE coalesce(s.attachment_bytes, 0) != (SELECT coalesce(sum(size), 0) FROM attachment a WHERE a.org_id = o.id)",
    );
    assert!(unequal.is_empty(), "org_storage holds what each organization's attachments take: {unequal:?}");
    assert!(strings(&connection, "SELECT CAST(sum(attachment_bytes) AS TEXT) FROM org_storage")[0].parse::<i64>().unwrap() > 0);
    let unequal = strings(
        &connection,
        "SELECT CAST(o.id AS TEXT) FROM organization o LEFT JOIN e2e_storage s ON s.org_id = o.id
         WHERE coalesce(s.used_bytes, 0) != (SELECT coalesce(sum(size), 0) FROM e2e_artifact a WHERE a.org_id = o.id)",
    );
    assert!(unequal.is_empty(), "e2e_storage holds what each organization's test run files take: {unequal:?}");
    assert!(strings(&connection, "SELECT CAST(sum(used_bytes) AS TEXT) FROM e2e_storage")[0].parse::<i64>().unwrap() > 0);
    let unowned = strings(&connection, "SELECT 'attachment' FROM attachment WHERE org_id IS NULL UNION ALL SELECT 'e2e_artifact' FROM e2e_artifact WHERE org_id IS NULL");
    assert!(unowned.is_empty(), "every file already there gets its organization: {unowned:?}");

    let after = without_added_columns(dump(&connection));
    let changed: Vec<(&String, Option<&Vec<Vec<String>>>, Option<&Vec<Vec<String>>>)> = before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|table| before.get(*table) != after.get(*table))
        // A table a later core migration adds comes empty (org_former_member, TEAM-62).
        .filter(|table| before.contains_key(*table) || !after.get(*table).is_some_and(Vec::is_empty))
        // A later core migration makes `invitation` again with other columns (TEAM-62), checked
        // below and in `org_invitations`.
        .filter(|table| !RESHAPED_LATER.contains(&table.as_str()))
        .map(|table| (table, before.get(table), after.get(table)))
        .collect();
    assert!(changed.is_empty(), "every row of every table is kept, every value as it was; changed (table, before, after): {changed:?}");
    let digests = |connection: &Connection, sql: &str| strings(connection, sql).into_iter().collect::<BTreeSet<String>>();
    let sent: BTreeSet<String> = before["invitation"].iter().map(|row| row[1].trim_matches('\'').to_string()).collect();
    let kept = &digests(&connection, "SELECT token_hash FROM invitation") | &digests(&connection, "SELECT token_hash FROM password_link");
    assert_eq!(kept, sent, "every link that went out is kept, in `invitation` or in `password_link`");
    assert!(violations(&connection).is_empty(), "{:?}", violations(&connection));

    let mut expected = attached_before.clone();
    expected.remove("project_needs_org").expect("the trigger the NOT NULL replaces");
    expected.remove("wiki_space_needs_org").expect("the trigger the NOT NULL replaces");
    expected.insert("issue_by_key".to_string(), "CREATE INDEX issue_by_key ON issue (key COLLATE NOCASE)".to_string());
    // Of the invitations made again (TEAM-62), found by the account too.
    expected.insert("invitation_by_user".to_string(), "CREATE INDEX invitation_by_user ON invitation (user_id)".to_string());
    // Of the requests to join (TEAM-62): one waiting per person and organization, found by the person.
    expected.insert(
        "org_join_request_waiting".to_string(),
        "CREATE UNIQUE INDEX org_join_request_waiting ON org_join_request (org_id, user_id) WHERE decision IS NULL".to_string(),
    );
    expected.insert("org_join_request_by_user".to_string(), "CREATE INDEX org_join_request_by_user ON org_join_request (user_id)".to_string());
    // A session acts in no organization while its account is in none (TEAM-64); one account
    // founds one organization at most.
    expected.remove("session_needs_org").expect("the trigger TEAM-64 drops");
    expected.remove("session_keeps_org").expect("the trigger TEAM-64 drops");
    expected.insert(
        "organization_founded_by".to_string(),
        "CREATE UNIQUE INDEX organization_founded_by ON organization (founded_by) WHERE founded_by IS NOT NULL".to_string(),
    );
    // Of the examples of a project started from a template (TEAM-65): a row goes with what it names.
    for table in ["issue", "sprint", "version"] {
        let name = format!("project_example_{table}_gone");
        let sql = format!(
            "CREATE TRIGGER {name} AFTER DELETE ON {table} BEGIN\n    DELETE FROM project_example WHERE project_id = OLD.project_id AND kind = '{table}' AND item_id = OLD.id;\nEND"
        );
        expected.insert(name, sql);
    }
    // The cleanup of old notifications finds an organization's by when they were read or came (TEAM-63).
    expected.insert(
        "notification_by_org".to_string(),
        "CREATE INDEX notification_by_org ON notification (org_id, read_at, created_at)".to_string(),
    );
    // And of the sample pages, added by the wiki after its rebuild.
    expected.insert(
        "project_example_page_gone".to_string(),
        "CREATE TRIGGER project_example_page_gone AFTER DELETE ON wiki_page BEGIN\n    DELETE FROM project_example WHERE kind = 'page' AND item_id = OLD.id;\nEND".to_string(),
    );
    // The running totals of each organization's attachments and test run files (TEAM-63); the fresh schema below
    // checks them word for word.
    for name in ["attachment_counted", "attachment_uncounted", "attachment_recounted", "e2e_artifact_counted", "e2e_artifact_uncounted", "e2e_artifact_recounted"] {
        let sql = attached(&connection).remove(name).unwrap_or_else(|| panic!("the trigger {name}"));
        assert!(sql.starts_with(&format!("CREATE TRIGGER {name} AFTER ")), "{sql}");
        expected.insert(name.to_string(), sql);
    }
    // An administrator's message goes to an account once (TEAM-200).
    expected.insert(
        "mail_outbox_message".to_string(),
        "CREATE UNIQUE INDEX mail_outbox_message ON mail_outbox (message_id, user_id) WHERE message_id IS NOT NULL".to_string(),
    );
    // The audit log of each organization (TEAM-63): read by organization and newest first, cleaned
    // by age, and only ever added to.
    expected.insert("org_audit_by_org".to_string(), "CREATE INDEX org_audit_by_org ON org_audit (org_id, id)".to_string());
    expected.insert("org_audit_by_age".to_string(), "CREATE INDEX org_audit_by_age ON org_audit (org_id, at)".to_string());
    expected.insert(
        "org_audit_append_only".to_string(),
        "CREATE TRIGGER org_audit_append_only BEFORE UPDATE ON org_audit\nBEGIN SELECT RAISE(ABORT, 'the audit log is only ever added to'); END".to_string(),
    );
    // The archives of an organization's data (TEAM-63): one being made at a time, found by organization.
    expected.insert("org_export_running".to_string(), "CREATE UNIQUE INDEX org_export_running ON org_export (org_id) WHERE state = 'running'".to_string());
    expected.insert("org_export_by_org".to_string(), "CREATE INDEX org_export_by_org ON org_export (org_id, id)".to_string());
    // Deleting an organization (TEAM-63): the cleanup finds the ones whose week is over.
    expected.insert(
        "organization_to_delete".to_string(),
        "CREATE INDEX organization_to_delete ON organization (delete_after) WHERE delete_after IS NOT NULL".to_string(),
    );
    // The grants of apps connected through OAuth (TEAM-83): found by person and by app.
    expected.insert("oauth_grant_by_user".to_string(), "CREATE INDEX oauth_grant_by_user ON oauth_grant (user_id, org_id)".to_string());
    expected.insert("oauth_grant_by_client".to_string(), "CREATE INDEX oauth_grant_by_client ON oauth_grant (client_id)".to_string());
    // The identities of an account at identity providers (TEAM-220): found by the account.
    expected.insert("user_identity_by_user".to_string(), "CREATE INDEX user_identity_by_user ON user_identity (user_id)".to_string());
    // The credentials of shared runners (TEAM-221): found by who made them.
    expected.insert("runner_credential_by_user".to_string(), "CREATE INDEX runner_credential_by_user ON runner_credential (user_id)".to_string());
    // Of single sign-on (TEAM-220): one organization at a time has proven a domain.
    expected.insert("org_domain_proven".to_string(), "CREATE UNIQUE INDEX org_domain_proven ON org_domain (domain) WHERE verified_at IS NOT NULL".to_string());
    // An exploration's job found by its run, and the issues findings were filed as (TEAM-28 follow-up).
    expected.insert("e2e_job_by_run".to_string(), "CREATE INDEX e2e_job_by_run ON e2e_job (run_id) WHERE run_id IS NOT NULL".to_string());
    expected.insert("e2e_finding_issue_by_issue".to_string(), "CREATE INDEX e2e_finding_issue_by_issue ON e2e_finding_issue (issue_id)".to_string());
    // A scenarios job found by its exploration (TEAM-30).
    expected.insert(
        "e2e_job_by_source_run".to_string(),
        "CREATE INDEX e2e_job_by_source_run ON e2e_job (source_run_id) WHERE source_run_id IS NOT NULL".to_string(),
    );
    // The step library of a project (TEAM-84): its steps listed by project, one login step each, and those saved from a run.
    expected.insert("e2e_library_step_by_project".to_string(), "CREATE INDEX e2e_library_step_by_project ON e2e_library_step (project_id, id)".to_string());
    expected.insert(
        "e2e_library_step_sign_in".to_string(),
        "CREATE UNIQUE INDEX e2e_library_step_sign_in ON e2e_library_step (project_id) WHERE kind = 'sign_in'".to_string(),
    );
    expected.insert(
        "e2e_library_step_by_source_run".to_string(),
        "CREATE INDEX e2e_library_step_by_source_run ON e2e_library_step (source_run_id) WHERE source_run_id IS NOT NULL".to_string(),
    );
    // Scenarios of the library (TEAM-84): listed by project, found by the steps they use and by
    // their runs, and the copies of steps of runs found by the step they were.
    expected.insert("e2e_library_scenario_by_project".to_string(), "CREATE INDEX e2e_library_scenario_by_project ON e2e_library_scenario (project_id, id)".to_string());
    expected.insert("e2e_library_scenario_step_by_step".to_string(), "CREATE INDEX e2e_library_scenario_step_by_step ON e2e_library_scenario_step (step_id)".to_string());
    expected.insert(
        "e2e_library_scenario_run_by_scenario".to_string(),
        "CREATE INDEX e2e_library_scenario_run_by_scenario ON e2e_library_scenario_run (scenario_id, job_id)".to_string(),
    );
    expected.insert(
        "e2e_library_run_step_by_step".to_string(),
        "CREATE INDEX e2e_library_run_step_by_step ON e2e_library_run_step (step_id) WHERE step_id IS NOT NULL".to_string(),
    );
    // Test files of a project (TEAM-89): one upload step each, the scenario steps found by the file
    // they upload, the files of runs found by file, and the running total of the files' bytes,
    // kept like the artifacts' (their triggers taken word for word as the migration made them).
    expected.insert("e2e_library_step_upload".to_string(), "CREATE UNIQUE INDEX e2e_library_step_upload ON e2e_library_step (project_id) WHERE kind = 'upload'".to_string());
    expected.insert(
        "e2e_library_scenario_step_by_test_file".to_string(),
        "CREATE INDEX e2e_library_scenario_step_by_test_file ON e2e_library_scenario_step (test_file_id) WHERE test_file_id IS NOT NULL".to_string(),
    );
    expected.insert("e2e_job_test_file_by_file".to_string(), "CREATE INDEX e2e_job_test_file_by_file ON e2e_job_test_file (file_id)".to_string());
    // The expected result of a scenario (TEAM-89): scenarios and checks of runs found by the expected
    // file, and checks by the artifact they compared.
    for (name, sql) in [
        ("e2e_library_scenario_by_expected_file", "CREATE INDEX e2e_library_scenario_by_expected_file ON e2e_library_scenario (expected_file_id)"),
        ("e2e_scenario_run_check_by_expected_file", "CREATE INDEX e2e_scenario_run_check_by_expected_file ON e2e_scenario_run_check (expected_file_id)"),
        ("e2e_scenario_run_check_by_artifact", "CREATE INDEX e2e_scenario_run_check_by_artifact ON e2e_scenario_run_check (download_artifact_id)"),
    ] {
        expected.insert(name.to_string(), sql.to_string());
    }
    // Known paths that may no longer work (TEAM-29): the steps whose failed use a run was, found by that run.
    expected.insert(
        "e2e_library_step_by_stale_run".to_string(),
        "CREATE INDEX e2e_library_step_by_stale_run ON e2e_library_step (stale_run_id) WHERE stale_run_id IS NOT NULL".to_string(),
    );
    // Storage nodes: the recordings on each node and those still under the data directory, the
    // files waiting to be removed from a node, and the trigger that notes them (taken word for word
    // as the migration made it).
    for (name, sql) in [
        ("e2e_artifact_by_node", "CREATE INDEX e2e_artifact_by_node ON e2e_artifact (node_id) WHERE node_id IS NOT NULL"),
        ("e2e_artifact_local_recordings", "CREATE INDEX e2e_artifact_local_recordings ON e2e_artifact (id) WHERE node_id IS NULL AND kind = 'video'"),
        ("e2e_storage_node_removal_by_node", "CREATE INDEX e2e_storage_node_removal_by_node ON e2e_storage_node_removal (node_id, id)"),
    ] {
        expected.insert(name.to_string(), sql.to_string());
    }
    let noted = attached(&connection).remove("e2e_artifact_removed_from_node").expect("the trigger e2e_artifact_removed_from_node");
    assert!(noted.contains("WHEN OLD.node_id IS NOT NULL") && noted.contains("e2e_storage_node_removal"), "{noted}");
    expected.insert("e2e_artifact_removed_from_node".to_string(), noted);
    for name in ["e2e_test_file_counted", "e2e_test_file_uncounted", "e2e_test_file_recounted"] {
        let sql = attached(&connection).remove(name).unwrap_or_else(|| panic!("the trigger {name}"));
        assert!(sql.starts_with(&format!("CREATE TRIGGER {name} AFTER ")) && sql.contains("e2e_storage"), "{sql}");
        expected.insert(name.to_string(), sql);
    }
    // The running total of each project's files (`limits.rs`), kept beside the organization's.
    for name in [
        "e2e_artifact_project_counted",
        "e2e_artifact_project_uncounted",
        "e2e_artifact_project_recounted",
        "e2e_test_file_project_counted",
        "e2e_test_file_project_uncounted",
        "e2e_test_file_project_recounted",
    ] {
        let sql = attached(&connection).remove(name).unwrap_or_else(|| panic!("the trigger {name}"));
        assert!(sql.starts_with(&format!("CREATE TRIGGER {name} AFTER ")) && sql.contains("e2e_project_storage"), "{sql}");
        expected.insert(name.to_string(), sql);
    }
    // Only GitHub's repositories are unique by name, in place of the table's own UNIQUE (TEAM-219).
    expected.insert("gh_repo_github".to_string(), "CREATE UNIQUE INDEX gh_repo_github ON gh_repo (owner, name) WHERE host = 'github'".to_string());
    // The automation rules (TEAM-218): found by project, their log by rule, age and issue, and the
    // triggers that keep a rule from catching up on what happened while it did not act.
    for (name, sql) in [
        ("automation_rule_by_project", "CREATE INDEX automation_rule_by_project ON automation_rule (project_id, id)"),
        ("automation_run_by_rule", "CREATE INDEX automation_run_by_rule ON automation_run (rule_id, at)"),
        ("automation_run_by_issue", "CREATE INDEX automation_run_by_issue ON automation_run (issue_id)"),
        ("automation_pending", "CREATE INDEX automation_pending ON automation_run(lease_until) WHERE delivery IS NOT NULL"),
    ] {
        expected.insert(name.to_string(), sql.to_string());
    }
    for name in [
        "automation_on_in_project",
        "automation_on_in_org",
        "automation_all_on_in_org",
        "automation_on_in_instance",
        "automation_project_unarchived",
        "automation_org_unfrozen",
        "automation_newest_event_gone",
    ] {
        let sql = attached(&connection).remove(name).unwrap_or_else(|| panic!("the trigger {name}"));
        assert!(sql.starts_with(&format!("CREATE TRIGGER {name} AFTER ")) && sql.contains("UPDATE automation_rule SET seen_event"), "{sql}");
        expected.insert(name.to_string(), sql);
    }
    // Planning, reminders and restricted tasks. A project can be deleted and its id reused.
    for (name, sql) in [
        ("worklog_by_start", "CREATE INDEX worklog_by_start ON worklog(started_at)"),
        ("one_response_pause", "CREATE UNIQUE INDEX one_response_pause ON response_pause(issue_id) WHERE ended_at IS NULL"),
        ("pauses_by_issue", "CREATE INDEX pauses_by_issue ON response_pause(issue_id)"),
        ("initiative_by_owner", "CREATE INDEX initiative_by_owner ON initiative_update(org_id,owner_id,name,id)"),
        ("initiative_due", "CREATE INDEX initiative_due ON initiative_update(next_at) WHERE reminded=0"),
        ("restricted_project", "CREATE INDEX restricted_project ON restricted_issue(project_id, owner_id)"),
        (
            "initiative_project_removed",
            "CREATE TRIGGER initiative_project_removed BEFORE DELETE ON project BEGIN
    DELETE FROM initiative_update WHERE org_id=OLD.org_id AND EXISTS
        (SELECT 1 FROM json_each(initiative_update.projects) WHERE value=OLD.id);
END",
        ),
        (
            "restricted_member_removed",
            "CREATE TRIGGER restricted_member_removed AFTER DELETE ON org_member BEGIN
    DELETE FROM restricted_reader WHERE user_id=OLD.user_id AND issue_id IN
        (SELECT id FROM restricted_issue WHERE project_id IN (SELECT id FROM project WHERE org_id=OLD.org_id));
END",
        ),
    ] {
        expected.insert(name.to_string(), sql.to_string());
    }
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
    // And `gh_repo` says where a repository is (TEAM-219).
    let added = ["host TEXT notnull=1 default='github' pk=0", "web_url TEXT notnull=0 default=- pk=0"];
    expected.get_mut("gh_repo").unwrap().0.extend(added.map(String::from));
    assert_eq!(definitions(&connection), expected);

    let fresh = Config::for_tests(directory());
    App::new(fresh.clone(), modules()).unwrap();
    assert_eq!(schema(&connection), schema(&Connection::open(fresh.database_path()).unwrap()), "the schema is a new installation's");

    let recorded = migrations(&connection);
    drop(connection);
    App::new(config.clone(), modules()).expect("the next start");
    let connection = Connection::open(config.database_path()).unwrap();
    let mut again = without_added_columns(dump(&connection));
    // Tables later core migrations add, which come empty (org_former_member, TEAM-62).
    again.retain(|table, rows| before.contains_key(table) || !rows.is_empty());
    // Those a later core migration made again are as the first start left them.
    for table in RESHAPED_LATER {
        assert_eq!(again.remove(table).unwrap_or_default(), after.get(table).cloned().unwrap_or_default(), "{table} after a second start");
    }
    let mut before = before;
    before.retain(|table, _| !RESHAPED_LATER.contains(&table.as_str()));
    assert_eq!((again, migrations(&connection)), (before, recorded), "a second start changes nothing");
}

#[test]
fn a_key_is_found_through_its_index() {
    let config = Config::for_tests(directory());
    App::new(config.clone(), modules()).unwrap();
    let connection = Connection::open(config.database_path()).unwrap();

    let mut statement = connection.prepare(&format!("EXPLAIN QUERY PLAN {ISSUE_ID_BY_KEY}")).unwrap();
    let plan: Vec<String> = statement.query_map(("WEB-1", 1), |row| row.get(3)).unwrap().collect::<rusqlite::Result<_>>().unwrap();

    assert!(plan.iter().any(|step| step.contains("issue_by_key")), "the lookup of issue_id_by_key uses the index issue_by_key: {plan:?}");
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
    let mut after = counts(&connection);
    // The running totals of the storage quota (TEAM-63) are new: a row for each organization with files.
    for table in ["org_storage", "e2e_storage"] {
        if !before.contains_key(table) {
            after.remove(table);
        }
    }
    assert_eq!(after, before, "every table has as many rows as before");
    assert!(violations(&connection).is_empty(), "{:?}", violations(&connection));
    assert_eq!(unique(&connection, "project"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "wiki_space"), BTreeSet::from(["org_id,key".to_string()]));
    assert_eq!(unique(&connection, "issue"), BTreeSet::from(["project_id,number".to_string()]));
    println!("migrated: {}", migrations(&connection).join(", "));
    println!("the migrated copy: {}", config.database_path().display());
}
