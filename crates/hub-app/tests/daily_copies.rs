//! The daily copies of the database and the ones made by hand (TEAM-180): when they are made, which
//! stay, and that they never take disk from files, from the next migration or from each other.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use hub_app::config::FreeSpace;
use hub_app::db::standing;
use hub_app::schema::MIGRATIONS;
use hub_app::services::{backups, storage};
use hub_app::{ApiResult, App, Config, Module, ModuleMeta};
use rusqlite::{Connection, OpenFlags};

const TIME: &str = "%Y-%m-%dT%H-%M-%S%.3fZ";
const DAILY: &str = "-daily.db";
const BEFORE_MIGRATING: &str = "-before-migrating.db";
const BY_HAND: &str = "-by-hand.db";

fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-daily-copies-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// A module with these migrations: another version of the server for each list.
struct Notes(&'static [&'static str]);

const V1: &[&str] = &["CREATE TABLE note (id INTEGER PRIMARY KEY, text TEXT NOT NULL)"];
const V2: &[&str] = &[V1[0], "ALTER TABLE note ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0"];

impl Module for Notes {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "notes", name: "Notes", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    fn migrations(&self) -> &'static [&'static str] {
        self.0
    }
}

fn start(config: &Config, migrations: &'static [&'static str]) -> ApiResult<App> {
    App::new(config.clone(), vec![Arc::new(Notes(migrations))])
}

fn keeping(daily_copies: usize) -> Config {
    Config { daily_copies, ..Config::for_tests(directory()) }
}

fn write_note(app: &App, text: &str) {
    app.db.write(|tx| Ok(tx.execute("INSERT INTO note (text) VALUES (?1)", [text])?)).unwrap();
}

/// The texts of the notes in a database.
fn notes(path: &Path) -> Vec<String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection.prepare("SELECT text FROM note ORDER BY id").unwrap();

    statement.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// What is in a folder, by name; nothing when there is no folder.
fn files(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();

    names
}

/// The copies with this ending, the oldest first.
fn copies(config: &Config, ending: &str) -> Vec<String> {
    files(&backups::folder(config)).into_iter().filter(|name| name.ends_with(ending)).collect()
}

fn put(config: &Config, name: &str, bytes: usize) {
    std::fs::create_dir_all(backups::folder(config)).unwrap();
    std::fs::write(backups::folder(config).join(name), vec![0; bytes]).unwrap();
}

fn made(days_ago: i64, ending: &str) -> String {
    format!("{}{ending}", (Utc::now() - Duration::days(days_ago)).format(TIME))
}

#[test]
fn a_copy_is_made_once_a_day_and_the_newest_of_them_stay() {
    let config = keeping(3);
    let app = start(&config, V1).unwrap();
    let first = Utc::now();
    let round = |now: DateTime<Utc>| {
        backups::run_due(&config, &app.db, now).unwrap();
        copies(&config, DAILY)
    };
    write_note(&app, "day 0");

    let one = round(first);
    assert_eq!(one, [format!("{}{DAILY}", first.format(TIME))]);
    assert_eq!(notes(&backups::folder(&config).join(&one[0])), ["day 0"]);
    assert_eq!(files(&backups::folder(&config)), one, "nothing beside it");
    assert_eq!(round(first + Duration::hours(23)), one, "not a day yet");

    for day in 1..=4 {
        write_note(&app, &format!("day {day}"));
        round(first + Duration::days(day));
    }

    let left = copies(&config, DAILY);
    let days: Vec<usize> = left.iter().map(|name| notes(&backups::folder(&config).join(name)).len()).collect();
    assert_eq!(days, [3, 4, 5], "the newest three: {left:?}");

    // Set back by a week, the clock finds copies from later. How old those are nobody knows: they take the
    // place of no copy made since, and the last of them goes when there are three such.
    let mut since = Vec::new();

    for day in 0..3 {
        let now = first - Duration::days(7 - day);
        let left = round(now);
        since.push(format!("{}{DAILY}", now.format(TIME)));
        assert_eq!((left.len(), &left[..since.len()]), (3, &since[..]), "day {day}: {left:?}");
    }
}

#[test]
fn with_none_to_keep_no_copy_is_made_and_the_ones_there_go_by_their_age_alone() {
    let config = keeping(0);
    let app = start(&config, V1).unwrap();
    let now = Utc::now();

    backups::run_due(&config, &app.db, now).unwrap();
    assert!(!backups::folder(&config).exists());

    let left = made(29, DAILY);
    put(&config, &left, 10);
    put(&config, &made(31, DAILY), 10);
    backups::clean_up(&config, now).unwrap();
    backups::run_due(&config, &app.db, now).unwrap();
    assert_eq!(files(&backups::folder(&config)), [left]);
}

#[test]
fn copies_of_one_kind_never_remove_those_of_another_and_one_made_by_hand_stays() {
    let config = keeping(1);
    let app = start(&config, V1).unwrap();
    let before: Vec<String> = [3, 2, 1].map(|days| made(days, BEFORE_MIGRATING)).to_vec();
    let by_hand: Vec<String> = [400, 40, 4].map(|days| made(days, BY_HAND)).to_vec();
    before.iter().chain(&by_hand).for_each(|name| put(&config, name, 10));
    // `team-hub backup` may be writing one at this moment, in a process of its own.
    put(&config, &format!("{}.part", made(0, BY_HAND)), 10);
    put(&config, &format!("{}.part", made(1, DAILY)), 10);

    for day in 0..3 {
        backups::run_due(&config, &app.db, Utc::now() + Duration::days(day)).unwrap();
    }

    assert_eq!((copies(&config, DAILY).len(), copies(&config, BEFORE_MIGRATING), copies(&config, BY_HAND)), (1, before.clone(), by_hand.clone()));
    assert_eq!(copies(&config, ".part").len(), 1, "only the part of a daily one goes");

    // A start that migrates keeps three of its own, and an old copy goes unless it was made by hand.
    drop(app);
    let daily = copies(&config, DAILY);
    start(&config, V2).unwrap();
    assert_eq!((copies(&config, DAILY), copies(&config, BY_HAND)), (daily, by_hand.clone()));
    assert_eq!(copies(&config, BEFORE_MIGRATING)[..2], before[1..]);

    backups::clean_up(&config, Utc::now() + Duration::days(60)).unwrap();
    assert_eq!(files(&backups::folder(&config)), by_hand);
}

/// A disk of `size` bytes for the database, its copies and the files people upload.
struct Disk {
    config: Config,
    app: App,
    /// What the database takes, moved out of its log.
    database: u64,
    uploaded: Arc<AtomicU64>,
}

impl Disk {
    /// A disk `size` times as large as the database, `reserve` times of which uploads leave free.
    fn new(size: f64, reserve: f64) -> Self {
        let config = keeping(7);
        drop(start(&config, V1).unwrap());
        let connection = Connection::open(config.database_path()).unwrap();
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        drop(connection);

        let database = std::fs::metadata(config.database_path()).unwrap().len();
        let uploaded = Arc::new(AtomicU64::new(0));
        let (files, size) = (uploaded.clone(), (size * database as f64) as u64);
        let free_space = FreeSpace::new(move |folder| {
            // The folder of the copies and the data directory are on this one disk.
            let copies = if folder.ends_with("backups") { folder.to_path_buf() } else { folder.join("backups") };
            let copies: u64 = std::fs::read_dir(copies).map_or(0, |entries| entries.map(|entry| entry.unwrap().metadata().unwrap().len()).sum());

            Some(size.saturating_sub(database + copies + files.load(Ordering::SeqCst)))
        });
        let config = Config { free_space, disk_reserve_bytes: (reserve * database as f64) as i64, ..config };
        let app = start(&config, V1).unwrap();

        Self { config, app, database, uploaded }
    }

    /// Uploads a tenth of the database at a time while that is taken, `files` tenths at most.
    fn upload(&self, files: u64) -> u64 {
        let file = self.database / 10;
        let mut taken = 0;

        while taken < files && storage::check_disk(&self.config, file).is_ok() {
            backups::give_way(&self.config, file);
            assert!(self.config.free_space.at(&self.config.data_dir) >= Some(file), "the disk is never full");
            self.uploaded.fetch_add(file, Ordering::SeqCst);
            taken += 1;
        }

        taken
    }

    /// One round of the cleanup on each of `days` days, beginning with day `from`; how many copies there are.
    fn days(&self, from: i64, days: i64) -> usize {
        for day in from..from + days {
            let _ = backups::run_due(&self.config, &self.app.db, Utc::now() + Duration::days(day));
        }

        copies(&self.config, DAILY).len()
    }
}

/// A volume of 5 GB that keeps 2 GB free, with a database of 120 MB.
#[test]
fn on_a_small_volume_copies_give_way_to_uploads_and_never_have_one_refused() {
    let volume = || Disk::new(5120.0 / 120.0, 2048.0 / 120.0);
    let without = volume();
    let takes = without.upload(u64::MAX);
    assert_eq!(takes, 246, "tenths of 120 MB, in the 2.9 GB beside the database and the disk kept for it");

    let disk = volume();
    assert_eq!(disk.days(0, 10), 7);
    assert_eq!(disk.upload(170), 170);
    assert_eq!(disk.days(10, 1), 7, "beside 2 GB of files a week of copies still fits");
    assert_eq!(disk.upload(u64::MAX), takes - 170, "the files take as much as if there were no copies");
    assert_eq!(copies(&disk.config, DAILY).len(), 0);

    // There is no room for one now: that is an error for the log, and uploads are as they were.
    let error = backups::run_due(&disk.config, &disk.app.db, Utc::now()).expect_err("no room").message;
    assert!(error.contains("more of free disk is needed"), "{error}");
    assert!(files(&backups::folder(&disk.config)).is_empty());
}

/// The copies that stay are part of the disk kept for the database, up to half of it.
#[test]
fn copies_from_before_an_update_and_by_hand_have_no_upload_refused_until_they_take_half_of_what_is_kept() {
    let volume = || Disk::new(5120.0 / 120.0, 2048.0 / 120.0);
    let takes = volume().upload(u64::MAX);
    let put_all = |disk: &Disk, count: i64| {
        (0..count).for_each(|day| put(&disk.config, &made(day, if day < 3 { BEFORE_MIGRATING } else { BY_HAND }), disk.database as usize));
    };

    let disk = volume();
    put_all(&disk, 8);
    assert_eq!(disk.days(0, 10), 7);
    assert_eq!(disk.upload(u64::MAX), takes, "three from before updates and five by hand are less than half of it");
    assert_eq!(files(&backups::folder(&disk.config)).len(), 8, "and none of them goes");

    // Half of it is as much as eight and a half databases: what the copies take beyond that counts.
    let disk = volume();
    put_all(&disk, 10);
    assert_eq!(disk.upload(u64::MAX), takes - 15);
}

/// A check takes nothing: only a file that was accepted has the daily copies go.
#[test]
fn a_file_that_is_only_checked_removes_no_copy() {
    let disk = Disk::new(30.0, 5.0);
    assert_eq!(disk.days(0, 7), 7);

    assert!(storage::check_disk(&disk.config, disk.database * 25).is_err(), "too large for the disk without the copies too");
    assert!(storage::check_disk(&disk.config, disk.database * 20).is_ok(), "the copies are no reason to refuse it");
    assert_eq!(copies(&disk.config, DAILY).len(), 7);

    backups::give_way(&disk.config, disk.database * 20);
    assert_eq!(copies(&disk.config, DAILY).len(), 4);
}

/// A database that is large for its disk: each has as many copies as leave a migration its room.
#[test]
fn a_migration_always_finds_the_room_it_takes_beside_the_daily_copies() {
    // 1 GB, 1.3 GB and 600 MB on the volume of 5 GB that keeps 2 GB free.
    for (database, fit) in [(1.0, 1), (1.3, 0), (0.6, 4)] {
        let disk = Disk::new(5.0 / database + 0.05, 2.0 / database);
        assert_eq!(disk.days(0, 10), fit, "{database} GB");
    }

    // Uploads take the room of the migration only once no copy is left that does.
    let disk = Disk::new(8.05, 1.0);
    assert_eq!(disk.days(0, 10), 4);
    assert_eq!(disk.upload(15), 15);
    assert_eq!(copies(&disk.config, DAILY).len(), 2);
    drop(disk.app);
    start(&disk.config, V2).expect("three times the database is free");
    assert_eq!(copies(&disk.config, DAILY).len(), 2, "and the start removes no daily copy");
}

/// Where uploads stop, an update still has what it takes, also beside copies that no start removes.
#[test]
fn uploads_beside_the_copies_that_stay_leave_a_migration_its_room() {
    // Of a volume of 5 GB: the database, what is kept free (both in MB), the copies by hand and from before
    // updates, and how many tenths of the database the files take.
    for (database, kept, by_hand, before, takes) in
        [(500.0, 2048.0, 2, 0, 42), (400.0, 2048.0, 3, 0, 58), (120.0, 500.0, 3, 0, 357), (600.0, 2048.0, 2, 1, 15), (400.0, 2048.0, 0, 3, 58)]
    {
        let disk = Disk::new(5120.0 / database + 0.05, kept / database);
        (1..=by_hand).for_each(|day| put(&disk.config, &made(day, BY_HAND), disk.database as usize));
        (1..=before).for_each(|day| put(&disk.config, &made(day, BEFORE_MIGRATING), disk.database as usize));
        disk.days(0, 7);

        assert_eq!(disk.upload(u64::MAX), takes, "a database of {database} MB");
        drop(disk.app);
        start(&disk.config, V2).unwrap_or_else(|error| panic!("a database of {database} MB: {}", error.message));
        assert_eq!(copies(&disk.config, BY_HAND).len() as i64, by_hand);
    }
}

/// The database grew since the last round, or something else took the disk, and an update comes: the
/// start does not stop for want of disk while there are daily copies, all older than the one it makes.
#[test]
fn a_start_that_migrates_takes_the_room_of_daily_copies_rather_than_stop() {
    let disk = Disk::new(8.05, 1.0);
    assert_eq!(disk.days(-5, 5), 4);
    put(&disk.config, &made(9, BEFORE_MIGRATING), disk.database as usize / 2);
    disk.uploaded.fetch_add(disk.database / 2, Ordering::SeqCst);
    let daily = copies(&disk.config, DAILY);
    drop(disk.app);

    start(&disk.config, V2).expect("there is room without some of the daily copies");
    assert_eq!(copies(&disk.config, DAILY), daily[1..], "the oldest went");
    assert_eq!(copies(&disk.config, BEFORE_MIGRATING).len(), 2, "and none from before an update");
}

/// What else fills the disk, and a database that grows, ask nobody: the hourly round makes up for them.
#[test]
fn the_hourly_round_gives_room_back_and_never_trades_the_newest_copy_for_one_that_may_fail() {
    let disk = Disk::new(10.05, 3.0);
    assert_eq!(disk.days(0, 10), 6);
    disk.uploaded.fetch_add(disk.database * 5, Ordering::SeqCst);
    backups::run_due(&disk.config, &disk.app.db, Utc::now() + Duration::days(9)).unwrap();
    assert_eq!(copies(&disk.config, DAILY).len(), 1);

    // Without the last one there would be room for the next: it stays until it is thirty days old.
    let last = copies(&disk.config, DAILY);
    backups::run_due(&disk.config, &disk.app.db, Utc::now() + Duration::days(12)).expect_err("there is no room for a second");
    assert_eq!(copies(&disk.config, DAILY), last);
}

#[test]
fn a_copy_that_is_not_whole_takes_the_place_of_none() {
    let config = keeping(1);
    let app = start(&config, V1).unwrap();
    backups::run_due(&config, &app.db, Utc::now()).unwrap();
    let good = copies(&config, DAILY);
    // The database breaks: a page of it is written over.
    app.db.write(|tx| Ok(tx.execute_batch("WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) INSERT INTO note (text) SELECT hex(randomblob(50)) FROM n")?)).unwrap();
    drop(app);
    let connection = Connection::open(config.database_path()).unwrap();
    let page: i64 = connection.query_row("SELECT rootpage FROM sqlite_master WHERE name = 'note'", [], |row| row.get(0)).unwrap();
    connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    drop(connection);
    let mut bytes = std::fs::read(config.database_path()).unwrap();
    let start_of_page = (page as usize - 1) * 4096;
    bytes[start_of_page..start_of_page + 4096].fill(0xFF);
    std::fs::write(config.database_path(), bytes).unwrap();

    let app = start(&config, V1).unwrap();
    backups::run_due(&config, &app.db, Utc::now() + Duration::days(2)).expect_err("the database cannot be copied");
    assert_eq!(files(&backups::folder(&config)), good);
}

#[test]
fn writes_go_on_while_a_copy_is_made_and_are_not_in_it() {
    let config = keeping(1);
    let app = start(&config, V1).unwrap();
    app.db
        .write(|tx| Ok(tx.execute_batch("WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40000) INSERT INTO note (text) SELECT hex(randomblob(200)) FROM n")?))
        .unwrap();
    let done = AtomicBool::new(false);

    let written = std::thread::scope(|scope| {
        let copying = scope.spawn(|| {
            let result = backups::run_due(&config, &app.db, Utc::now());
            done.store(true, Ordering::SeqCst);
            result
        });
        let mut written = 0;

        // The copy is on its way once its part is there.
        while !done.load(Ordering::SeqCst) {
            if copies(&config, ".part").is_empty() {
                std::thread::yield_now();
                continue;
            }

            write_note(&app, "written meanwhile");
            written += usize::from(!done.load(Ordering::SeqCst));
        }

        copying.join().unwrap().unwrap();
        written
    });

    assert!(written > 0, "a write waited for the copy");
    let copy = backups::folder(&config).join(&copies(&config, DAILY)[0]);
    assert!(notes(&copy).len() < notes(&config.database_path()).len(), "the copy is of one moment");
}

/// Where the copy from before the update is gone, or was never made, the log of the older version
/// names the newest of another kind that it understands.
#[test]
fn a_version_older_than_its_database_goes_back_to_a_copy_of_any_kind_it_understands() {
    let config = Config { migration_copy: false, ..keeping(7) };
    let app = start(&config, V1).unwrap();
    backups::run_due(&config, &app.db, Utc::now() - Duration::days(2)).unwrap();
    let app = start(&config, V2).unwrap();
    backups::run_due(&config, &app.db, Utc::now()).unwrap();
    let [understood, newer] = &copies(&config, DAILY)[..] else { panic!("two copies") };

    let known = [("core", MIGRATIONS.len()), ("notes", 1)];
    let ahead = app.db.read(|connection| standing(connection, &known)).unwrap().ahead;
    let warning = backups::older_than_database(&config, &known, &ahead);
    assert!(warning.contains(understood) && !warning.contains(newer), "{warning}");
}

fn by_hand(config: &Config, folder: Option<&Path>) -> ApiResult<PathBuf> {
    backups::by_hand(&config.data_dir, folder, config.disk_reserve_bytes, &config.free_space, Utc::now())
}

/// Everything in the data directory but for the copies, with its bytes. The index of the log changes
/// with whoever reads.
fn state(config: &Config) -> Vec<(String, Vec<u8>)> {
    let names = files(&config.data_dir).into_iter().filter(|name| name != "backups");

    names.map(|name| (name.clone(), if name.ends_with("-shm") { Vec::new() } else { std::fs::read(config.data_dir.join(&name)).unwrap() })).collect()
}

#[test]
fn a_copy_by_hand_changes_nothing_whether_the_server_runs_was_stopped_or_was_killed() {
    let config = Config::for_tests(directory());
    let app = start(&config, V1).unwrap();
    write_note(&app, "kept");

    // It runs, and the note is only in its log.
    let running = state(&config);
    assert!(running.iter().any(|(name, log)| name == "team-hub.db-wal" && !log.is_empty()));
    let copy = by_hand(&config, None).unwrap();
    assert_eq!((notes(&copy), copy.parent().unwrap()), (vec!["kept".to_string()], backups::folder(&config).as_path()));
    assert_eq!(state(&config), running);

    // Killed: its files as they were at that moment.
    let killed = Config::for_tests(directory());

    for name in ["team-hub.db", "team-hub.db-wal"] {
        std::fs::copy(config.data_dir.join(name), killed.data_dir.join(name)).unwrap();
    }

    let elsewhere = directory().join("not/there/yet");
    let before = state(&killed);
    let copy = by_hand(&killed, Some(&elsewhere)).unwrap();
    assert_eq!((notes(&copy), copy.parent().unwrap()), (vec!["kept".to_string()], elsewhere.as_path()));
    assert_eq!(state(&killed).into_iter().filter(|(name, _)| !name.ends_with("-shm")).collect::<Vec<_>>(), before, "the log is not moved into the database");
    assert!(!backups::folder(&killed).exists());

    // Stopped, with nothing left beside the database.
    let stopped = Config::for_tests(directory());
    let connection = Connection::open(stopped.database_path()).unwrap();
    connection.execute_batch(&format!("PRAGMA journal_mode = WAL; {}; INSERT INTO note (text) VALUES ('kept')", V1[0])).unwrap();
    drop(connection);
    let before = state(&stopped);
    assert_eq!(before.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["team-hub.db"]);
    assert_eq!(notes(&by_hand(&stopped, None).unwrap()), ["kept"]);
    assert_eq!(state(&stopped), before);
}

#[test]
fn a_copy_by_hand_needs_a_database_and_leaves_uploads_and_a_migration_their_room() {
    let empty = Config::for_tests(directory());
    let error = by_hand(&empty, None).expect_err("no database").message;
    assert!(error.contains("there is no database at") && error.contains("TEAM_HUB_DATA_DIR"), "{error}");
    assert!(files(&empty.data_dir).is_empty(), "it makes none");

    let disk = Disk::new(5.05, 3.0);
    by_hand(&disk.config, None).unwrap();
    let error = by_hand(&disk.config, None).expect_err("a second would leave less than uploads and a migration need").message;
    assert!(error.contains("more of free disk is needed") && error.contains("team-hub backup <folder>"), "{error}");
    assert_eq!(files(&backups::folder(&disk.config)).len(), 1);

    // Refused, it leaves no folder either: the server would find one it did not make.
    let full = Disk::new(4.05, 3.0);
    let elsewhere = directory();
    by_hand(&full.config, None).expect_err("no room for the first");
    by_hand(&full.config, Some(&elsewhere.join("not/there"))).expect_err("nor in another folder of that disk");
    assert!(!backups::folder(&full.config).exists() && files(&elsewhere).is_empty());

    // Another disk only has to hold the copy.
    #[cfg(target_os = "linux")]
    {
        let other = Path::new("/dev/shm").join(format!("team-hub-{}", std::process::id()));
        let holds = |bytes: u64| backups::by_hand(&disk.config.data_dir, Some(&other), disk.config.disk_reserve_bytes, &FreeSpace::new(move |_| Some(bytes)), Utc::now());
        let copied = [holds(disk.database / 2).is_ok(), other.exists(), holds(disk.database + disk.database / 2).is_ok()];
        let _ = std::fs::remove_dir_all(&other);
        assert_eq!(copied, [false, false, true]);
    }
}

/// Run with sudo where the server has an account of its own, the command leaves it nothing in the data
/// directory that it cannot use. Only root gives files away, so run by another account this sees nothing.
#[cfg(unix)]
#[test]
fn what_a_copy_by_hand_makes_in_the_data_directory_belongs_to_the_servers_account() {
    use std::os::unix::fs::{chown, MetadataExt};

    const SERVER: u32 = 12345;
    let config = Config::for_tests(directory());
    drop(start(&config, V1).unwrap());

    if chown(config.database_path(), Some(SERVER), Some(SERVER)).is_err() {
        return;
    }

    let owner = |path: &Path| std::fs::metadata(path).map(|metadata| (metadata.uid(), metadata.gid())).unwrap();
    let copy = by_hand(&config, None).unwrap();
    assert_eq!([owner(&backups::folder(&config)), owner(&copy)], [(SERVER, SERVER); 2]);

    // A folder that is there keeps its account, and one with a name of its own is not the server's.
    chown(backups::folder(&config), Some(0), Some(0)).unwrap();
    let copy = by_hand(&config, None).unwrap();
    assert_eq!([owner(&backups::folder(&config)), owner(&copy)], [(0, 0), (SERVER, SERVER)]);
    let copy = by_hand(&config, Some(&directory())).unwrap();
    assert_eq!(owner(&copy), (0, 0));
}
