//! A start that migrates the database copies it first (TEAM-175), and one that is older than the
//! database starts and says so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use hub_app::config::FreeSpace;
use hub_app::db::{standing, Ahead, Db};
use hub_app::schema::MIGRATIONS;
use hub_app::services::{backups, retention};
use hub_app::{ApiResult, App, Config, Module, ModuleMeta};
use rusqlite::{Connection, OpenFlags};

fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-backups-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// A module with these migrations: another version of the server for each list.
struct Notes(&'static [&'static str]);

const V1: &[&str] = &["CREATE TABLE note (id INTEGER PRIMARY KEY, text TEXT NOT NULL)"];
const V2: &[&str] = &[V1[0], "ALTER TABLE note ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0"];
const V3: &[&str] = &[V1[0], V2[1], "ALTER TABLE note ADD COLUMN color TEXT"];
const V4: &[&str] = &[V1[0], V2[1], V3[2], "ALTER TABLE note ADD COLUMN place INTEGER"];
const V5: &[&str] = &[V1[0], V2[1], V3[2], V4[3], "ALTER TABLE note ADD COLUMN due TEXT"];
/// Its second migration works and its third does not.
const BROKEN: &[&str] = &[V1[0], V2[1], "INSERT INTO nowhere VALUES (1)"];
/// Writes its table again.
const REBUILT: &[&str] = &[
    V1[0],
    "CREATE TABLE note_next (id INTEGER PRIMARY KEY, text TEXT NOT NULL);
     INSERT INTO note_next SELECT * FROM note;
     DROP TABLE note;
     ALTER TABLE note_next RENAME TO note",
];

impl Module for Notes {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "notes", name: "Notes", description: "", version: "0.1.0", depends_on: &[], default_enabled: true }
    }

    fn migrations(&self) -> &'static [&'static str] {
        self.0
    }
}

fn start(config: &Config, migrations: &'static [&'static str]) -> ApiResult<App> {
    App::new(config.clone(), vec![Arc::new(Notes(migrations))])
}

fn write_note(config: &Config, text: &str) {
    Connection::open(config.database_path()).unwrap().execute("INSERT INTO note (text) VALUES (?1)", [text]).unwrap();
}

/// The texts of the notes in a database, and how many migrations the module has had there.
fn notes(path: &Path) -> (Vec<String>, i64) {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection.prepare("SELECT text FROM note ORDER BY id").unwrap();
    let texts = statement.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();

    (texts, connection.query_row("SELECT max(version) FROM migration WHERE namespace = 'notes'", [], |row| row.get(0)).unwrap())
}

/// What is in the folder of the copies, by name; nothing when there is no folder.
fn files(config: &Config) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(backups::folder(config)) else { return Vec::new() };
    let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();

    names
}

/// The one copy there is.
fn only_copy(config: &Config) -> PathBuf {
    let files = files(config);
    assert_eq!(files.len(), 1, "one copy and nothing beside it: {files:?}");
    assert!(files[0].ends_with(NAME), "{files:?}");

    backups::folder(config).join(&files[0])
}

const TIME: &str = "%Y-%m-%dT%H-%M-%S%.3fZ";
const NAME: &str = "-before-migrating.db";
/// The note of which copy is from before migrations no start has got through.
const NOTE: &str = "unfinished-migration";

/// The name of a copy made `days` ago.
fn made(days: i64) -> String {
    format!("{}{NAME}", (Utc::now() - Duration::days(days)).format(TIME))
}

/// Makes every copy `hours` older, as if that long had passed.
fn pass(config: &Config, hours: i64) {
    let folder = backups::folder(config);

    for name in files(config) {
        let Some(time) = name.strip_suffix(NAME) else { continue };
        let earlier = format!("{}{NAME}", (NaiveDateTime::parse_from_str(time, TIME).unwrap() - Duration::hours(hours)).format(TIME));
        std::fs::rename(folder.join(&name), folder.join(&earlier)).unwrap();

        if std::fs::read_to_string(folder.join(NOTE)).is_ok_and(|noted| noted == name) {
            std::fs::write(folder.join(NOTE), &earlier).unwrap();
        }
    }
}

/// What the pages of the database take, without the free ones.
fn size(config: &Config) -> u64 {
    let bytes: i64 = Connection::open(config.database_path())
        .unwrap()
        .query_row("SELECT (page_count - freelist_count) * page_size FROM pragma_page_count, pragma_freelist_count, pragma_page_size", [], |row| row.get(0))
        .unwrap();

    bytes as u64
}

fn put(config: &Config, name: &str, bytes: usize) {
    std::fs::create_dir_all(backups::folder(config)).unwrap();
    std::fs::write(backups::folder(config).join(name), vec![0; bytes]).unwrap();
}

/// The real migrations, from the version before the one that rebuilds `project` and `issue` with
/// foreign keys off to the last: the copy holds the old database, and put back, it is one that
/// this version migrates again.
#[test]
fn a_database_of_an_older_version_is_copied_before_the_first_migration() {
    let before = MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE project_next")).expect("the rebuild");
    let config = Config::for_tests(directory());
    let old = Db::open(&config.database_path()).unwrap();
    old.migrate("core", &MIGRATIONS[..before]).unwrap();
    old.write(|tx| Ok(tx.execute("INSERT INTO project (id, key, name, created_at, org_id) VALUES (7, 'WEB', 'Web', '2026-01-01', 1)", [])?)).unwrap();
    drop(old);

    App::new(config.clone(), Vec::new()).expect("today's version starts");

    let state = |path: &Path| -> (String, i64) {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        connection.query_row("SELECT name, (SELECT max(version) FROM migration WHERE namespace = 'core') FROM project WHERE id = 7", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
    };
    let copy = only_copy(&config);
    assert_eq!(state(&copy), ("Web".to_string(), before as i64), "the copy is the database from before");
    assert_eq!(state(&config.database_path()), ("Web".to_string(), MIGRATIONS.len() as i64));
    assert_eq!(files(&config).len(), 1, "reading the copy leaves nothing beside it");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&backups::folder(&config)), mode(&copy)), (0o700, 0o600), "nobody else on the machine reads it");
    }

    let restored = Config::for_tests(directory());
    std::fs::copy(&copy, restored.database_path()).unwrap();
    App::new(restored.clone(), Vec::new()).expect("the copy put back starts");
    assert_eq!(state(&restored.database_path()), ("Web".to_string(), MIGRATIONS.len() as i64));
}

#[test]
fn a_new_database_and_a_start_with_nothing_to_migrate_are_not_copied() {
    let config = Config::for_tests(directory());

    start(&config, V1).unwrap();
    start(&config, V1).unwrap();

    assert!(!backups::folder(&config).exists(), "{:?}", files(&config));
}

#[test]
fn a_module_the_database_has_never_seen_is_something_to_migrate() {
    let config = Config::for_tests(directory());

    App::new(config.clone(), Vec::new()).unwrap();
    start(&config, V1).unwrap();

    let copy = Connection::open(only_copy(&config)).unwrap();
    assert!(copy.prepare("SELECT 1 FROM note").is_err(), "the copy is from before the module");
}

#[test]
fn starts_that_fail_keep_the_copy_from_before_the_first_of_them() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    write_note(&config, "before");
    put(&config, &made(2), 10);
    put(&config, &made(1), 10);

    let mut left = Vec::new();

    for _ in 0..4 {
        let error = start(&config, BROKEN).err().expect("the third migration fails");
        assert!(error.message.contains("migration notes/3"), "{}", error.message);
        left.push(files(&config));
    }

    assert!(left.iter().all(|files| *files == left[0]), "the starts after the first change nothing: {left:?}");
    assert_eq!(left[0].len(), 4, "the two older copies, the new one, and the note of which it is: {left:?}");
    assert_eq!(notes(&config.database_path()), (vec!["before".to_string()], 2), "the database is part of the way through");
    let copy = backups::folder(&config).join(&left[0][2]);
    assert_eq!(notes(&copy), (vec!["before".to_string()], 1), "the copy is from before all of it");

    // People go back to the version before and work on; the upgrade is tried again later.
    start(&config, V1).unwrap();
    write_note(&config, "meanwhile");
    start(&config, V3).unwrap();

    let after = files(&config);
    assert_eq!(after.len(), 3, "{after:?}");
    assert_eq!(notes(&backups::folder(&config).join(&after[1])), (vec!["before".to_string()], 1), "the first copy is still there");
    assert_eq!(
        notes(&backups::folder(&config).join(&after[2])),
        (vec!["before".to_string(), "meanwhile".to_string()], 2),
        "and the new one has what was written meanwhile"
    );
}

/// People go back to a version that has no copies, or a server that was never stopped goes on: neither
/// says that the upgrade is over, so the next try still finds the note of the first.
#[test]
fn a_try_long_after_the_first_gets_a_copy_with_what_was_written_meanwhile() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    write_note(&config, "before");
    start(&config, BROKEN).err().expect("the third migration fails");

    write_note(&config, "meanwhile");
    pass(&config, 72);
    start(&config, V3).unwrap();

    let after = files(&config);
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(notes(&backups::folder(&config).join(&after[0])), (vec!["before".to_string()], 1), "the first copy is still there");
    assert_eq!(notes(&backups::folder(&config).join(&after[1])), (vec!["before".to_string(), "meanwhile".to_string()], 2));
}

#[test]
fn starts_that_fail_for_hours_copy_once_an_hour_and_never_lose_the_first_copy() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    write_note(&config, "0");
    put(&config, &made(2), 10);
    let fail = || {
        start(&config, BROKEN).err().expect("the third migration fails");
        files(&config)
    };
    let copy = |name: &String| notes(&backups::folder(&config).join(name)).0;
    assert_eq!(fail().len(), 3, "the older copy, the first of this upgrade and the note of which it is");

    for hour in 1..=4 {
        write_note(&config, &hour.to_string());
        pass(&config, 1);

        let left = fail();
        assert_eq!(left.len(), 4, "three copies and the note: {left:?}");
        let first = std::fs::read_to_string(backups::folder(&config).join(NOTE)).unwrap();
        assert_eq!(copy(&first), ["0"], "the note still names the copy from before the first of them");
        assert_eq!(copy(&left[2]).last(), Some(&hour.to_string()), "the newest has what was written in the last hour");
        assert_eq!(fail(), left, "and the starts right after it change nothing");
    }

    // It is a copy like the others in one thing: it goes after thirty days, and the next takes its place.
    pass(&config, 31 * 24);
    let left = fail();
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(std::fs::read_to_string(backups::folder(&config).join(NOTE)).unwrap(), left[0]);
}

#[test]
fn three_copies_stay_and_none_for_longer_than_thirty_days() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    put(&config, "nightly.db", 10);

    for version in [V2, V3, V4, V5] {
        start(&config, version).unwrap();
    }

    let copies = files(&config);
    assert_eq!(copies.len(), 4, "three copies and a file that is not ours: {copies:?}");
    let versions: Vec<i64> = copies[..3].iter().map(|name| notes(&backups::folder(&config).join(name)).1).collect();
    assert_eq!(versions, [2, 3, 4], "the newest three stay");

    // What a server killed half way left, on a server that never migrates again.
    put(&config, &format!("{}.part", made(29)), 10);
    put(&config, &format!("{}.part", made(31)), 10);
    let app = start(&config, V5).unwrap();
    let clean = |now: DateTime<Utc>| {
        retention::clean(&app, now).unwrap();
        files(&config).len()
    };
    assert_eq!(clean(Utc::now()), 5, "only the part from 31 days ago goes");
    assert_eq!(clean(Utc::now() + Duration::days(29)), 4, "then the other one");
    assert_eq!(clean(Utc::now() + Duration::days(31)), 1);
    assert_eq!(files(&config), ["nightly.db"], "a file with another name is never touched");
}

#[test]
fn a_copy_older_than_thirty_days_goes_when_the_next_one_is_made() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    put(&config, &made(31), 10);

    start(&config, V2).unwrap();

    assert_eq!(notes(&only_copy(&config)).1, 1);
}

#[test]
fn a_server_killed_while_it_copies_starts_again_from_nothing() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    // Killed while SQLite wrote the copy, or between the note about it and its name.
    put(&config, &format!("{}.part", made(0)), 4096);
    put(&config, &format!("{}.part-journal", made(0)), 512);
    std::fs::write(backups::folder(&config).join(NOTE), made(0)).unwrap();

    start(&config, V2).unwrap();

    assert_eq!(notes(&only_copy(&config)).1, 1, "a whole copy, and nothing of the other one");
}

/// The files of a server killed in the middle of a write: the last committed rows are only in the
/// write-ahead log, and after them, there too, a transaction nobody committed.
#[test]
fn a_copy_has_what_was_committed_and_nothing_of_a_write_that_was_not_finished() {
    let running = Config::for_tests(directory());
    drop(start(&running, V1).unwrap());
    let server = Connection::open(running.database_path()).unwrap();
    server.execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA cache_size = 10; INSERT INTO note (text) VALUES ('committed')").unwrap();
    let log = running.data_dir.join("team-hub.db-wal");
    let committed = std::fs::metadata(&log).unwrap().len();
    server
        .execute_batch(
            "BEGIN;
             WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) INSERT INTO note (text) SELECT hex(randomblob(200)) FROM n;",
        )
        .unwrap();
    assert!(std::fs::metadata(&log).unwrap().len() > committed + 100_000, "the unfinished write has reached the log");

    let killed = Config::for_tests(directory());
    std::fs::copy(running.database_path(), killed.database_path()).unwrap();
    std::fs::copy(&log, killed.data_dir.join("team-hub.db-wal")).unwrap();
    start(&killed, V2).unwrap();

    assert_eq!(notes(&only_copy(&killed)), (vec!["committed".to_string()], 1));
    assert_eq!(notes(&killed.database_path()), (vec!["committed".to_string()], 2));
}

/// A disk with `room` bytes for the copies and whatever else comes.
fn disk(room: u64) -> FreeSpace {
    FreeSpace::new(move |folder| {
        let taken: u64 = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().metadata().unwrap().len()).sum();
        Some(room.saturating_sub(taken))
    })
}

#[test]
fn a_full_disk_gives_up_older_copies_first_and_then_stops_the_start_before_anything_changes() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    write_note(&config, "kept");
    let size = size(&config);
    let (oldest, older) = (made(2), made(1));
    put(&config, &oldest, size as usize / 2);
    put(&config, &older, size as usize / 2);

    // A quarter of the database is free: with both of them gone there would still be less than the
    // copy and the migrations may take, three times the database.
    let full = Config { free_space: disk(size + size / 4), ..config.clone() };
    let error = start(&full, V2).err().expect("there is no room").message;
    let missing = hub_app::services::storage::size_text((3 * size - size / 4) as i64);
    assert!(error.contains(&format!("{missing} more of free disk is needed")), "{error}");
    assert!(error.contains("TEAM_HUB_MIGRATION_COPY=off"), "{error}");
    assert_eq!(notes(&config.database_path()), (vec!["kept".to_string()], 1), "nothing was migrated");
    assert_eq!(files(&config), [oldest, older.clone()], "copies that would not have been enough stay");

    // One of them is enough. The room kept for the database (2 GB) does not count against the copy.
    let tight = Config { free_space: disk(size * 7 / 2), ..config.clone() };
    start(&tight, V2).unwrap();
    let left = files(&config);
    assert_eq!((left.len(), &left[0]), (2, &older), "{left:?}");
    assert_eq!(notes(&backups::folder(&config).join(&left[1])), (vec!["kept".to_string()], 1));

    // Whoever copies the database by other means migrates it on the fullest disk.
    let off = Config { migration_copy: false, ..full };
    start(&off, V3).unwrap();
    assert_eq!(files(&config), left);
    assert_eq!(notes(&config.database_path()).1, 3);
}

#[test]
fn a_full_disk_does_not_take_the_copy_from_before_migrations_that_failed() {
    let config = Config::for_tests(directory());
    start(&config, V1).unwrap();
    start(&config, BROKEN).err().expect("the third migration fails");
    pass(&config, 2);
    put(&config, &made(1), 10);
    let left = files(&config);

    // Without the first copy there would be room for the next one.
    let tight = Config { free_space: disk(size(&config) * 7 / 2), ..config.clone() };
    let error = start(&tight, V3).err().expect("there is no room").message;

    assert!(error.contains("more of free disk is needed"), "{error}");
    assert_eq!(files(&config), left);
}

/// The room a start asks for is what it takes when a migration writes every table again: the copy,
/// the write-ahead log and the grown database. On a disk with less it stops before it begins, and
/// does not fill the disk on the way.
#[test]
fn a_start_asks_for_the_room_that_a_migration_of_every_table_takes() {
    let written = Config::for_tests(directory());
    start(&written, V1).unwrap();
    let connection = Connection::open(written.database_path()).unwrap();
    connection
        .execute_batch(
            "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) INSERT INTO note (text) SELECT hex(randomblob(200)) FROM n;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
    let size = size(&written);
    let [measured, refused] = [(), ()].map(|()| {
        let config = Config::for_tests(directory());
        std::fs::copy(written.database_path(), config.database_path()).unwrap();
        config
    });
    let bytes = |path: PathBuf| std::fs::metadata(path).unwrap().len();
    let before = bytes(measured.database_path());

    let app = start(&measured, REBUILT).unwrap();
    let taken = bytes(only_copy(&measured)) + bytes(measured.data_dir.join("team-hub.db-wal")) + bytes(measured.database_path()) - before;
    drop(app);
    assert!(taken > size * 5 / 2, "{taken} bytes for a database of {size}: the table is there twice more");

    let error = start(&Config { free_space: FreeSpace::new(move |_| Some(taken - 1)), ..refused.clone() }, REBUILT).err().expect("there is no room").message;
    assert!(error.contains("more of free disk is needed"), "{error}");
    assert_eq!(notes(&refused.database_path()).1, 1, "nothing was migrated");
}

#[test]
fn a_version_older_than_its_database_starts_and_names_the_copy_to_go_back_to() {
    let config = Config::for_tests(directory());

    for version in [V1, V2, V3, V4] {
        start(&config, version).unwrap();
    }

    // The copies are of versions 1, 2 and 3. Going back to version 2 takes the second.
    let copies = files(&config);
    let known = [("core", MIGRATIONS.len()), ("notes", 2)];
    let connection = Connection::open(config.database_path()).unwrap();
    let ahead = standing(&connection, &known).unwrap().ahead;
    assert_eq!(ahead, [Ahead { namespace: "notes".to_string(), version: 4, known: 2 }]);

    let warning = backups::older_than_database(&config, &known, &ahead);
    assert!(warning.contains("notes is at migration 4 and this version knows 2"), "{warning}");
    assert!(warning.contains("may not understand"), "{warning}");
    assert!(warning.contains(&copies[1]) && !warning.contains(&copies[0]) && !warning.contains(&copies[2]), "{warning}");

    start(&config, V2).expect("it starts");
    write_note(&config, "written by the older version");
    assert_eq!(notes(&config.database_path()), (vec!["written by the older version".to_string()], 4), "the database is as it was, and works");
    assert_eq!(files(&config), copies, "nothing was migrated, so nothing was copied");

    // Without a copy it understands, it says that.
    for name in &copies[..2] {
        std::fs::remove_file(backups::folder(&config).join(name)).unwrap();
    }

    let warning = backups::older_than_database(&config, &known, &ahead);
    assert!(warning.contains("there is none in") && !warning.contains(&copies[2]), "{warning}");

    // A build without the module is no older version, and a gap is something to migrate.
    let without = standing(&connection, &known[..1]).unwrap();
    assert_eq!((without.pending, without.ahead), (0, Vec::new()));
    connection.execute("DELETE FROM migration WHERE namespace = 'notes' AND version = 1", []).unwrap();
    assert_eq!(standing(&connection, &known).unwrap().pending, 1);
}
