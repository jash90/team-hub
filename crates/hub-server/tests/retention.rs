//! Old data goes after fixed periods, organization by organization (TEAM-63): read and unread
//! notifications, the GitHub delivery log, GitHub App installations nobody has connected, files
//! uploaded from Jira, the log of the automation rules, the transcripts of finished agent runs and the recordings of test runs. Issue history and events stay forever, and files are only ever removed
//! inside the data directory.

mod common;

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use common::{other_org, test_app, Client};
use hub_app::db::query_one;
use hub_app::services::retention::{self, Removed};
use hub_app::App;
use hub_mod_e2e::artifacts;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 6, 1, 12, 0, 0).unwrap()
}

fn iso(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An hour more than `days` before `now()`: just past a period of that many days.
fn past(days: i64) -> String {
    iso(now() - Duration::days(days) - Duration::hours(1))
}

/// An hour less than `days` before `now()`: just inside a period of that many days.
fn inside(days: i64) -> String {
    iso(now() - Duration::days(days) + Duration::hours(1))
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().unwrap()
}

fn exec(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn id(app: &App, sql: &str) -> i64 {
    count(app, sql)
}

/// Organization 1 with project WEB and issue WEB-1, and organization 2 with project OTH and OTH-1.
struct Scene {
    app: App,
    first: Client,
    admin: i64,
    olga: i64,
    web: i64,
    oth: i64,
    web_issue: i64,
    oth_issue: i64,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut first = Client::new(build_router(app.clone()));
    first.setup(false).await;
    first.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    let (mut second, olga) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    second.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;

    let admin = id(&app, "SELECT id FROM user WHERE email = 'admin@example.com'");
    let web = id(&app, "SELECT id FROM project WHERE key = 'WEB'");
    let oth = id(&app, "SELECT id FROM project WHERE key = 'OTH'");
    let web_issue = id(&app, "SELECT id FROM issue WHERE project_id = (SELECT id FROM project WHERE key = 'WEB')");
    let oth_issue = id(&app, "SELECT id FROM issue WHERE project_id = (SELECT id FROM project WHERE key = 'OTH')");

    Scene { app, first, admin, olga, web, oth, web_issue, oth_issue }
}

fn notify(app: &App, org: i64, user: i64, text: &str, created_at: &str, read_at: Option<&str>) {
    exec(
        app,
        "INSERT INTO notification (user_id, kind, text, created_at, read_at, org_id) VALUES (?1, 'mention', ?2, ?3, ?4, ?5)",
        (user, text, created_at, read_at, org),
    );
}

fn notifications(app: &App, org: i64) -> Vec<String> {
    app.read(|connection| {
        hub_app::db::query_all(connection, "SELECT text FROM notification WHERE org_id = ?1 AND text != 'bulk' ORDER BY text", [org], |row| row.get(0))
    })
    .unwrap()
}

fn removed(report: &[Removed], what: &str) -> (u64, u64) {
    report.iter().find(|entry| entry.what == what).map_or((0, 0), |entry| (entry.rows, entry.files))
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_go_after_their_period_in_the_organization_cleaned() {
    let Scene { app, admin, olga, .. } = scene().await;

    // Read ones count from when they were read; unread ones from when they came.
    notify(&app, 1, admin, "read long ago", &past(400), Some(&past(retention::READ_NOTIFICATION_DAYS)));
    notify(&app, 1, admin, "came long ago, read lately", &past(400), Some(&inside(retention::READ_NOTIFICATION_DAYS)));
    notify(&app, 1, admin, "unread for over a year", &past(retention::UNREAD_NOTIFICATION_DAYS), None);
    notify(&app, 1, admin, "unread for under a year", &inside(retention::UNREAD_NOTIFICATION_DAYS), None);
    notify(&app, 2, olga, "theirs, read long ago", &past(400), Some(&past(retention::READ_NOTIFICATION_DAYS)));
    notify(&app, 2, olga, "theirs, unread for over a year", &past(retention::UNREAD_NOTIFICATION_DAYS), None);

    // More than one batch of them, so the job goes round until nothing is left.
    let bulk = retention::BATCH as i64 * 2 + 7;
    app.db
        .write(|tx| {
            for _ in 0..bulk {
                tx.execute(
                    "INSERT INTO notification (user_id, kind, text, created_at, read_at, org_id) VALUES (?1, 'mention', 'bulk', ?2, ?2, 1)",
                    (admin, past(200)),
                )?;
            }
            Ok(())
        })
        .unwrap();

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "read notifications"), (bulk as u64 + 1, 0));
    assert_eq!(removed(&report, "unread notifications"), (1, 0));
    assert_eq!(notifications(&app, 1), ["came long ago, read lately", "unread for under a year"]);
    assert_eq!(count(&app, "SELECT count(*) FROM notification WHERE text = 'bulk'"), 0);
    // Another organization's are not touched by a round for organization 1.
    assert_eq!(notifications(&app, 2), ["theirs, read long ago", "theirs, unread for over a year"]);

    // A round for everybody takes theirs; again, nothing more goes.
    retention::clean(&app, now()).unwrap();
    assert_eq!(notifications(&app, 2), Vec::<String>::new());
    assert_eq!(notifications(&app, 1), ["came long ago, read lately", "unread for under a year"]);
    let again = retention::clean(&app, now()).unwrap();
    // Two organizations and the rows of none: every one had its round, and lost nothing.
    assert_eq!(again.iter().map(|(org, _)| *org).collect::<Vec<_>>(), [Some(1), Some(2), None]);
    assert!(again.iter().all(|(_, removed)| removed.is_empty()), "{again:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_whose_cleanup_fails_does_not_stop_the_others() {
    let Scene { app, admin, olga, .. } = scene().await;
    notify(&app, 1, admin, "read long ago", &past(400), Some(&past(retention::READ_NOTIFICATION_DAYS)));
    notify(&app, 2, olga, "theirs, read long ago", &past(400), Some(&past(retention::READ_NOTIFICATION_DAYS)));
    exec(
        &app,
        "CREATE TRIGGER notification_kept BEFORE DELETE ON notification WHEN old.org_id = 1 BEGIN SELECT RAISE(ABORT, 'kept'); END",
        [],
    );

    let report = retention::clean(&app, now()).unwrap();
    // Organization 1 failed and is left out of the report; organization 2 and the rows of none went on.
    assert_eq!(report.iter().map(|(org, _)| *org).collect::<Vec<_>>(), [Some(2), None]);
    assert_eq!(notifications(&app, 1), ["read long ago"]);
    assert_eq!(notifications(&app, 2), Vec::<String>::new());
}

fn deliver(app: &App, delivery: &str, org: Option<i64>, received_at: &str) {
    exec(
        app,
        "INSERT INTO gh_delivery (delivery_id, event, repo, received_at, outcome, detail, org_id) VALUES (?1, 'push', 'acme/shop', ?2, 'ok', '', ?3)",
        (delivery, received_at, org),
    );
}

fn deliveries(app: &App) -> Vec<String> {
    app.read(|connection| hub_app::db::query_all(connection, "SELECT delivery_id FROM gh_delivery ORDER BY delivery_id", [], |row| row.get(0))).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_github_delivery_log_keeps_thirty_days_and_unclaimed_deliveries_go_too() {
    let Scene { app, .. } = scene().await;
    deliver(&app, "first-old", Some(1), &past(retention::GITHUB_DELIVERY_DAYS));
    deliver(&app, "first-young", Some(1), &inside(retention::GITHUB_DELIVERY_DAYS));
    deliver(&app, "second-old", Some(2), &past(retention::GITHUB_DELIVERY_DAYS));
    deliver(&app, "nobodys-old", None, &past(retention::GITHUB_DELIVERY_DAYS));
    deliver(&app, "nobodys-young", None, &inside(retention::GITHUB_DELIVERY_DAYS));

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "GitHub deliveries"), (1, 0));
    assert_eq!(deliveries(&app), ["first-young", "nobodys-old", "nobodys-young", "second-old"]);

    let report = retention::clean_org(&app, None, now()).unwrap();
    assert_eq!(removed(&report, "GitHub deliveries"), (1, 0));
    assert_eq!(deliveries(&app), ["first-young", "nobodys-young", "second-old"]);

    // The round for everybody does the rows of nobody too.
    deliver(&app, "nobodys-old-again", None, &past(retention::GITHUB_DELIVERY_DAYS));
    let report = retention::clean(&app, now()).unwrap();
    let nobodys = report.iter().find(|(org, _)| org.is_none()).map(|(_, removed)| removed.clone()).unwrap_or_default();
    assert_eq!(removed(&nobodys, "GitHub deliveries"), (1, 0));
    assert_eq!(deliveries(&app), ["first-young", "nobodys-young"]);
}

/// Installation `id` of the GitHub App, claimed or not, on an account of GitHub with two repositories.
fn installed(app: &App, id: i64, org: Option<i64>, claimed_by: Option<i64>, updated_at: &str) {
    exec(
        app,
        "INSERT INTO gh_installation (id, account_login, account_type, claimed_by, org_id, created_at, updated_at)
         VALUES (?1, 'acme', 'Organization', ?2, ?3, '2026-01-01T00:00:00.000Z', ?4)",
        (id, claimed_by, org, updated_at),
    );
    exec(app, "INSERT INTO gh_installation_repo (installation_id, github_id, owner, name) VALUES (?1, 1, 'acme', 'web'), (?1, 2, 'acme', 'api')", [id]);
}

fn numbers(app: &App, sql: &str) -> Vec<i64> {
    app.read(|connection| hub_app::db::query_all(connection, sql, [], |row| row.get(0))).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_installation_nobody_has_connected_goes_after_thirty_days() {
    let Scene { app, admin, olga, .. } = scene().await;
    let (old, young) = (past(retention::GITHUB_INSTALLATION_DAYS), inside(retention::GITHUB_INSTALLATION_DAYS));
    // Connected: kept however long GitHub has said nothing about it.
    installed(&app, 1, Some(1), Some(admin), &old);
    // Disconnected, which keeps the organization, longer ago and lately.
    installed(&app, 2, Some(1), None, &old);
    installed(&app, 3, Some(1), None, &young);
    // Connected as the whole app was removed from the instance.
    installed(&app, 4, Some(1), Some(admin), &old);
    exec(&app, "UPDATE gh_installation SET removed_at = updated_at WHERE id = 4", []);
    // Never connected by anybody.
    installed(&app, 5, None, None, &old);
    installed(&app, 6, None, None, &young);
    // Another organization's.
    installed(&app, 7, Some(2), Some(olga), &old);
    installed(&app, 8, Some(2), None, &old);
    let left = || numbers(&app, "SELECT id FROM gh_installation ORDER BY id");

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "GitHub installations nobody connected"), (2, 0));
    assert_eq!(left(), [1, 3, 5, 6, 7, 8]);

    let report = retention::clean_org(&app, None, now()).unwrap();
    assert_eq!(removed(&report, "GitHub installations nobody connected"), (1, 0));
    assert_eq!(left(), [1, 3, 6, 7, 8]);

    retention::clean(&app, now()).unwrap();
    assert_eq!(left(), [1, 3, 6, 7]);
    assert_eq!(numbers(&app, "SELECT DISTINCT installation_id FROM gh_installation_repo ORDER BY 1"), [1, 3, 6, 7], "with their repositories");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_uploaded_from_jira_goes_after_seven_days_without_another_upload() {
    let Scene { app, .. } = scene().await;
    let upload = |id: i64, org: i64, created_at: &str| {
        exec(&app, "INSERT INTO jira_upload (id, filename, content, created_at, org_id) VALUES (?1, 'export.csv', 'Issue key', ?2, ?3)", (id, created_at, org));
    };
    upload(1, 1, &past(retention::JIRA_UPLOAD_DAYS));
    upload(2, 1, &inside(retention::JIRA_UPLOAD_DAYS));
    upload(3, 2, &past(retention::JIRA_UPLOAD_DAYS));
    let left = || numbers(&app, "SELECT id FROM jira_upload ORDER BY id");

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "files uploaded from Jira"), (1, 0));
    assert_eq!(left(), [2, 3]);

    retention::clean(&app, now()).unwrap();
    assert_eq!(left(), [2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_of_the_automation_rules_keeps_thirty_days() {
    let Scene { app, admin, olga, web, oth, web_issue, oth_issue, .. } = scene().await;
    let days = retention::AUTOMATION_RUN_DAYS;

    for (rule, project, user, issue, runs) in
        [(1, web, admin, web_issue, vec![(1, past(days)), (2, inside(days))]), (2, oth, olga, oth_issue, vec![(3, past(days))])]
    {
        exec(
            &app,
            "INSERT INTO automation_rule (id, project_id, name, trigger, actions, run_as, seen_event, created_at, updated_at)
             VALUES (?1, ?2, 'Rule', 'issueCreated', '[]', ?3, 0, ?4, ?4)",
            (rule, project, user, past(400)),
        );

        for (id, at) in runs {
            exec(&app, "INSERT INTO automation_run (id, rule_id, issue_id, event_id, at, state) VALUES (?1, ?2, ?3, 1, ?4, 'done')", (id, rule, issue, at));
        }
    }

    // Also while the module is switched off, which it is until somebody switches it on.
    let left = || numbers(&app, "SELECT id FROM automation_run ORDER BY id");
    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "automation runs"), (1, 0));
    assert_eq!(left(), [2, 3]);

    retention::clean(&app, now()).unwrap();
    assert_eq!(left(), [2]);
    assert_eq!(numbers(&app, "SELECT id FROM automation_rule ORDER BY id"), [1, 2], "the rules stay");
}

/// A run of an agent with three steps in its transcript, all written long ago; answers its id.
fn agent_run(app: &App, project: i64, issue: i64, user: i64, state: &str, finished_at: Option<&str>) -> i64 {
    let id = app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO agent_run (issue_id, project_id, kind, state, requested_by, summary, created_at, finished_at)
                 VALUES (?1, ?2, 'refine', ?3, ?4, 'What it found', ?5, ?6)",
                (issue, project, state, user, past(400), finished_at),
            )?;
            let id = tx.last_insert_rowid();

            for text in ["Reading the issue", "Thinking", "Done"] {
                tx.execute("INSERT INTO agent_run_event (run_id, kind, text, at) VALUES (?1, 'message', ?2, ?3)", (id, text, past(400)))?;
            }

            Ok(id)
        })
        .unwrap();

    id
}

fn transcript(app: &App, run: i64) -> i64 {
    count(app, &format!("SELECT count(*) FROM agent_run_event WHERE run_id = {run}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_agent_runs_transcript_goes_ninety_days_after_it_ended_and_the_run_stays() {
    let Scene { app, admin, olga, web, oth, web_issue, oth_issue, .. } = scene().await;
    let days = retention::AGENT_RUN_EVENT_DAYS;
    let ended_long_ago = agent_run(&app, web, web_issue, admin, "succeeded", Some(&past(days)));
    let failed_long_ago = agent_run(&app, web, web_issue, admin, "failed", Some(&past(days)));
    let cancelled_long_ago = agent_run(&app, web, web_issue, admin, "cancelled", Some(&past(days)));
    // Finished without an end time: counted from when it was made, long ago.
    let no_end_time = agent_run(&app, web, web_issue, admin, "succeeded", None);
    // Its steps are as old, but the run ended lately: the transcript stays whole.
    let ended_lately = agent_run(&app, web, web_issue, admin, "succeeded", Some(&inside(days)));
    // Waiting for a person since long ago: never touched while it is not finished.
    let waiting = agent_run(&app, web, web_issue, admin, "waiting", None);
    let theirs = agent_run(&app, oth, oth_issue, olga, "succeeded", Some(&past(days)));

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "agent run events"), (12, 0));
    assert_eq!(
        [ended_long_ago, failed_long_ago, cancelled_long_ago, no_end_time, ended_lately, waiting, theirs].map(|run| transcript(&app, run)),
        [0, 0, 0, 0, 3, 3, 3]
    );
    // The run itself, with its summary, stays.
    assert_eq!(count(&app, &format!("SELECT count(*) FROM agent_run WHERE id = {ended_long_ago} AND summary = 'What it found'")), 1);

    retention::clean(&app, now()).unwrap();
    assert_eq!(transcript(&app, theirs), 0);
    assert_eq!(transcript(&app, waiting), 3);
}

fn artifacts_dir(app: &App) -> PathBuf {
    app.config.data_dir.join("e2e-artifacts")
}

/// A run of tests in the project; answers its id.
fn test_run(app: &App, project: i64) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_run (project_id, format, status, started_at, created_at) VALUES (?1, 'json', 'passed', ?2, ?2)",
                (project, past(400)),
            )?;
            Ok(tx.last_insert_rowid())
        })
        .unwrap()
}

/// A file of the run, stored under `stored`, uploaded at `created_at`, a recording or a
/// screenshot by its extension; the bytes are written into the run's folder when `stored` is a
/// plain name.
fn test_file(app: &App, run: i64, path: &str, stored: &str, created_at: &str) -> PathBuf {
    let kind = if path.ends_with(".png") { "screenshot" } else { "video" };
    exec(
        app,
        "INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES (?1, ?2, ?3, 5, ?4, ?5)",
        (run, path, kind, stored, created_at),
    );
    let folder = artifacts_dir(app).join(run.to_string());
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join(stored);

    if !stored.contains('/') {
        std::fs::write(&file, b"bytes").unwrap();
    }

    file
}

fn stored_paths(app: &App, run: i64) -> Vec<String> {
    app.read(|connection| hub_app::db::query_all(connection, "SELECT path FROM e2e_artifact WHERE run_id = ?1 ORDER BY path", [run], |row| row.get(0)))
        .unwrap()
}

/// The paths of the run noted as removed by the cleanup, with when.
fn removed_paths(app: &App, run: i64) -> Vec<(String, String)> {
    app.read(|connection| {
        hub_app::db::query_all(connection, "SELECT path, removed_at FROM e2e_artifact_removed WHERE run_id = ?1 ORDER BY path", [run], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    })
    .unwrap()
}

/// Makes `file` look written `age` ago, for `sweep`, which only removes what is older than an hour.
fn backdate(file: &Path, age: std::time::Duration) {
    let file = std::fs::File::options().write(true).open(file).unwrap();
    file.set_modified(std::time::SystemTime::now() - age).unwrap();
}

const TWO_HOURS: std::time::Duration = std::time::Duration::from_secs(2 * 3600);

#[tokio::test(flavor = "multi_thread")]
async fn the_recordings_of_test_runs_go_after_thirty_days_from_disk_too_and_the_run_stays() {
    let Scene { app, web, oth, .. } = scene().await;
    let days = retention::RECORDING_DAYS;
    let ours = test_run(&app, web);
    let old = test_file(&app, ours, "a/old.webm", "0123456789abcdef01234567", &past(days));
    let young = test_file(&app, ours, "a/young.webm", "89abcdef0123456789abcdef", &inside(days));
    // A screenshot as old as the recording that goes: only recordings go.
    let old_shot = test_file(&app, ours, "a/old.png", "dddddddddddddddddddddddd", &past(days));
    let lately = test_run(&app, web);
    let lately_file = test_file(&app, lately, "b/young.webm", "aaaaaaaaaaaaaaaaaaaaaaaa", &inside(days));
    let theirs = test_run(&app, oth);
    let their_file = test_file(&app, theirs, "c/old.webm", "bbbbbbbbbbbbbbbbbbbbbbbb", &past(days));

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "test recordings"), (1, 1));
    assert!(!old.exists() && young.exists() && old_shot.exists() && lately_file.exists() && their_file.exists());
    assert_eq!(stored_paths(&app, ours), ["a/old.png", "a/young.webm"]);
    // The run stays, and notes which path it lost, and when; a run that lost none notes nothing.
    assert_eq!(count(&app, &format!("SELECT count(*) FROM e2e_run WHERE id IN ({ours}, {lately}, {theirs})")), 3);
    assert_eq!(removed_paths(&app, ours), [("a/old.webm".to_string(), iso(now()))]);
    assert_eq!(removed_paths(&app, lately), Vec::<(String, String)>::new());
    assert_eq!(stored_paths(&app, theirs), ["c/old.webm"]);

    retention::clean(&app, now()).unwrap();
    assert!(!their_file.exists());
    assert_eq!(stored_paths(&app, theirs), Vec::<String>::new());
    assert!(old_shot.exists());
    let again = retention::clean(&app, now()).unwrap();
    assert_eq!(again.len(), 3, "{again:?}");
    assert!(again.iter().all(|(_, removed)| removed.is_empty()), "{again:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn more_old_recordings_than_one_batch_all_go() {
    let Scene { app, web, .. } = scene().await;
    let run = test_run(&app, web);
    let many = retention::BATCH + 3;
    let files: Vec<PathBuf> =
        (0..many).map(|n| test_file(&app, run, &format!("a/{n}.webm"), &format!("{n:024x}"), &past(retention::RECORDING_DAYS))).collect();

    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "test recordings"), (many as u64, many as u64));
    assert!(files.iter().all(|file| !file.exists()));
    assert_eq!(stored_paths(&app, run), Vec::<String>::new());
}

/// A file outside the data directory, which the cleanup must never touch.
fn outside_file(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-retention-outside-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("precious.txt");
    std::fs::write(&file, b"keep me").unwrap();

    file
}

fn relative_to(from: &Path, to: &Path) -> String {
    let depth = from.components().count();
    let mut relative = "../".repeat(depth);
    relative.push_str(to.to_string_lossy().trim_start_matches('/'));

    relative
}

#[tokio::test(flavor = "multi_thread")]
async fn files_outside_the_data_directory_are_never_removed() {
    let Scene { app, web, .. } = scene().await;
    let days = retention::RECORDING_DAYS;
    let run = test_run(&app, web);
    let folder = artifacts_dir(&app).join(run.to_string());

    // A stored name that climbs out of the run's folder, and one that is a whole path.
    let climbing = outside_file("climbing");
    test_file(&app, run, "a/climbing.webm", &relative_to(&folder, &climbing), &past(days));
    let absolute = outside_file("absolute");
    test_file(&app, run, "a/absolute.webm", &absolute.to_string_lossy(), &past(days));

    #[cfg(unix)]
    {
        // A file in the run's folder that is a link to one outside.
        let linked = outside_file("linked");
        test_file(&app, run, "a/linked.webm", "cccccccccccccccccccccccc", &past(days));
        let link = folder.join("cccccccccccccccccccccccc");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&linked, &link).unwrap();

        // A run whose folder is a link to a folder outside, which holds a file of the name its row gives.
        let elsewhere = outside_file("folder").parent().unwrap().to_path_buf();
        let precious = elsewhere.join("precious");
        std::fs::write(&precious, b"keep me").unwrap();
        let linked_run = test_run(&app, web);
        std::os::unix::fs::symlink(&elsewhere, artifacts_dir(&app).join(linked_run.to_string())).unwrap();
        exec(
            &app,
            "INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES (?1, 'b/precious.webm', 'video', 5, 'precious', ?2)",
            (linked_run, past(days)),
        );

        let report = retention::clean_org(&app, Some(1), now()).unwrap();
        // The rows go; no file does.
        assert_eq!(removed(&report, "test recordings"), (4, 0));
        assert!(linked.exists() && precious.exists());
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert_eq!(stored_paths(&app, linked_run), Vec::<String>::new());

        // Now no row names them; the sweep of abandoned files leaves them alone too, however old.
        backdate(&precious, TWO_HOURS);
        backdate(&linked, TWO_HOURS);
        artifacts::sweep(&app).unwrap();
        assert!(linked.exists() && precious.exists());
    }

    #[cfg(not(unix))]
    {
        let report = retention::clean_org(&app, Some(1), now()).unwrap();
        assert_eq!(removed(&report, "test recordings"), (2, 0));
    }

    assert!(climbing.exists() && absolute.exists());
    assert_eq!(stored_paths(&app, run), Vec::<String>::new());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_artifacts_outside_the_data_directory_is_never_touched() {
    let Scene { app, web, .. } = scene().await;
    // The folder of artifacts is a link to a folder outside the data directory.
    let elsewhere = outside_file("root").parent().unwrap().to_path_buf();
    assert!(std::fs::symlink_metadata(artifacts_dir(&app)).is_err());
    std::os::unix::fs::symlink(&elsewhere, artifacts_dir(&app)).unwrap();
    let run = test_run(&app, web);
    let file = test_file(&app, run, "a/old.webm", "eeeeeeeeeeeeeeeeeeeeeeee", &past(retention::RECORDING_DAYS));
    let file = elsewhere.join(run.to_string()).join(file.file_name().unwrap());
    assert!(file.exists());

    // The row goes; the file stays, and the sweep of abandoned files leaves it alone too.
    let report = retention::clean_org(&app, Some(1), now()).unwrap();
    assert_eq!(removed(&report, "test recordings"), (1, 0));
    assert_eq!(stored_paths(&app, run), Vec::<String>::new());
    assert!(file.exists());
    backdate(&file, TWO_HOURS);
    artifacts::sweep(&app).unwrap();
    assert!(file.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_history_and_events_are_kept_forever() {
    let Scene { app, mut first, admin, .. } = scene().await;
    first.patch("/api/issues/WEB-1", json!({ "points": 3 })).await;
    first.post("/api/issues/WEB-1/comments", json!({ "body": "Seen again" })).await;
    notify(&app, 1, admin, "read long ago", &past(400), Some(&past(400)));

    // Everything written years ago.
    exec(&app, "UPDATE change SET created_at = ?1", [past(3650)]);
    exec(&app, "UPDATE event SET at = ?1", [past(3650)]);
    let changes = count(&app, "SELECT count(*) FROM change");
    let events = count(&app, "SELECT count(*) FROM event");
    let before: Value = first.get("/api/issues/WEB-1").await["changes"].clone();
    assert!(changes > 0 && events > 0 && before.as_array().is_some_and(|list| !list.is_empty()));

    let report = retention::clean(&app, now()).unwrap();
    assert!(report.iter().any(|(_, removed)| !removed.is_empty()), "the round removed something: {report:?}");
    assert_eq!(count(&app, "SELECT count(*) FROM change"), changes);
    assert_eq!(count(&app, "SELECT count(*) FROM event"), events);
    assert_eq!(first.get("/api/issues/WEB-1").await["changes"], before);
}
