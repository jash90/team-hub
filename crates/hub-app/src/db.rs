//! SQLite: one writing connection behind a lock, and a read-only connection per thread.
//!
//! Reads run on whichever thread asks (a request's thread, or a Rayon worker in its parallel
//! work), and several can run at once (WAL). Writes are never taken on a Rayon worker. A read inside a write does not see the write; code running in a transaction must use
//! the transaction it was given.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use chrono::{SecondsFormat, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Params, Row, Transaction};

use crate::error::{ApiError, ApiResult};

static NEXT_DB: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static READERS: RefCell<HashMap<u64, Rc<Connection>>> = RefCell::new(HashMap::new());
}

pub struct Db {
    id: u64,
    path: PathBuf,
    writer: Mutex<Connection>,
}

fn configure(connection: &Connection) -> rusqlite::Result<()> {
    connection.busy_timeout(std::time::Duration::from_secs(10))?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;

    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> ApiResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let writer = Connection::open(path)?;
        writer.pragma_update(None, "journal_mode", "WAL")?;
        configure(&writer)?;
        writer.execute_batch(
            "CREATE TABLE IF NOT EXISTS migration (
                namespace TEXT NOT NULL,
                version INTEGER NOT NULL,
                applied_at TEXT NOT NULL,
                PRIMARY KEY (namespace, version)
            )",
        )?;

        Ok(Self { id: NEXT_DB.fetch_add(1, Ordering::Relaxed), path: path.to_path_buf(), writer: Mutex::new(writer) })
    }

    fn reader(&self) -> ApiResult<Rc<Connection>> {
        READERS.with(|readers| {
            if let Some(connection) = readers.borrow().get(&self.id) {
                return Ok(connection.clone());
            }

            let connection = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
            )?;
            configure(&connection)?;
            let connection = Rc::new(connection);
            readers.borrow_mut().insert(self.id, connection.clone());

            Ok(connection)
        })
    }

    pub fn read<T>(&self, work: impl FnOnce(&Connection) -> ApiResult<T>) -> ApiResult<T> {
        let connection = self.reader()?;

        work(&connection)
    }

    /// The writing connection, once whoever has it lets go.
    ///
    /// Never taken on a Rayon worker: one that waits here cannot help with the parallel work of
    /// whoever holds the connection, and when every worker waits, nothing goes on. Holding it
    /// and using the pool is fine.
    fn writer(&self) -> MutexGuard<'_, Connection> {
        debug_assert!(
            rayon::current_thread_index().is_none(),
            "the writing connection was asked for on a Rayon worker; write from App::run or a thread of your own"
        );

        self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs `work` in a transaction; an error rolls everything back.
    pub fn write<T>(&self, work: impl FnOnce(&Transaction) -> ApiResult<T>) -> ApiResult<T> {
        let mut writer = self.writer();
        let transaction = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;

        Ok(result)
    }

    /// Runs `work` in a transaction and takes everything back, also when it succeeded.
    pub fn rehearse<T>(&self, work: impl FnOnce(&Transaction) -> ApiResult<T>) -> ApiResult<T> {
        let mut writer = self.writer();
        let transaction = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.rollback()?;

        Ok(result)
    }

    /// Applies the migrations of `namespace` that have not run yet, in order. One that starts with
    /// [`FOREIGN_KEYS_OFF`] runs with foreign keys off (docs/modules.md, "Rebuilding a table").
    pub fn migrate(&self, namespace: &str, migrations: &[&str]) -> ApiResult<()> {
        for (index, sql) in migrations.iter().enumerate() {
            let version = index as i64 + 1;

            if sql.trim_start().starts_with(FOREIGN_KEYS_OFF) {
                self.migrate_without_foreign_keys(namespace, version, sql)?;
                continue;
            }

            self.write(|tx| {
                if applied(tx, namespace, version)? {
                    return Ok(());
                }

                tx.execute_batch(sql).map_err(|error| ApiError::internal(format!("migration {namespace}/{version}: {error}")))?;
                tx.execute("INSERT INTO migration (namespace, version, applied_at) VALUES (?1, ?2, ?3)", (namespace, version, now_iso()))?;

                Ok(())
            })?;
        }

        Ok(())
    }

    /// A migration that rebuilds tables others point to. `PRAGMA foreign_keys` does nothing inside a
    /// transaction, so it is switched off before the transaction begins, and on again however this
    /// ends. With foreign keys on, `DROP TABLE project` would first delete every project and so,
    /// through `ON DELETE CASCADE`, the rows of some forty tables of the core and the modules.
    ///
    /// The indexes and triggers of a rebuilt table go with the old table, the modules' among them
    /// (jira's `jira_issue_gone` and `jira_issue_deleted` on `issue`): what was there before is put
    /// back from `sqlite_master`, in the same transaction, once the migration's SQL up to
    /// [`RESTORE_HERE`] has run. A migration of the core cannot name the modules' triggers itself:
    /// it does not know which modules the build has, and a module's own migration to put them back
    /// would leave them missing until that module's migrations run, or for good in a build without it.
    ///
    /// Before the version is written down, `PRAGMA foreign_key_check` must find nothing: a row that
    /// points nowhere rolls everything back, and the error names its table.
    fn migrate_without_foreign_keys(&self, namespace: &str, version: i64, sql: &str) -> ApiResult<()> {
        let failed = |error: rusqlite::Error| ApiError::internal(format!("migration {namespace}/{version}: {error}"));
        let mut writer = self.writer();

        // Every start comes by here: one that has nothing to do leaves the connection alone.
        if applied(&writer, namespace, version)? {
            return Ok(());
        }

        let off = ForeignKeysOff::new(&mut writer)?;
        let tx = off.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let attached = attached_objects(&tx)?;
        let (rebuild, afterwards) = sql.split_once(RESTORE_HERE).unwrap_or((sql, ""));

        tx.execute_batch(rebuild).map_err(failed)?;

        for (name, table, create) in &attached {
            let gone: bool = tx.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)", [name], |row| row.get(0))?;
            let rebuilt: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [table], |row| row.get(0))?;

            if gone && rebuilt {
                tx.execute_batch(create).map_err(failed)?;
            }
        }

        tx.execute_batch(afterwards).map_err(failed)?;

        let broken = query_all(&tx, "SELECT DISTINCT \"table\" || ' → ' || parent FROM pragma_foreign_key_check ORDER BY 1", [], |row| row.get::<_, String>(0))?;

        if !broken.is_empty() {
            return Err(ApiError::internal(format!(
                "migration {namespace}/{version}: rows point to rows that do not exist ({}); nothing was changed",
                broken.join(", ")
            )));
        }

        tx.execute("INSERT INTO migration (namespace, version, applied_at) VALUES (?1, ?2, ?3)", (namespace, version, now_iso()))?;
        tx.commit()?;

        Ok(())
    }
}

/// The first line of a migration that runs with foreign keys off: one that rebuilds a table
/// (docs/modules.md, "Rebuilding a table").
pub const FOREIGN_KEYS_OFF: &str = "-- foreign_keys: off";

/// In a migration with [`FOREIGN_KEYS_OFF`], the line where the indexes and triggers of the tables
/// it rebuilt come back, so that what follows can drop or change them. Without it they come back
/// at the end.
pub const RESTORE_HERE: &str = "-- indexes and triggers come back here";

/// The migrations a database has had, against the ones this build knows.
#[derive(Debug, PartialEq, Eq)]
pub struct Standing {
    /// It has had none: it was just made.
    pub fresh: bool,
    /// How many of this build it has not had.
    pub pending: usize,
    /// The namespaces where it has had more than this build knows: a newer version migrated it.
    pub ahead: Vec<Ahead>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ahead {
    pub namespace: String,
    /// The last migration the database has had.
    pub version: i64,
    /// The last one this build knows.
    pub known: i64,
}

/// How the database behind `connection` stands against `known`: how many migrations each namespace of
/// this build has. A namespace that is not of this build says nothing: a build may leave a module out.
pub fn standing(connection: &Connection, known: &[(&str, usize)]) -> ApiResult<Standing> {
    let had: Vec<(String, i64)> = query_all(connection, "SELECT namespace, version FROM migration", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut standing = Standing { fresh: had.is_empty(), pending: 0, ahead: Vec::new() };

    for (namespace, count) in known {
        let versions: Vec<i64> = had.iter().filter(|(of, _)| of == namespace).map(|(_, version)| *version).collect();
        let known = *count as i64;

        // Counted one by one, as `migrate` runs them: the last one says nothing of a gap before it.
        standing.pending += count - versions.iter().filter(|version| **version <= known).count();

        if let Some(version) = versions.into_iter().max().filter(|version| *version > known) {
            standing.ahead.push(Ahead { namespace: namespace.to_string(), version, known });
        }
    }

    Ok(standing)
}

fn applied(connection: &Connection, namespace: &str, version: i64) -> ApiResult<bool> {
    let applied: Option<i64> =
        connection.query_row("SELECT 1 FROM migration WHERE namespace = ?1 AND version = ?2", (namespace, version), |row| row.get(0)).optional()?;

    Ok(applied.is_some())
}

/// Every index and trigger written in SQL (not the ones a UNIQUE or PRIMARY KEY makes), with its
/// table and the statement that made it, in the order they were made.
fn attached_objects(connection: &Connection) -> ApiResult<Vec<(String, String, String)>> {
    query_all(
        connection,
        "SELECT name, tbl_name, sql FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL ORDER BY rowid",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

/// The writing connection with foreign keys off and `legacy_alter_table` on, until this is dropped.
///
/// Why the legacy flag (tried on SQLite 3.54.1, TEAM-61): with it off, `ALTER TABLE project_next
/// RENAME TO project` checks every trigger and view of the schema and fails with "error in trigger
/// jira_issue_deleted: no such table: main.project", because jira's triggers name `project` in their
/// bodies and `project` was just dropped. With it on, the rename checks and rewrites nothing else: the
/// triggers of other tables and the `REFERENCES project` of the tables pointing to it are left as
/// they are, and point to the new table once it has the old one's name.
struct ForeignKeysOff<'a>(&'a mut Connection);

impl<'a> ForeignKeysOff<'a> {
    fn new(connection: &'a mut Connection) -> ApiResult<Self> {
        connection.pragma_update(None, "foreign_keys", false)?;
        // From here on, every way out puts both back.
        let off = Self(connection);
        off.0.pragma_update(None, "legacy_alter_table", true)?;
        let on: bool = off.0.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;

        if on {
            return Err(ApiError::internal("foreign keys could not be switched off: the writing connection is in a transaction"));
        }

        Ok(off)
    }
}

impl Drop for ForeignKeysOff<'_> {
    fn drop(&mut self) {
        let back = self
            .0
            .pragma_update(None, "legacy_alter_table", false)
            .and_then(|()| self.0.pragma_update(None, "foreign_keys", true))
            .and_then(|()| self.0.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, bool>(0)));

        match back {
            Ok(true) => {}
            Ok(false) => tracing::error!("foreign keys stay off on the writing connection after a migration"),
            Err(error) => tracing::error!("foreign keys may stay off on the writing connection after a migration: {error}"),
        }
    }
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn query_all<T>(connection: &Connection, sql: &str, params: impl Params, map: impl FnMut(&Row) -> rusqlite::Result<T>) -> ApiResult<Vec<T>> {
    let mut statement = connection.prepare_cached(sql)?;
    let rows = statement.query_map(params, map)?.collect::<rusqlite::Result<Vec<T>>>()?;

    Ok(rows)
}

pub fn query_one<T>(connection: &Connection, sql: &str, params: impl Params, map: impl FnOnce(&Row) -> rusqlite::Result<T>) -> ApiResult<Option<T>> {
    let mut statement = connection.prepare_cached(sql)?;

    Ok(statement.query_row(params, map).optional()?)
}

/// `?, ?, ?` for an `IN (...)` list of `count` values.
pub fn placeholders(count: usize) -> String {
    vec!["?"; count.max(1)].join(", ")
}
