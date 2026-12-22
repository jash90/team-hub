//! `team-hub backup` as the program runs it, a whole backup put back, and what the instance's
//! administrator sees of the copies of the database (TEAM-180). When copies are made and which stay
//! is in `hub-app`'s `daily_copies.rs`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use common::{other_org, Client};
use hub_app::config::FreeSpace;
use hub_app::services::backups;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

fn directory() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-backup-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// `team-hub backup` for the server that keeps its data in `data_dir`.
fn command(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_team-hub"));
    command
        .env_clear()
        .env("TEAM_HUB_DATA_DIR", data_dir)
        // This machine's own disk decides nothing.
        .env("TEAM_HUB_DISK_RESERVE", "0")
        .arg("backup");

    command
}

fn backup(data_dir: &Path, arguments: &[&str], variables: &[(&str, &str)]) -> Output {
    command(data_dir).envs(variables.iter().copied()).args(arguments).output().expect("the program runs")
}

fn said(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();

    names
}

async fn attach(client: &mut Client, key: &str, text: &str) -> i64 {
    let signed_in = [("cookie", client.cookie.clone().unwrap()), ("x-csrf-token", client.csrf.clone().unwrap())];
    let headers = [&signed_in[..], &[("content-type", "text/plain".to_string()), ("x-filename", "notes.txt".to_string())]].concat();
    let (status, attachment) = client.send_raw(&format!("/api/issues/{key}/attachments"), &headers, text.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{attachment}");

    attachment["id"].as_i64().unwrap()
}

#[tokio::test]
async fn the_command_copies_a_running_servers_database_and_says_what_else_to_keep() {
    let data_dir = directory();
    let app = App::new(Config::for_tests(data_dir.clone()), modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    attach(&mut admin, "WEB-1", "how to repeat it").await;
    app.db
        .write(|tx| {
            Ok(tx.execute(
                "INSERT INTO e2e_storage_node (name, host, username, root_path, host_key_sha256, created_at) VALUES ('NAS', 'nas.example', 'hub', '/srv/recordings', 'SHA256:x', '2026-01-01')",
                [],
            )?)
        })
        .unwrap();
    let before = names(&data_dir);

    let output = backup(&data_dir, &[], &[]);
    let (path, rest) = (said(&output.stdout), said(&output.stderr));
    assert!(output.status.success(), "{rest}");
    let copy = PathBuf::from(path.trim_end());
    assert!(copy.is_file() && copy.starts_with(data_dir.join("backups")) && path.trim_end().ends_with("-by-hand.db"), "the path alone: {path}");
    let issues: i64 = backups::open(&copy).unwrap().query_row("SELECT count(*) FROM issue", [], |row| row.get(0)).unwrap();
    assert_eq!(issues, 1);

    assert!(rest.contains(&format!("{} (the files attached to issues)", data_dir.join("attachments").display())), "{rest}");
    assert!(rest.contains("hub@nas.example:22/srv/recordings"), "{rest}");
    assert!(!rest.contains("e2e-artifacts"), "no run has a file: {rest}");
    // The tests' key is in no file: the environment has it, and the command makes none.
    assert!(rest.contains("the value of TEAM_HUB_SECRET_KEY"), "{rest}");
    let mut after = before;
    after.push("backups".to_string());
    after.sort();
    assert_eq!(names(&data_dir), after, "nothing but the copy");

    // With a key of its own, and another folder.
    std::fs::write(data_dir.join("secret.key"), "07".repeat(32)).unwrap();
    std::fs::create_dir_all(data_dir.join("e2e-artifacts")).unwrap();
    let elsewhere = directory();
    let output = backup(&data_dir, &[elsewhere.to_str().unwrap()], &[]);
    assert!(PathBuf::from(said(&output.stdout).trim_end()).starts_with(&elsewhere));
    let rest = said(&output.stderr);
    assert!(rest.contains(&format!("{} (the instance key", data_dir.join("secret.key").display())) && !rest.contains("0707"), "{rest}");
    assert!(rest.contains("e2e-artifacts"), "{rest}");
    let output = backup(&data_dir, &[elsewhere.to_str().unwrap()], &[("TEAM_HUB_SECRET_KEY", "a secret")]);
    let rest = said(&output.stderr);
    assert!(rest.contains("the value of TEAM_HUB_SECRET_KEY") && !rest.contains("a secret"), "{rest}");
}

#[test]
fn the_command_fails_where_there_is_no_database_and_makes_nothing_there() {
    let empty = directory();

    for data_dir in [empty.clone(), empty.join("not-there")] {
        let output = backup(&data_dir, &[], &[]);
        assert_eq!(output.status.code(), Some(1));
        assert!(said(&output.stderr).contains(&format!("there is no database at {}", data_dir.join("team-hub.db").display())), "{}", said(&output.stderr));
        assert!(output.stdout.is_empty());
    }

    assert!(names(&empty).is_empty(), "no database, no key, no folder: {:?}", names(&empty));

    for wrong in [&["--help"][..], &["one", "two"], &[""]] {
        let output = backup(&empty, wrong, &[]);
        assert!(!output.status.success() && said(&output.stderr).contains("usage: team-hub backup [folder]"), "{wrong:?}");
    }
}

/// An account that is neither root nor the server's may be able to write in the data directory. A folder
/// for the copies that only it can enter would stop the next start that migrates. Only root runs a
/// program as another account, so run by any other this sees nothing.
#[cfg(unix)]
#[test]
fn another_account_makes_no_folder_the_server_could_not_enter() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;

    let data_dir = directory();
    let _running = App::new(Config::for_tests(data_dir.clone()), modules()).unwrap();
    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let before = names(&data_dir);
    let elsewhere = directory();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o777)).unwrap();

    let Ok(output) = command(&data_dir).uid(12345).output() else { return };
    let said = said(&output.stderr);
    assert!(output.status.code() == Some(1) && said.contains("as the account the server runs under") && said.contains("team-hub backup <folder>"), "{said}");
    assert_eq!(names(&data_dir), before);

    let output = command(&data_dir).arg(&elsewhere).uid(12345).output().unwrap();
    assert!(output.status.success() && names(&elsewhere).len() == 1, "a folder of its own is for that account to choose");
}

/// The copy of the database with the files copied after it, in the place of a data directory: the
/// instance as it was then, whatever happened since.
#[tokio::test]
async fn a_whole_backup_put_back_is_the_instance_of_that_moment() {
    let config = Config::for_tests(directory());
    let app = App::new(config.clone(), modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    let attachment = attach(&mut admin, "WEB-1", "how to repeat it").await;
    let session = admin.clone();

    let copy = backups::by_hand(&config.data_dir, None, 0, &config.free_space, Utc::now()).unwrap();
    let restored = Config::for_tests(directory());
    std::fs::copy(copy, restored.database_path()).unwrap();
    std::fs::create_dir_all(restored.attachments_dir()).unwrap();

    for file in names(&config.attachments_dir()) {
        std::fs::copy(config.attachments_dir().join(&file), restored.attachments_dir().join(&file)).unwrap();
    }

    admin.patch("/api/issues/WEB-1", json!({ "summary": "Checkout works" })).await;
    admin.delete(&format!("/api/attachments/{attachment}")).await;
    admin.post("/api/logout", json!({})).await;

    let back = App::new(restored, modules()).unwrap();
    let mut admin = Client { router: build_router(back), ..session };
    let issue = admin.get("/api/issues/WEB-1").await;
    assert_eq!(issue["summary"], "Checkout fails", "and the session from then works again");
    let (status, _) = admin.visit(&format!("/api/attachments/{attachment}")).await;
    assert_eq!(status, StatusCode::OK, "with the file");
}

/// A disk so full that a file of a test run needs the room of daily copies: they go for the file the
/// server takes, and not for what somebody only says they are about to send.
#[tokio::test]
async fn a_file_the_limits_refuse_costs_no_copy_and_one_the_server_takes_does() {
    const MB: u64 = 1 << 20;
    const COPY: u64 = 40 * MB;
    let left = |folder: &Path| std::fs::read_dir(folder.join("backups")).map_or(0, |copies| copies.count() as u64);
    let config = Config {
        // Room for one more megabyte beside the disk that is kept and three copies.
        free_space: FreeSpace::new(move |folder| Some(1001 * MB + (3 - left(if folder.ends_with("backups") { folder.parent().unwrap() } else { folder })) * COPY)),
        disk_reserve_bytes: 1000 * MB as i64,
        ..Config::for_tests(directory())
    };
    let app = App::new(config.clone(), modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    let run: i64 = app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_run (project_id, format, status, started_at, created_at) SELECT id, 'json', 'passed', '2027-01-01', '2027-01-01' FROM project",
                [],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .unwrap();
    admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 10 * MB, "maxRunBytes": 100 * MB })).await;
    std::fs::create_dir_all(backups::folder(&config)).unwrap();

    for day in 1..=3 {
        let file = std::fs::File::create(backups::folder(&config).join(format!("2026-01-0{day}T00-00-00.000Z-daily.db"))).unwrap();
        file.set_len(COPY).unwrap();
    }

    let send = |size: usize| {
        let (cookie, csrf) = (admin.cookie.clone().unwrap(), admin.csrf.clone().unwrap());
        let request = Request::put(format!("/api/m/e2e/runs/{run}/artifacts?path=a.webm"))
            .header("cookie", cookie)
            .header("x-csrf-token", csrf)
            .header("content-length", size.to_string())
            .body(Body::from(vec![0; size]))
            .unwrap();

        admin.router.clone().oneshot(request)
    };

    let refused = send(11 * MB as usize).await.unwrap().status();
    assert_eq!((refused, left(&config.data_dir)), (StatusCode::PAYLOAD_TOO_LARGE, 3), "past the limit per file");
    let taken = send(2 * MB as usize).await.unwrap().status();
    assert_eq!((taken, names(&backups::folder(&config))[0].as_str(), left(&config.data_dir)), (StatusCode::OK, "2026-01-02T00-00-00.000Z-daily.db", 2));
}

#[tokio::test]
async fn only_the_operator_sees_the_newest_copy_its_size_and_how_many_there_are() {
    let config = Config { daily_copies: 7, ..Config::for_tests(directory()) };
    let app = App::new(config.clone(), modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    assert_eq!(olga.refused(Method::GET, "/api/admin/orgs", None).await, StatusCode::FORBIDDEN);
    let storage = admin.get("/api/admin/orgs").await;
    assert_eq!((&storage["copies"], &storage["takesFiles"]), (&json!({ "daily": 7, "count": 0, "newest": null }), &json!(true)));

    // One from while the clock was ahead says nothing of how old the newest is: it would never be late.
    let now = Utc::now();
    let ahead = backups::folder(&config).join(format!("{}-daily.db", (now + Duration::days(40)).format("%Y-%m-%dT%H-%M-%S%.3fZ")));
    std::fs::create_dir_all(backups::folder(&config)).unwrap();
    std::fs::write(ahead, "a copy").unwrap();
    assert_eq!(admin.get("/api/admin/orgs").await["copies"], json!({ "daily": 7, "count": 1, "newest": null }));

    backups::run_due(&config, &app.db, now - Duration::days(1)).unwrap();
    backups::run_due(&config, &app.db, now).unwrap();
    // One that is not whole yet is no copy.
    std::fs::write(backups::folder(&config).join("2030-01-01T00-00-00.000Z-daily.db.part"), "half").unwrap();
    let by_hand = backups::by_hand(&config.data_dir, None, 0, &config.free_space, now + Duration::minutes(1)).unwrap();

    let copies: Value = admin.get("/api/admin/orgs").await["copies"].clone();
    assert_eq!((copies["count"].as_i64(), copies["newest"]["bytes"].as_u64()), (Some(4), Some(std::fs::metadata(by_hand).unwrap().len())));
    let made_at: DateTime<Utc> = copies["newest"]["madeAt"].as_str().unwrap().parse().unwrap();
    assert_eq!((now + Duration::minutes(1) - made_at).num_milliseconds(), 0, "{copies}");
}
