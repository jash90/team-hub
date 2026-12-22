//! A copy of the database from before a start migrates it (TEAM-175).
//!
//! A migration cannot be taken back: what it dropped or rewrote is gone once it is committed. So a
//! start that has migrations to run on a database that is not new first copies the database
//! (`before_migrating`) to `backups/<time>-before-migrating.db` under the data directory. A start with
//! nothing to migrate makes no copy, nor does one that makes the database.
//!
//! - The copy is one file that needs nothing beside it: `VACUUM INTO` reads one snapshot, with what
//!   is still in the write-ahead log and without a write nobody finished. It has a name that ends
//!   in `.part` until it is whole and SQLite has checked it, so a server killed half way never
//!   leaves a broken copy under the name of a good one.
//! - The migrations of one upgrade have one copy. When they fail, the copy stays, and the starts that
//!   try them again right away make no other: each would hold a database that is part of the way
//!   through. `UNFINISHED` names that copy until a start gets through (`migrated`), of this version
//!   or of the one before it.
//! - A version from before this service, or a server that was never stopped, may go on writing after
//!   such a failure and says nothing here. So a try more than an hour after the last copy
//!   (`TRIES_HOURS`) makes another, beside the first one, which nothing but its age removes meanwhile.
//! - At most [`KEPT`] copies stay, that first one and the newest, and none for longer than [`KEPT_DAYS`]
//!   days: the cleanup of old data (`services::retention`) looks every hour.
//!
//! A copy belongs to no organization and holds the data of all of them, with password hashes and
//! sessions, and of the ones deleted since it was made. No route serves it, only the account the
//! server runs under can read it, and the log says where it is and no more.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use rusqlite::{Connection, OpenFlags};

use super::storage::size_text;
use crate::config::{Config, MIGRATION_COPY_VAR};
use crate::db::{standing, Ahead, Db};
use crate::error::{ApiError, ApiResult};

/// How many copies stay.
pub const KEPT: usize = 3;
/// No copy stays longer than this, so neither does what it holds of a deleted organization.
pub const KEPT_DAYS: i64 = 30;
/// For this long after a copy, the starts that try failed migrations again make no other. So what no
/// copy holds, when one of them gets through, was written in the last hour.
const TRIES_HOURS: i64 = 1;

/// A copy's name is the time it was made, in UTC and without colons, and this.
const NAME: &str = "-before-migrating.db";
const TIME: &str = "%Y-%m-%dT%H-%M-%S%.3fZ";
/// What follows the name of a copy that is not whole yet.
const PART: &str = ".part";
/// The file with the name of the copy whose migrations no start has got through yet.
const UNFINISHED: &str = "unfinished-migration";

pub fn folder(config: &Config) -> PathBuf {
    config.data_dir.join("backups")
}

/// Called by every start before its first migration, with how many migrations each namespace of this
/// build has. Copies the database when there is something to migrate, and stops the start when that
/// fails: nothing is migrated then. Says so in the log, and goes on, when the database has had
/// migrations this build does not know.
pub fn before_migrating(config: &Config, db: &Db, known: &[(&str, usize)]) -> ApiResult<()> {
    let standing = db.read(|connection| standing(connection, known))?;

    if !standing.ahead.is_empty() {
        tracing::error!("{}", older_than_database(config, known, &standing.ahead));
    }

    if standing.fresh || standing.pending == 0 || !config.migration_copy {
        return Ok(());
    }

    copy(config, db, Utc::now()).map_err(|error| {
        ApiError::internal(format!(
            "the database could not be copied before migrating it, so nothing was migrated: {}. {MIGRATION_COPY_VAR}=off starts without a copy, \
             for those who make their own",
            error.message
        ))
    })
}

/// Called by a start that got through its migrations, or had none to run: the next ones get a copy
/// of their own.
pub fn migrated(config: &Config) {
    match fs::remove_file(folder(config).join(UNFINISHED)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            tracing::warn!("the next migrations will not get a copy of their own: {UNFINISHED} in {} cannot be removed: {error}", folder(config).display());
        }
        _ => {}
    }
}

/// Removes the copies older than [`KEPT_DAYS`] days, and what is left of one that was never finished.
pub fn clean_up(config: &Config, now: DateTime<Utc>) -> ApiResult<()> {
    for copy in copies(&folder(config))?.iter().filter(|copy| copy.made < now - Duration::days(KEPT_DAYS)) {
        remove(copy);
    }

    Ok(())
}

/// What the log says when this build is older than the database: what is newer there, that it
/// starts all the same, and which copy to go back to. That is the newest copy whose every
/// migration this build knows, and not simply the newest: a newer version may have migrated twice.
pub fn older_than_database(config: &Config, known: &[(&str, usize)], ahead: &[Ahead]) -> String {
    let newer: Vec<String> =
        ahead.iter().map(|ahead| format!("{} is at migration {} and this version knows {}", ahead.namespace, ahead.version, ahead.known)).collect();
    let folder = folder(config);
    let understood = |copy: &Copy| copy.whole && open(&copy.path).and_then(|copy| standing(&copy, known)).is_ok_and(|standing| standing.ahead.is_empty());
    let way_back = match copies(&folder).unwrap_or_default().into_iter().find(understood) {
        Some(copy) => format!(
            "or go back to the copy from before it, without what was written since: stop the server, remove team-hub.db-wal and team-hub.db-shm and put {} \
             in the place of {}",
            copy.path.display(),
            config.database_path().display()
        ),
        None => format!("or go back to a copy of your own from before it: there is none in {}", folder.display()),
    };

    format!(
        "this version of team-hub is older than its database: {}. It starts, but a newer version changed the database: this one may not understand \
         what it reads there, and may write what the newer one does not expect. Start the newer version again, {way_back}",
        newer.join(", ")
    )
}

/// A file of this service: a copy, or the part of one that a killed server left.
struct Copy {
    path: PathBuf,
    made: DateTime<Utc>,
    bytes: u64,
    whole: bool,
}

/// The copies in `folder`, the newest first. Only what has the name of one: any other file there is
/// somebody else's.
fn copies(folder: &Path) -> ApiResult<Vec<Copy>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut copies = Vec::new();

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((time, rest)) = name.to_str().and_then(|name| name.split_once(NAME)) else { continue };
        let Ok(made) = NaiveDateTime::parse_from_str(time, TIME) else { continue };

        // A part has its journal beside it while SQLite writes it.
        if rest.is_empty() || rest.starts_with(PART) {
            copies.push(Copy { path: entry.path(), made: made.and_utc(), bytes: entry.metadata()?.len(), whole: rest.is_empty() });
        }
    }

    copies.sort_by(|one, other| other.made.cmp(&one.made));

    Ok(copies)
}

fn remove(copy: &Copy) {
    match fs::remove_file(&copy.path) {
        Ok(()) => tracing::info!("removed a copy of the database: {}", copy.path.display()),
        Err(error) => tracing::warn!("the copy of the database {} cannot be removed: {error}", copy.path.display()),
    }
}

/// The copy whose migrations no start has got through yet. `None` when it is not there: the server was
/// killed before the copy had its name, or somebody took it away.
fn unfinished(folder: &Path) -> Option<PathBuf> {
    let name = fs::read_to_string(folder.join(UNFINISHED)).ok()?;

    Some(folder.join(name)).filter(|copy| copy.is_file())
}

fn copy(config: &Config, db: &Db, now: DateTime<Utc>) -> ApiResult<()> {
    let folder = folder(config);

    make_folder(&folder)?;
    copies(&folder)?.iter().filter(|copy| !copy.whole).for_each(remove);
    clean_up(config, now)?;

    let first = unfinished(&folder);

    if let Some(first) = &first {
        tracing::warn!("an earlier start did not get through its migrations; the copy of the database from before them stays: {}", first.display());

        // On both sides of now: a clock may have been set back.
        if copies(&folder)?.iter().any(|copy| (now - copy.made).abs() < Duration::hours(TRIES_HOURS)) {
            return Ok(());
        }
    }

    let size = db.read(size)?;
    make_room(config, &folder, size, first.as_deref())?;

    let started = Instant::now();
    tracing::info!("copying the database before migrating it ({})", text(size));

    let name = format!("{}{NAME}", now.format(TIME));
    let (path, part) = (folder.join(&name), folder.join(format!("{name}{PART}")));
    let made = write(db, &part).and_then(|()| {
        // The note first: killed between the two, the server finds a note about no copy and makes one.
        if first.is_none() {
            fs::write(folder.join(UNFINISHED), &name)?;
        }

        Ok(fs::rename(&part, &path)?)
    });

    if made.is_err() {
        let _ = fs::remove_file(&part);
    }

    made?;
    tracing::info!("the database from before the migrations is in {} (it took {:.1} s)", path.display(), started.elapsed().as_secs_f64());
    // The new one stays whatever its time says: a clock may have been set back.
    let stay: Vec<PathBuf> = first.into_iter().chain([path]).collect();
    copies(&folder)?.iter().filter(|copy| !stay.contains(&copy.path)).skip(KEPT - stay.len()).for_each(remove);

    Ok(())
}

/// A folder only the account the server runs under can enter. One that is there already keeps its
/// mode: it may hold copies somebody else makes, and ours are closed by themselves.
fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    builder.create(folder)
}

/// What a copy of the database takes, in bytes: its pages but for the free ones.
fn size(connection: &Connection) -> ApiResult<u64> {
    let bytes: i64 = connection.query_row(
        "SELECT (page_count - freelist_count) * page_size FROM pragma_page_count, pragma_freelist_count, pragma_page_size",
        [],
        |row| row.get(0),
    )?;

    Ok(u64::try_from(bytes).unwrap_or(0))
}

fn text(bytes: u64) -> String {
    size_text(i64::try_from(bytes).unwrap_or(i64::MAX))
}

/// Sees to it that a copy of `size` bytes fits, with twice as much for the migrations after it: one that
/// rebuilds the tables writes them again to the write-ahead log, and then from there to the end of
/// the database, while the log keeps its size. A copy that left no room for that would end in a full
/// disk and a database that takes no write. The disk kept for the database (`TEAM_HUB_DISK_RESERVE`)
/// is there for this and counts as free. Older copies go when that is enough, the oldest first, but
/// for `first`, the one from before migrations no start has got through; when it is not enough,
/// they stay. A disk the server cannot measure stops nothing.
fn make_room(config: &Config, folder: &Path, size: u64, first: Option<&Path>) -> ApiResult<()> {
    let needed = size.saturating_mul(3);
    let mut older = copies(folder)?;
    older.retain(|copy| Some(copy.path.as_path()) != first);

    while let Some(free) = config.free_space.at(folder).filter(|free| *free < needed) {
        let enough = free.saturating_add(older.iter().map(|copy| copy.bytes).sum()) >= needed;

        match older.pop().filter(|_| enough) {
            Some(oldest) => remove(&oldest),
            None => {
                return Err(ApiError::internal(format!(
                    "{} more of free disk is needed in {} ({} are free; the copy and the migrations take up to {})",
                    text(needed - free),
                    folder.display(),
                    text(free),
                    text(needed)
                )))
            }
        }
    }

    Ok(())
}

/// Writes the database to the new file `part` and has SQLite check it.
fn write(db: &Db, part: &Path) -> ApiResult<()> {
    let target = part.to_str().ok_or_else(|| ApiError::internal(format!("{} is not a name SQLite takes", part.display())))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // `VACUUM INTO` takes a file that is empty and leaves it its mode, so nobody else ever reads the copy.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(part)?;

    db.read(|connection| Ok(connection.execute("VACUUM INTO ?1", [target])?))?;

    let found: String = open(part)?.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;

    if found != "ok" {
        return Err(ApiError::internal(format!("SQLite found a fault in the copy, so either the database or the disk is damaged: {found}")));
    }

    file.sync_all()?;

    Ok(())
}

/// Opens a copy for reading, which leaves no other file beside it.
fn open(path: &Path) -> ApiResult<Connection> {
    Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?)
}
