//! Files attached in Jira become attachments of the issue here (TEAM-87): downloaded with the
//! organization's connection, counted toward its storage quota, brought once, and never sent back.
//! One that cannot come stays a link on the Jira site, and the report says why.
mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{connected, fake, small, Setup, CLOUD_ID, SITE};
use hub_app::db::{query_all, query_one};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::{Actor, App};
use hub_core::{Id, IssuePatch};
use hub_mod_jira::push;
use serde_json::{json, Value};

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn sql(app: &App, statements: &str) {
    app.write(Actor::system("test"), |tx| Ok(tx.execute_batch(statements)?)).unwrap();
}

fn description(app: &App, key: &str) -> String {
    text(app, &format!("SELECT description FROM issue WHERE key = '{key}'")).unwrap_or_default()
}

/// The attachments of an issue: name, kind, size, and what is on disk.
fn files(app: &App, key: &str) -> Vec<(String, String, i64, Vec<u8>)> {
    let rows: Vec<(String, String, i64, String)> = app
        .read(|connection| {
            query_all(
                connection,
                "SELECT a.filename, a.mime, a.size, a.path FROM attachment a JOIN issue i ON i.id = a.issue_id WHERE i.key = ?1 ORDER BY a.id",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
        })
        .unwrap();

    rows.into_iter()
        .map(|(name, mime, size, path)| (name, mime, size, std::fs::read(app.config.attachments_dir().join(path)).unwrap_or_default()))
        .collect()
}

/// Downloads of Jira's files asked for since the last call.
fn downloads(setup: &Setup) -> Vec<String> {
    setup.fake.take_requests().into_iter().filter(|request| request.contains("/attachment/content/") || request.contains("/secure/attachment/")).collect()
}

/// What the report says of Jira's files.
fn notes(job: &Value) -> Vec<String> {
    job["report"]["unmapped"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|note| note.as_str().map(String::from))
        .filter(|note| note.contains("stays in Jira") || note.contains("comes from Jira"))
        .collect()
}

fn spec() -> (String, String, i64, Vec<u8>) {
    ("spec.pdf".to_string(), "application/pdf".to_string(), 204_800, fake::file_bytes("spec.pdf", 204_800))
}

/// A round of the write-back worker; `pulling` also reads Jira.
async fn round(app: &App, pulling: bool) -> Option<String> {
    let app = app.clone();

    tokio::task::spawn_blocking(move || {
        push::round(&app, &mut HashMap::new(), &|_| pulling).unwrap();
        text(&app, "SELECT write_back_error FROM jira_project")
    })
    .await
    .unwrap()
}

/// A round of the write-back worker that reads Jira, with `time` for downloading Jira's files.
async fn round_with(app: &App, time: Duration) {
    let app = app.clone();

    tokio::task::spawn_blocking(move || {
        hub_mod_jira::set_unattended_file_time(time);
        push::round(&app, &mut HashMap::new(), &|_| true).unwrap();
        hub_mod_jira::set_unattended_file_time(Duration::from_secs(120));
    })
    .await
    .unwrap();
}

async fn switch_on(setup: &Setup) {
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;

    let jobs = setup.admin.get("/jira/jobs").await;
    let job = setup.admin.finished(&jobs[0]).await;

    assert_eq!(job["state"], "done", "{job}");
}

/// The changes Jira was asked for since the last call, with what each said.
fn writes(setup: &Setup) -> Vec<(String, Value)> {
    setup.fake.with(|upstream| std::mem::take(&mut upstream.writes)).into_iter().filter(|(call, _)| !call.starts_with("GET")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_attached_in_jira_becomes_an_attachment_here_once() {
    for cloud in [true, false] {
        let setup = connected(small(cloud)).await;
        let app = &setup.app;

        setup.admin.import(json!({ "projectKey": "WEB" })).await;

        // The same name, size and bytes, and the issue still dated as Jira dated it.
        assert_eq!(files(app, "WEB-2"), vec![spec()], "cloud: {cloud}");
        assert_eq!(downloads(&setup).len(), 1, "cloud: {cloud}");
        assert_eq!(description(app, "WEB-2"), "## Goal\n\nA **better** cart\n\n- fast\n- simple");
        assert_eq!(text(app, "SELECT updated_at FROM issue WHERE key = 'WEB-2'").as_deref(), Some("2024-03-08T11:00:00.000Z"));
        // Known as Jira's from now on.
        assert_eq!(
            count(app, "SELECT count(*) FROM jira_item t JOIN attachment a ON a.id = t.local_id WHERE t.kind = 'attachment' AND t.remote_id = '100020'"),
            1
        );

        // A second read brings nothing again, and does not even download it.
        let job = setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;

        assert_eq!(files(app, "WEB-2").len(), 1);
        assert_eq!(downloads(&setup), Vec::<String>::new());
        assert_eq!(notes(&job), Vec::<String>::new());

        // Deleted in Jira, the file stays here: somebody may rely on it.
        setup.fake.with(|upstream| upstream.issue("WEB-2").attachments.clear());
        setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
        assert_eq!(files(app, "WEB-2"), vec![spec()]);

        // Deleted here, it is not brought back, nor listed as one that is only in Jira.
        setup.fake.with(|upstream| upstream.issue("WEB-2").attachments.push(("spec.pdf".to_string(), 204_800)));
        sql(app, "DELETE FROM attachment");
        setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
        assert_eq!(files(app, "WEB-2").len(), 0);
        assert_eq!(downloads(&setup), Vec::<String>::new());
        assert!(!description(app, "WEB-2").contains("Attachments in Jira"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_larger_than_an_issue_takes_stays_a_link_on_the_site() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, SITE, "at-1");
    setup.fake.with(|upstream| upstream.issue("WEB-2").attachments = vec![("big.zip".to_string(), 26 * 1024 * 1024), ("small.txt".to_string(), 12)]);

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // The small one came; the large one was not even downloaded.
    assert_eq!(files(app, "WEB-2").iter().map(|(name, _, size, _)| (name.clone(), *size)).collect::<Vec<_>>(), vec![("small.txt".to_string(), 12)]);
    assert_eq!(downloads(&setup), vec![format!("GET /ex/jira/{CLOUD_ID}/rest/api/3/attachment/content/100021?redirect=false")]);
    // Its link opens on the site, not through Atlassian's API gateway.
    assert!(
        description(app, "WEB-2").ends_with(&format!("\n\n## Attachments in Jira\n\n- [big.zip]({SITE}/rest/api/3/attachment/content/100020) (26.0 MB)")),
        "{}",
        description(app, "WEB-2")
    );
    assert!(!description(app, "WEB-2").contains(&setup.fake.base_url));
    assert_eq!(notes(&job), vec!["WEB-2: “big.zip” stays in Jira: it is larger than 25 MB".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_jira_gives_no_size_of_is_measured_as_it_comes() {
    let setup = connected(small(false)).await;
    let app = &setup.app;

    setup.fake.with(|upstream| {
        upstream.sizeless = true;
        upstream.issue("WEB-2").attachments = vec![("huge.bin".to_string(), 25 * 1024 * 1024 + 1), ("notes.txt".to_string(), 30)];
    });

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // Both were asked for; only what fits came.
    assert_eq!(downloads(&setup).len(), 2);
    assert_eq!(files(app, "WEB-2").iter().map(|(name, _, size, _)| (name.clone(), *size)).collect::<Vec<_>>(), vec![("notes.txt".to_string(), 30)]);
    assert_eq!(notes(&job), vec!["WEB-2: “huge.bin” stays in Jira: it is larger than 25 MB".to_string()]);
    assert!(description(app, "WEB-2").ends_with(&format!("\n\n## Attachments in Jira\n\n- [huge.bin]({}/secure/attachment/100020/huge.bin)", setup.fake.base_url)));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_room_in_the_quota_a_file_stays_a_link_and_the_import_goes_on() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    sql(app, &format!("INSERT INTO org_storage (org_id, quota_bytes) VALUES ({FIRST_ORG}, 1000)"));

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(count(app, "SELECT count(*) FROM issue"), 7);
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(downloads(&setup), Vec::<String>::new());
    assert_eq!(notes(&job), vec!["WEB-2: “spec.pdf” stays in Jira: the organization's storage quota is used up".to_string()]);
    assert!(description(app, "WEB-2").ends_with(&format!(
        "\n\n## Attachments in Jira\n\n- [spec.pdf]({}/rest/api/3/attachment/content/100020) (200 KB)",
        setup.fake.base_url
    )));
    // Nothing waits to be read again for it: the project can still be let go of.
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0);

    // With room again, the next read of the issue brings it.
    sql(app, "UPDATE org_storage SET quota_bytes = NULL");
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert!(!description(app, "WEB-2").contains("Attachments in Jira"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_jira_gives_no_size_of_finds_no_room_once_it_has_come() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    sql(app, &format!("INSERT INTO org_storage (org_id, quota_bytes) VALUES ({FIRST_ORG}, 1000)"));
    setup.fake.with(|upstream| {
        upstream.sizeless = true;
        upstream.issue("WEB-2").attachments = vec![("a.txt".to_string(), 600), ("b.txt".to_string(), 600)];
    });

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // Both had to come to be measured; the room the first took is not there for the second.
    assert_eq!(downloads(&setup).len(), 2);
    assert_eq!(files(app, "WEB-2"), vec![("a.txt".to_string(), "text/plain".to_string(), 600, fake::file_bytes("a.txt", 600))]);
    assert_eq!(notes(&job), vec!["WEB-2: “b.txt” stays in Jira: the organization's storage quota is used up".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_of_an_issue_come_a_part_at_a_time_when_they_take_more_than_is_held_at_once() {
    let setup = connected(small(true)).await;
    let app = &setup.app;
    let mb = 1024 * 1024;
    // When the last is asked for: how many files are here, and whether the description lists it.
    let seen = Arc::new(Mutex::new(None));

    setup.fake.with(|upstream| {
        upstream.issue("WEB-2").attachments = vec![
            ("one.bin".to_string(), 24 * mb),
            ("two.bin".to_string(), 24 * mb),
            ("three.bin".to_string(), 24 * mb),
            ("big.zip".to_string(), 26 * mb),
        ];

        let (app, seen) = (app.clone(), seen.clone());

        upstream.meanwhile = Some((
            "GET /rest/api/3/attachment/content/100022".to_string(),
            Box::new(move |_: &mut fake::Upstream| {
                *seen.lock().unwrap() = Some((count(&app, "SELECT count(*) FROM attachment"), description(&app, "WEB-2").contains("three.bin")));
            }),
        ));
    });

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // The first two were written before the third was downloaded, and the third was not listed
    // as one that stays in Jira meanwhile.
    assert_eq!(*seen.lock().unwrap(), Some((2, false)));
    assert_eq!(
        files(app, "WEB-2").iter().map(|(name, _, size, _)| (name.clone(), *size)).collect::<Vec<_>>(),
        vec![("one.bin".to_string(), 24 * mb), ("two.bin".to_string(), 24 * mb), ("three.bin".to_string(), 24 * mb)]
    );
    // Each was asked for once; the one too large not at all, and the report says so once.
    assert_eq!(downloads(&setup).len(), 3);
    assert_eq!(notes(&job), vec!["WEB-2: “big.zip” stays in Jira: it is larger than 25 MB".to_string()]);
    assert_eq!(
        description(app, "WEB-2"),
        format!(
            "## Goal\n\nA **better** cart\n\n- fast\n- simple\n\n## Attachments in Jira\n\n- [big.zip]({}/rest/api/3/attachment/content/100023) (26.0 MB)",
            setup.fake.base_url
        )
    );
    // The issue is still dated as Jira dated it, and counted once.
    assert_eq!(text(app, "SELECT updated_at FROM issue WHERE key = 'WEB-2'").as_deref(), Some("2024-03-08T11:00:00.000Z"));
    assert_eq!(job["report"]["created"], 7, "{job}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_is_not_sent_on_to_another_address() {
    let setup = connected(small(false)).await;
    let app = &setup.app;
    let elsewhere = fake::Fake::start(small(false)).await;

    setup.fake.with(|upstream| upstream.file_redirect = Some(format!("{}/secure/attachment/100020/spec.pdf", elsewhere.base_url)));

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(elsewhere.take_requests(), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(
        notes(&job),
        vec![format!(
            "WEB-2: “spec.pdf” stays in Jira: it could not be brought here (Jira sent the file on to another address: {})",
            elsewhere.base_url
        )]
    );

    // On the site's own address, a redirect is followed.
    setup.fake.with(|upstream| upstream.file_redirect = Some("/secure/attachment/100020/spec.pdf".to_string()));
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_jira_does_not_answer_for_comes_with_the_next_read() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    // Jira is busy whenever the file is asked for, four times in a row.
    setup.fake.with(|upstream| {
        upstream.meanwhile = Some((
            "GET /rest/api/3/attachment/content/100020".to_string(),
            Box::new(|upstream: &mut fake::Upstream| upstream.failures = vec![(503, Some(0)); 4]),
        ));
    });

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(
        notes(&job),
        vec!["WEB-2: “spec.pdf” comes from Jira with a later read: it could not be brought now (Jira kept answering with status 503; try again later)"
            .to_string()]
    );
    // The mark moves on, and the issue waits to be read again on its own.
    assert!(text(app, "SELECT cursor FROM jira_project").is_some());
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending WHERE remote_key = 'WEB-2'"), 1);

    // Jira left the issue alone, and a read from the mark brings the file all the same.
    downloads(&setup);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(downloads(&setup).len(), 1);
    assert!(!description(app, "WEB-2").contains("Attachments in Jira"));
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_jira_sends_in_place_of_the_file_is_not_kept() {
    let setup = connected(small(false)).await;
    let app = &setup.app;

    // As Jira Server sends a request it does not let through: to its login page, on the site.
    setup.fake.with(|upstream| upstream.file_redirect = Some("/login.jsp?permissionViolation=true".to_string()));

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_item WHERE kind = 'attachment'"), 0);
    assert_eq!(notes(&job), vec!["WEB-2: “spec.pdf” stays in Jira: it could not be brought here (Jira sent something other than the file)".to_string()]);
    assert!(description(app, "WEB-2").contains("\n\n## Attachments in Jira\n\n- [spec.pdf]("));

    // Not taken for the file: the next read brings the file itself.
    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_read_puts_off_the_files_past_its_time() {
    let setup = imported_before(true).await;
    let app = &setup.app;

    switch_on(&setup).await;
    allow(&setup);
    sql(app, hub_mod_jira::FILES_FROM_JIRA);
    downloads(&setup);

    // A read with no time left for files asks Jira for none, and the issue waits for the next.
    round_with(app, Duration::ZERO).await;

    assert_eq!(downloads(&setup), Vec::<String>::new());
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending WHERE remote_key = 'WEB-2'"), 1);

    // The next read, with time, brings it.
    assert_eq!(round(app, true).await, None);
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_read_stops_a_download_when_its_time_runs_out() {
    let setup = imported_before(true).await;
    let app = &setup.app;

    switch_on(&setup).await;
    allow(&setup);
    sql(app, hub_mod_jira::FILES_FROM_JIRA);
    downloads(&setup);

    // The file takes longer to come than the read has left for files.
    setup.fake.with(|upstream| {
        upstream.meanwhile = Some((
            "GET /rest/api/3/attachment/content/100020".to_string(),
            Box::new(|_: &mut fake::Upstream| std::thread::sleep(Duration::from_millis(1500))),
        ));
    });
    round_with(app, Duration::from_millis(300)).await;

    assert_eq!(downloads(&setup).len(), 1);
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending WHERE remote_key = 'WEB-2'"), 1);

    // The next read, with time, brings it.
    assert_eq!(round(app, true).await, None);
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(count(app, "SELECT count(*) FROM jira_pending"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_a_person_added_to_the_list_of_files_stays() {
    let setup = connected(small(false)).await;
    let app = &setup.app;

    setup.fake.with(|upstream| upstream.issue("WEB-2").attachments.push(("big.zip".to_string(), 26 * 1024 * 1024)));
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");
    let list = format!("## Attachments in Jira\n\n- [big.zip]({}/secure/attachment/100021/big.zip) (26.0 MB)", setup.fake.base_url);
    let text = "## Goal\n\nA **better** cart\n\n- fast\n- simple";

    assert_eq!(description(app, "WEB-2"), format!("{text}\n\n{list}"));
    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { description: Some(format!("{text}\n\n{list}\n- my note")), ..Default::default() })
    })
    .unwrap();

    // Jira left the issue alone: the line stays, put with the text, and the list stays as it was.
    let kept = format!("{text}\n\n- my note\n\n{list}");

    setup.admin.import(json!({ "projectKey": "WEB", "full": true })).await;
    assert_eq!(description(app, "WEB-2"), kept);

    // Jira changed it, and the edit made here keeps it from being applied: the same.
    setup.fake.with(|upstream| upstream.retitle("WEB-2", "ada", "Cart, renamed in Jira"));
    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(job["report"]["skipped"][0]["key"], "WEB-2", "{job}");
    assert_eq!(description(app, "WEB-2"), kept);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_changes_going_to_jira_a_line_a_person_added_to_the_list_of_files_goes_to_jira() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.fake.with(|upstream| upstream.issue("WEB-2").attachments.push(("big.zip".to_string(), 26 * 1024 * 1024)));
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    writes(&setup);

    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");
    let edited = format!("{}\n- my note", description(app, "WEB-2"));

    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { description: Some(edited), ..Default::default() })
    })
    .unwrap();

    // The person's line goes to Jira; the import's list does not.
    assert_eq!(round(app, false).await, None);
    let sent = writes(&setup);

    assert_eq!(sent.iter().map(|(call, _)| call.as_str()).collect::<Vec<_>>(), vec!["PUT /rest/api/3/issue/WEB-2"]);
    assert!(sent[0].1.to_string().contains("my note"), "{}", sent[0].1);
    assert!(!sent[0].1.to_string().contains("big.zip"), "{}", sent[0].1);

    // Read back from Jira, it stays here once, with the list of what stays in Jira under it.
    assert_eq!(round(app, true).await, None);
    let now = description(app, "WEB-2");

    assert_eq!(now.matches("my note").count(), 1, "{now}");
    assert!(now.ends_with(&format!("\n\n## Attachments in Jira\n\n- [big.zip]({}/rest/api/3/attachment/content/100021) (26.0 MB)", setup.fake.base_url)), "{now}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_edited_here_gets_a_link_to_a_file_that_stays_in_jira() {
    let setup = connected(small(false)).await;
    let app = &setup.app;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");

    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { description: Some("Edited here".to_string()), ..Default::default() })
    })
    .unwrap();
    setup.fake.with(|upstream| {
        upstream.issue("WEB-2").attachments.push(("big.zip".to_string(), 26 * 1024 * 1024));
        upstream.retitle("WEB-2", "ada", "Cart, renamed in Jira");
    });

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // What was edited stays, and the file that cannot come is linked under it.
    assert_eq!(job["report"]["skipped"][0]["key"], "WEB-2", "{job}");
    assert_eq!(
        description(app, "WEB-2"),
        format!("Edited here\n\n## Attachments in Jira\n\n- [big.zip]({}/secure/attachment/100021/big.zip) (26.0 MB)", setup.fake.base_url)
    );

    // It still counts as edited here.
    setup.fake.with(|upstream| upstream.retitle("WEB-2", "ada", "Cart, renamed again"));
    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(job["report"]["skipped"][0]["key"], "WEB-2", "{job}");
    assert!(description(app, "WEB-2").starts_with("Edited here\n\n## Attachments in Jira"));
}

/// The small project as an import before TEAM-87 left it: Jira's file only listed under the
/// description. A download Jira refuses leaves the same; Jira goes on refusing until `allow`.
async fn imported_before(cloud: bool) -> Setup {
    let setup = connected(small(cloud)).await;

    setup.fake.with(|upstream| upstream.forbidden.push("attachment".to_string()));

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(
        notes(&job),
        vec!["WEB-2: “spec.pdf” stays in Jira: it could not be brought here (Jira refused access; the token's account may not be allowed to see this)"
            .to_string()]
    );
    assert_eq!(count(&setup.app, "SELECT count(*) FROM attachment"), 0);
    assert!(description(&setup.app, "WEB-2").contains("\n\n## Attachments in Jira\n\n- [spec.pdf]("));
    assert_eq!(count(&setup.app, "SELECT count(*) FROM jira_pending"), 0);

    setup
}

fn allow(setup: &Setup) {
    setup.fake.with(|upstream| upstream.forbidden.clear());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_imported_before_gets_its_files_with_the_next_read() {
    let setup = imported_before(false).await;
    let app = &setup.app;

    allow(&setup);

    // Jira left the issue alone: a read from the mark does not see it.
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);

    // The migration has the project read whole once, and the file comes, the list goes.
    assert!(text(app, "SELECT cursor FROM jira_project").is_some());
    sql(app, hub_mod_jira::FILES_FROM_JIRA);
    assert_eq!(text(app, "SELECT cursor FROM jira_project"), None);

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(description(app, "WEB-2"), "## Goal\n\nA **better** cart\n\n- fast\n- simple");
    assert_eq!(notes(&job), Vec::<String>::new());

    // Not edited here for it: Jira's next change of the issue is applied.
    setup.fake.with(|upstream| upstream.retitle("WEB-2", "ada", "Cart, renamed in Jira"));
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    assert_eq!(text(app, "SELECT summary FROM issue WHERE key = 'WEB-2'").as_deref(), Some("Cart, renamed in Jira"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_edited_here_gets_its_files_and_keeps_what_was_edited() {
    let setup = imported_before(false).await;
    let app = &setup.app;
    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");

    allow(&setup);
    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { summary: Some("Cart, edited here".to_string()), ..Default::default() })
    })
    .unwrap();
    setup.fake.with(|upstream| upstream.retitle("WEB-2", "ada", "Cart, renamed in Jira"));

    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    // Jira's change is not applied, but its file is added, and the list the import wrote goes.
    assert_eq!(job["report"]["skipped"][0]["key"], "WEB-2", "{job}");
    assert_eq!(text(app, "SELECT summary FROM issue WHERE key = 'WEB-2'").as_deref(), Some("Cart, edited here"));
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(description(app, "WEB-2"), "## Goal\n\nA **better** cart\n\n- fast\n- simple");

    // It still counts as edited here: Jira's next change is not applied either.
    setup.fake.with(|upstream| upstream.retitle("WEB-2", "ada", "Cart, renamed again"));
    let job = setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(job["report"]["skipped"][0]["key"], "WEB-2", "{job}");
    assert_eq!(text(app, "SELECT summary FROM issue WHERE key = 'WEB-2'").as_deref(), Some("Cart, edited here"));
    assert_eq!(files(app, "WEB-2").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_changes_going_to_jira_a_file_from_jira_is_not_sent_back() {
    let setup = imported_before(true).await;
    let app = &setup.app;
    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");

    switch_on(&setup).await;
    assert_eq!(count(app, "SELECT count(*) FROM attachment"), 0);
    writes(&setup);
    allow(&setup);
    sql(app, hub_mod_jira::FILES_FROM_JIRA);

    // Read from Jira: the file comes, and the list under the description goes, also where the
    // description kept here is put together with Jira's.
    assert_eq!(round(app, true).await, None);
    assert_eq!(files(app, "WEB-2"), vec![spec()]);
    assert_eq!(description(app, "WEB-2"), "## Goal\n\nA **better** cart\n\n- fast\n- simple");
    // Taking the list away is no edit for Jira.
    assert_eq!(round(app, false).await, None);
    assert_eq!(writes(&setup), Vec::<(String, Value)>::new());

    // An edit of the issue here goes to Jira; the file does not, nor the description.
    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { summary: Some("Cart, edited here".to_string()), ..Default::default() })
    })
    .unwrap();
    assert_eq!(round(app, false).await, None);
    let sent = writes(&setup);

    assert_eq!(sent.iter().map(|(call, _)| call.as_str()).collect::<Vec<_>>(), vec!["PUT /rest/api/3/issue/WEB-2"]);
    assert_eq!(sent[0].1["fields"], json!({ "summary": "Cart, edited here" }));
    setup.fake.with(|upstream| assert_eq!(upstream.issue("WEB-2").attachments, vec![("spec.pdf".to_string(), 204_800)]));
    assert_eq!(round(app, true).await, None);
    assert_eq!(writes(&setup), Vec::<(String, Value)>::new());
    assert_eq!(files(app, "WEB-2").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_changes_going_to_jira_a_description_edited_here_keeps_the_link_to_a_file_that_stays_in_jira() {
    let setup = connected(small(true)).await;
    let app = &setup.app;

    setup.fake.with(|upstream| upstream.issue("WEB-2").attachments.push(("big.zip".to_string(), 26 * 1024 * 1024)));
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let id: Id = count(app, "SELECT id FROM issue WHERE key = 'WEB-2'");
    let list = format!("## Attachments in Jira\n\n- [big.zip]({}/rest/api/3/attachment/content/100021) (26.0 MB)", setup.fake.base_url);

    assert!(description(app, "WEB-2").ends_with(&format!("\n\n{list}")), "{}", description(app, "WEB-2"));
    switch_on(&setup).await;
    writes(&setup);

    // Edited here, above the list; Jira changes the issue meanwhile, and does not take the edit.
    app.write(setup.admin.user.actor(), |tx| {
        hub_app::services::issues::update_issue(tx, id, &IssuePatch { description: Some(format!("Edited here\n\n{list}")), ..Default::default() })
    })
    .unwrap();
    setup.fake.with(|upstream| {
        upstream.retitle("WEB-2", "ada", "Cart, renamed in Jira");
        upstream.forbidden.push("PUT /issue/WEB-2".to_string());
    });

    // The read puts Jira's change together with the edit, which stays ahead (Jira was asked to
    // take it, and refused): the link stays.
    setup.fake.take_requests();
    round(app, true).await;
    assert!(setup.fake.take_requests().iter().any(|request| request.starts_with("PUT /rest/api/3/issue/WEB-2")));
    assert_eq!(text(app, "SELECT summary FROM issue WHERE key = 'WEB-2'").as_deref(), Some("Cart, renamed in Jira"));
    assert_eq!(description(app, "WEB-2"), format!("Edited here\n\n{list}"));

    // And after the next read.
    round(app, true).await;
    assert_eq!(description(app, "WEB-2"), format!("Edited here\n\n{list}"));
}

#[test]
fn a_link_through_atlassian_opens_on_the_site() {
    let api = "https://api.atlassian.com/ex/jira/97223a88";
    let site = "https://acme.atlassian.net";

    assert_eq!(hub_mod_jira::site_link(&format!("{api}/rest/api/3/attachment/content/10589"), api, site), format!("{site}/rest/api/3/attachment/content/10589"));
    // A list written before, through the gateway of another cloud id, or read from a file.
    assert_eq!(
        hub_mod_jira::site_link("https://api.atlassian.com/ex/jira/other/rest/api/3/attachment/content/7", "", site),
        format!("{site}/rest/api/3/attachment/content/7")
    );
    // Without the site there is no link that opens.
    assert_eq!(hub_mod_jira::site_link("https://api.atlassian.com/ex/jira/other/rest/api/3/attachment/content/7", "", ""), "");
    // On the site already, it stays as it is.
    assert_eq!(hub_mod_jira::site_link(&format!("{site}/secure/attachment/7/a.pdf"), site, site), format!("{site}/secure/attachment/7/a.pdf"));
    assert_eq!(hub_mod_jira::site_link("https://jira.example.com/secure/attachment/7/a.pdf", "", "https://jira.example.com"), "https://jira.example.com/secure/attachment/7/a.pdf");
}
