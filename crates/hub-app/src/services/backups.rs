//! The copies of the database: before a start migrates it (TEAM-175), every day, and when whoever runs
//! the server asks for one (TEAM-180).
//!
//! They are files `<time>-<kind>.db` in `backups/` under the data directory. A kind is cleaned up by
//! its own rules, and how many there are of one never removes one of another.
//!
//! - A copy is one file that needs nothing beside it: `VACUUM INTO` reads one snapshot, with what
//!   is still in the write-ahead log and without a write nobody finished. It has a name that ends
//!   in `.part` until it is whole and SQLite has checked it, so a server killed half way never
//!   leaves a broken copy under the name of a good one.
//! - It holds up no write: it reads on a connection of its own, and in WAL mode a reader and the
//!   writer do not wait for each other. The log grows by what is written meanwhile, and keeps that size.
//! - No copy the server makes by itself stays for longer than [`KEPT_DAYS`] days: the cleanup of old
//!   data (`services::retention`) looks every hour.
//! - Its age is what its name says. One dated more than a day from now was made while the clock was
//!   ahead: it counts as the oldest, so it goes first and takes the place of no copy made since.
//!
//! ## Before migrating
//!
//! A migration cannot be taken back: what it dropped or rewrote is gone once it is committed. So a
//! start that has migrations to run on a database that is not new first copies the database
//! (`before_migrating`). A start with nothing to migrate makes no copy, nor does one that makes the
//! database.
//!
//! - The migrations of one upgrade have one copy. When they fail, the copy stays, and the starts that
//!   try them again right away make no other: each would hold a database that is part of the way
//!   through. `UNFINISHED` names that copy until a start gets through (`migrated`), of this version
//!   or of the one before it.
//! - A version from before this service, or a server that was never stopped, may go on writing after
//!   such a failure and says nothing here. So a try more than an hour after the last copy
//!   (`TRIES_HOURS`) makes another, beside the first one, which nothing but its age removes meanwhile.
//! - At most [`KEPT`] copies stay, that first one and the newest.
//!
//! ## Every day
//!
//! The hourly cleanup makes one (`run_due`) once the newest is a day old, and then the newest
//! `TEAM_HUB_BACKUPS` stay. A daily copy only ever takes disk that nothing else needs:
//!
//! - It is made when it leaves free the disk kept for the database (`TEAM_HUB_DISK_RESERVE`), which
//!   uploads never take, and what the next migration may take ([`MIGRATION_TAKES`] times the
//!   database), whichever is more. Older ones go when that is enough, but never the newest before
//!   there is a newer one: a database that broke meanwhile cannot be copied.
//! - Daily copies go, the oldest first and the last one too, as soon as a file or the next migration
//!   needs their room (`give_way`), if that helps. Files and the database itself grow until they
//!   fill the disk, and copies that stayed would have uploads refused that much earlier.
//!
//! So a volume of 5 GB with 2 GB kept and a database of 120 MB has its seven copies (840 MB) while the
//! files take less than about 2 GB, then fewer, and none once the files take all but the 2 GB. A
//! database of 1 GB there has one at most, and a larger one none: its next migration could lack its room.
//!
//! ## By hand
//!
//! `team-hub backup` (`by_hand`) makes one, whether the server runs or not. The server never removes
//! it, so it is made only where it leaves the same disk free as a daily one, or on another disk. What it
//! makes in the data directory belongs to the server's account, whoever runs the command.
//!
//! ## Uploads
//!
//! No upload is refused because of a daily copy (`leaves_reserve`): they count as free, since they go
//! once the file is accepted. The others stay, and are part of the disk kept for the database as long as
//! what they leave of it is at least half, for the database to go on writing, and as much as the next
//! migration takes.
//!
//! A copy belongs to no organization and holds the data of all of them, with password hashes and
//! sessions, and of the ones deleted since it was made. No route serves it, only the account the
//! server runs under can read it, and the log says where it is and no more.

use std::cmp::Reverse;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use hub_core::{DatabaseCopies, DatabaseCopy};
use rusqlite::{Connection, OpenFlags};

use super::storage::size_text;
use crate::config::{database_in, Config, FreeSpace, MIGRATION_COPY_VAR};
use crate::db::{standing, Ahead, Db};
use crate::error::{ApiError, ApiResult};

/// How many copies from before a migration stay.
pub const KEPT: usize = 3;
/// No copy the server makes by itself stays longer than this, so neither does what it holds of a
/// deleted organization.
pub const KEPT_DAYS: i64 = 30;
/// A day after the newest daily copy the next one is due.
const DAILY_HOURS: i64 = 24;
/// How many times the size of the database a start that migrates it may take: once for the copy, and
/// twice for a migration that rebuilds the tables. It writes them again to the write-ahead log, and
/// then from there to the end of the database, while the log keeps its size.
const MIGRATION_TAKES: u64 = 3;
/// For this long after a copy, the starts that try failed migrations again make no other. So what no
/// copy holds, when one of them gets through, was written in the last hour.
const TRIES_HOURS: i64 = 1;

/// Why a copy was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    BeforeMigrating,
    Daily,
    ByHand,
}

impl Kind {
    const ALL: [Self; 3] = [Self::BeforeMigrating, Self::Daily, Self::ByHand];

    /// What follows the time in the name of such a copy.
    fn ending(self) -> &'static str {
        match self {
            Self::BeforeMigrating => "-before-migrating.db",
            Self::Daily => "-daily.db",
            Self::ByHand => "-by-hand.db",
        }
    }

    /// The name of a copy made at `time`.
    fn name(self, time: DateTime<Utc>) -> String {
        format!("{}{}", time.format(TIME), self.ending())
    }
}

/// The time in a copy's name, in UTC and without colons.
const TIME: &str = "%Y-%m-%dT%H-%M-%S%.3fZ";
/// What follows the name of a copy that is not whole yet.
const PART: &str = ".part";
/// The file with the name of the copy whose migrations no start has got through yet.
const UNFINISHED: &str = "unfinished-migration";

pub fn folder(config: &Config) -> PathBuf {
    folder_in(&config.data_dir)
}

fn folder_in(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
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

/// Removes the copies older than [`KEPT_DAYS`] days but for the ones made by hand, and what is left of
/// any that was never finished.
pub fn clean_up(config: &Config, now: DateTime<Utc>) -> ApiResult<()> {
    let ours = |copy: &&Copy| copy.kind != Kind::ByHand || !copy.whole;

    for copy in copies(&folder(config), now)?.iter().filter(ours).filter(|copy| copy.made < now - Duration::days(KEPT_DAYS)) {
        remove(copy);
    }

    Ok(())
}

/// Makes the daily copy when it is due, in the hourly cleanup and after everything else of it: what
/// is past its time is not in the copy. An error when there is no room for it, or it is not whole.
pub fn run_due(config: &Config, db: &Db, now: DateTime<Utc>) -> ApiResult<()> {
    // The database has grown, and something else may have filled the disk.
    give_way(config, 0);

    if config.daily_copies == 0 {
        return Ok(());
    }

    let folder = folder(config);
    let (daily, parts): (Vec<Copy>, Vec<Copy>) = copies_of(&folder, Kind::Daily, now)?.into_iter().partition(|copy| copy.whole);

    // On both sides of now: a clock may have been set back.
    if daily.iter().any(|copy| (now - copy.made).abs() < Duration::hours(DAILY_HOURS)) {
        return Ok(());
    }

    make_folder(&folder)?;
    parts.iter().for_each(remove);

    let size = db.read(size)?;
    let needed = size.saturating_add(room_left(&config.data_dir, config.disk_reserve_bytes, &folder));
    make_room(config, needed, daily.into_iter().skip(1).collect())
        .map_err(|free| no_room(&folder, needed, free, "the copy and what stays free beside it take"))?;

    let started = Instant::now();
    let path = db.read(|connection| make(connection, &folder, &Kind::Daily.name(now)))?;
    tracing::info!("the daily copy of the database is in {} ({}, it took {:.1} s)", path.display(), text(size), started.elapsed().as_secs_f64());
    // The new one is the first of them: one less than a day from now would have been a reason to make none.
    copies_of(&folder, Kind::Daily, now)?.iter().skip(config.daily_copies).for_each(remove);

    Ok(())
}

/// Whether a file of `incoming` bytes leaves the disk kept for the database (`TEAM_HUB_DISK_RESERVE`)
/// when `free` bytes are free now, whatever the copies take. Removes nothing: the file may still be
/// refused for another reason. Whoever accepts it calls `give_way`.
pub fn leaves_reserve(config: &Config, free: u64, incoming: u64) -> bool {
    let [reserve, _] = rooms(&config.data_dir, config.disk_reserve_bytes);

    free.saturating_add(taken(&config.data_dir, |kind| kind == Kind::Daily)) >= reserve.saturating_add(incoming)
}

/// Removes daily copies, the oldest first, while a file of `incoming` bytes that was accepted takes the
/// disk kept for the database, or what the next migration may take, and removing them helps. Asked
/// before the file is written when its size is known, and once more, with 0, when it is there.
pub fn give_way(config: &Config, incoming: u64) {
    let folder = folder(config);
    let free = |needed: u64| {
        let mut daily = copies_of(&folder, Kind::Daily, Utc::now()).unwrap_or_default();
        daily.retain(|copy| copy.whole);

        // On a disk of their own they take nothing from the files and the database.
        daily.is_empty() || !same_disk(&config.data_dir, &folder) || make_room(config, needed, daily).is_ok()
    };
    let [reserve, migration] = rooms(&config.data_dir, config.disk_reserve_bytes);

    // Where all of them are not enough for one of the two, they stay unless they are for the other.
    free(reserve.saturating_add(incoming));
    free(migration.saturating_add(incoming));
}

/// Copies the database of the server that keeps its data in `data_dir`, running or not, for whoever
/// runs it: into `folder`, or `backups/` in the data directory, where what it makes belongs to the
/// account the database does. It needs no [`Config`], whose reading makes a secret key where there is
/// none, and changes nothing but for the copy. Answers where the copy is.
pub fn by_hand(data_dir: &Path, folder: Option<&Path>, disk_reserve: i64, free_space: &FreeSpace, now: DateTime<Utc>) -> ApiResult<PathBuf> {
    let database = database_in(data_dir);

    if !database.is_file() {
        return Err(ApiError::internal(format!(
            "there is no database at {}; TEAM_HUB_DATA_DIR has to name the data directory of the server",
            database.display()
        )));
    }

    let servers = folder_in(data_dir);
    let folder = folder.unwrap_or(&servers);
    let connection = open_database(&database)?;
    // The folder is made once the copy has its room, so its disk is the one of what is there already.
    let there = folder.ancestors().find(|folder| folder.exists()).unwrap_or(folder);
    let needed = size(&connection)?.saturating_add(room_left(data_dir, disk_reserve, there));

    if let Some(free) = free_space.at(there).filter(|free| *free < needed) {
        let error = no_room(folder, needed, free, "the copy and what stays free beside it take");
        return Err(ApiError::internal(format!("the database was not copied: {}. Name a folder on another disk: team-hub backup <folder>", error.message)));
    }

    let new = folder == servers && !folder.exists();
    make_folder(folder).map_err(|error| ApiError::internal(format!("the folder {} cannot be made: {error}", folder.display())))?;

    if new {
        give_to_server(folder, &database).map_err(|error| {
            let _ = fs::remove_dir(folder);
            ApiError::internal(format!(
                "the database was not copied: only this account could use {}, and not the server ({error}). Run the command as the account the server \
                 runs under, or name a folder: team-hub backup <folder>",
                folder.display()
            ))
        })?;
    }

    let copy = make(&connection, folder, &Kind::ByHand.name(now))?;

    // Where that fails, the folder is one that other accounts may write in: the copy stays with this one.
    if folder == servers {
        let _ = give_to_server(&copy, &database);
    }

    Ok(copy)
}

/// Gives what this account made in the data directory to the account the database belongs to, which is
/// the server's: run with sudo, the command would leave a folder the server cannot enter, and then no
/// daily copy is made and a start that migrates stops.
#[cfg(unix)]
fn give_to_server(made: &Path, database: &Path) -> io::Result<()> {
    use std::os::unix::fs::{lchown, MetadataExt};

    // Not what a link leads to: the server's account can put one there, and root would give it any file.
    let (made_by, server) = (fs::symlink_metadata(made)?, fs::metadata(database)?);

    if made_by.uid() == server.uid() { Ok(()) } else { lchown(made, Some(server.uid()), Some(server.gid())) }
}

#[cfg(not(unix))]
fn give_to_server(_made: &Path, _database: &Path) -> io::Result<()> {
    Ok(())
}

/// What the instance's administrator sees of the copies (Settings → Storage).
pub fn overview(config: &Config) -> DatabaseCopies {
    let now = Utc::now();
    let mut copies = copies(&folder(config), now).unwrap_or_else(|error| {
        tracing::warn!("the copies of the database cannot be listed: {}", error.message);
        Vec::new()
    });
    copies.retain(|copy| copy.whole);

    DatabaseCopies {
        daily: config.daily_copies as i64,
        count: copies.len() as i64,
        // How old one from a clock that was ahead is nobody knows, so it cannot say that none is late.
        newest: copies.first().filter(|copy| !copy.from_later(now)).map(|copy| DatabaseCopy {
            made_at: copy.made.to_rfc3339_opts(SecondsFormat::Millis, true),
            bytes: i64::try_from(copy.bytes).unwrap_or(i64::MAX),
        }),
    }
}

/// What the log says when this build is older than the database: what is newer there, that it
/// starts all the same, and which copy to go back to. That is the newest copy whose every
/// migration this build knows, and not simply the newest: a newer version may have migrated twice.
pub fn older_than_database(config: &Config, known: &[(&str, usize)], ahead: &[Ahead]) -> String {
    let newer: Vec<String> =
        ahead.iter().map(|ahead| format!("{} is at migration {} and this version knows {}", ahead.namespace, ahead.version, ahead.known)).collect();
    let folder = folder(config);
    let understood = |copy: &Copy| copy.whole && open(&copy.path).and_then(|copy| standing(&copy, known)).is_ok_and(|standing| standing.ahead.is_empty());
    let way_back = match copies(&folder, Utc::now()).unwrap_or_default().into_iter().find(understood) {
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
    kind: Kind,
    made: DateTime<Utc>,
    bytes: u64,
    whole: bool,
}

impl Copy {
    /// Whether the clock was ahead when it was made, by more than the day a new daily copy waits for.
    fn from_later(&self, now: DateTime<Utc>) -> bool {
        self.made > now + Duration::hours(DAILY_HOURS)
    }
}

/// The copies in `folder`, the newest first and the ones dated later than `now` last. Only what has the
/// name of one: any other file there is somebody else's.
fn copies(folder: &Path, now: DateTime<Utc>) -> ApiResult<Vec<Copy>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut copies = Vec::new();

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((kind, made, whole)) = name.to_str().and_then(named) else { continue };

        // One that is gone by now was removed for an upload, or has its name since this moment.
        if let Ok(metadata) = entry.metadata() {
            copies.push(Copy { path: entry.path(), kind, made, bytes: metadata.len(), whole });
        }
    }

    copies.sort_by_key(|copy| (copy.from_later(now), Reverse(copy.made)));

    Ok(copies)
}

/// What the name of a copy, or of the part of one, says: its kind, when it was made, and whether it is
/// whole. `None` for the name of another file.
fn named(name: &str) -> Option<(Kind, DateTime<Utc>, bool)> {
    let (kind, (time, rest)) = Kind::ALL.into_iter().find_map(|kind| Some((kind, name.split_once(kind.ending())?)))?;
    let made = NaiveDateTime::parse_from_str(time, TIME).ok()?.and_utc();

    // A part has its journal beside it while SQLite writes it.
    (rest.is_empty() || rest.starts_with(PART)).then_some((kind, made, rest.is_empty()))
}

fn copies_of(folder: &Path, kind: Kind, now: DateTime<Utc>) -> ApiResult<Vec<Copy>> {
    let mut copies = copies(folder, now)?;
    copies.retain(|copy| copy.kind == kind);

    Ok(copies)
}

fn remove(copy: &Copy) {
    match fs::remove_file(&copy.path) {
        Ok(()) => tracing::info!("removed a copy of the database: {}", copy.path.display()),
        // Two uploads may ask for the same room at once.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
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
    let ours = || copies_of(&folder, Kind::BeforeMigrating, now);
    ours()?.iter().filter(|copy| !copy.whole).for_each(remove);
    clean_up(config, now)?;

    let first = unfinished(&folder);

    if let Some(first) = &first {
        tracing::warn!("an earlier start did not get through its migrations; the copy of the database from before them stays: {}", first.display());

        // On both sides of now: a clock may have been set back.
        if ours()?.iter().any(|copy| (now - copy.made).abs() < Duration::hours(TRIES_HOURS)) {
            return Ok(());
        }
    }

    let size = db.read(size)?;
    // The disk kept for the database (`TEAM_HUB_DISK_RESERVE`) is there for this and counts as free. A
    // copy that left no room for the migrations would end in a full disk and a database that takes no write.
    let needed = size.saturating_mul(MIGRATION_TAKES);
    let mut spare: Vec<Copy> = ours()?.into_iter().filter(|copy| Some(&copy.path) != first.as_ref()).collect();
    // The daily ones go before these, and before the start stops: the copy it makes is newer than all of them.
    spare.extend(copies_of(&folder, Kind::Daily, now)?.into_iter().filter(|copy| copy.whole));
    make_room(config, needed, spare).map_err(|free| no_room(&folder, needed, free, "the copy and the migrations take up to"))?;

    let started = Instant::now();
    tracing::info!("copying the database before migrating it ({})", text(size));

    let name = Kind::BeforeMigrating.name(now);

    // The note first: killed before the copy has its name, the server finds a note about no copy and makes one.
    if first.is_none() {
        fs::write(folder.join(UNFINISHED), &name)?;
    }

    let path = db.read(|connection| make(connection, &folder, &name))?;
    tracing::info!("the database from before the migrations is in {} (it took {:.1} s)", path.display(), started.elapsed().as_secs_f64());
    // The new one stays whatever its time says: a clock may have been set back.
    let stay: Vec<PathBuf> = first.into_iter().chain([path]).collect();
    ours()?.iter().filter(|copy| !stay.contains(&copy.path)).skip(KEPT - stay.len()).for_each(remove);

    Ok(())
}

/// A folder only the account that makes it can enter. One that is there already keeps its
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

/// What stays free beside the daily copies of a server's database, when nothing else has taken it: the
/// disk uploads leave for the database, and what the next migration may take. The other copies are part
/// of the first, up to half of it, but never of what the second takes of it: where uploads stop, a
/// migration has its room as it would without those copies.
fn rooms(data_dir: &Path, disk_reserve: i64) -> [u64; 2] {
    let reserve = u64::try_from(disk_reserve).unwrap_or(0);
    let migration = fs::metadata(database_in(data_dir)).map_or(0, |database| database.len()).saturating_mul(MIGRATION_TAKES);
    let left = reserve - taken(data_dir, |kind| kind != Kind::Daily).min(reserve / 2);

    [left.max(migration.min(reserve)), migration]
}

/// What the copies of some kinds take of the disk the database and the files are on, with the one
/// that is being made.
fn taken(data_dir: &Path, kinds: impl Fn(Kind) -> bool) -> u64 {
    let folder = folder_in(data_dir);

    if !same_disk(data_dir, &folder) {
        return 0;
    }

    copies(&folder, Utc::now()).unwrap_or_default().iter().filter(|copy| kinds(copy.kind)).map(|copy| copy.bytes).sum()
}

/// How much a copy in `folder` that no migration waits for leaves free there: the larger of the two
/// `rooms`, and on another disk than the database's nothing.
fn room_left(data_dir: &Path, disk_reserve: i64, folder: &Path) -> u64 {
    let [reserve, migration] = rooms(data_dir, disk_reserve);

    if same_disk(data_dir, folder) { reserve.max(migration) } else { 0 }
}

#[cfg(unix)]
fn same_disk(one: &Path, other: &Path) -> bool {
    let disk = |path: &Path| fs::metadata(path).map(|metadata| std::os::unix::fs::MetadataExt::dev(&metadata));

    // Not known to be another: it counts as the same.
    !matches!((disk(one), disk(other)), (Ok(one), Ok(other)) if one != other)
}

/// Where the server cannot measure a disk (`FreeSpace`), nothing depends on it.
#[cfg(not(unix))]
fn same_disk(_one: &Path, _other: &Path) -> bool {
    true
}

/// Sees to it that `needed` bytes are free where the copies are. The copies in `spare` (the newest first)
/// go when that is enough, the oldest first; when it is not enough, they stay, and the answer is how
/// much is free. A disk the server cannot measure stops nothing.
fn make_room(config: &Config, needed: u64, mut spare: Vec<Copy>) -> Result<(), u64> {
    while let Some(free) = config.free_space.at(&folder(config)).filter(|free| *free < needed) {
        let enough = free.saturating_add(spare.iter().map(|copy| copy.bytes).sum()) >= needed;

        match spare.pop().filter(|_| enough) {
            Some(oldest) => remove(&oldest),
            None => return Err(free),
        }
    }

    Ok(())
}

fn no_room(folder: &Path, needed: u64, free: u64, what: &str) -> ApiError {
    ApiError::internal(format!(
        "{} more of free disk is needed in {} ({} are free; {what} {})",
        text(needed.saturating_sub(free)),
        folder.display(),
        text(free),
        text(needed)
    ))
}

/// Copies the database behind `connection` to `name` in `folder`, whole and checked, or not at all.
fn make(connection: &Connection, folder: &Path, name: &str) -> ApiResult<PathBuf> {
    let (path, part) = (folder.join(name), folder.join(format!("{name}{PART}")));
    let made = write(connection, &part).and_then(|()| Ok(fs::rename(&part, &path)?));

    if made.is_err() {
        let _ = fs::remove_file(&part);
    }

    made.map(|()| path)
}

/// Writes the database to the new file `part` and has SQLite check it.
fn write(connection: &Connection, part: &Path) -> ApiResult<()> {
    let target = part.to_str().ok_or_else(|| ApiError::internal(format!("{} is not a name SQLite takes", part.display())))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // `VACUUM INTO` takes a file that is empty and leaves it its mode, so nobody else ever reads the copy.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(part).map_err(|error| ApiError::internal(format!("{} cannot be written: {error}", part.display())))?;

    connection.execute("VACUUM INTO ?1", [target])?;

    let found: String = open(part)?.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;

    if found != "ok" {
        return Err(ApiError::internal(format!("SQLite found a fault in the copy, so either the database or the disk is damaged: {found}")));
    }

    file.sync_all()?;

    Ok(())
}

/// Opens the database of a server that may be running, only to read it, and leaves the files beside it
/// as they are. A server that was stopped or killed may have left writes in the write-ahead log: a
/// connection that may write would move them into the database when it closes. Where there is no
/// log, one that may not write would leave an empty one behind, and one that may takes it away again.
fn open_database(database: &Path) -> ApiResult<Connection> {
    let access = if database.with_extension("db-wal").exists() { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE };
    let connection = Connection::open_with_flags(database, access | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    connection.busy_timeout(std::time::Duration::from_secs(10))?;

    Ok(connection)
}

/// Opens a copy for reading, which leaves no other file beside it.
pub fn open(path: &Path) -> ApiResult<Connection> {
    Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?)
}
