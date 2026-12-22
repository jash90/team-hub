//! Deliveries of Jira's dynamic webhooks (TEAM-57) at `/hooks/jira/events`: only one signed with
//! the instance's Atlassian app (HS256, its client secret, its client id as issuer, not run out) is
//! read; it marks the project of its own site's organization that it names, if that project is
//! tied to Jira (its changes sent there or not), and the next round of the worker reads that
//! project from Jira, and only that one.
mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use common::{atlassian, connected, other_company, person, small, test_app, Client, CLOUD_ID, SITE};
use http_body_util::BodyExt;
use hub_app::db::query_all;
use hub_app::services::orgs::FIRST_ORG;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::App;
use hub_core::{Id, Role};
use hub_mod_jira::{push, write_back};
use serde_json::{json, Value};
use tower::ServiceExt;

const OTHER_CLOUD: &str = "cloud-other";
const OTHER_SITE: &str = "https://other.atlassian.net";

/// HMAC-SHA256, as Atlassian signs a token.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};

    let mut block = [0u8; 64];

    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();

    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().to_vec()
}

/// A JWT with this header and these claims, its signature an HS256 one with `secret`.
fn jwt(header: &Value, claims: &Value, secret: &str) -> String {
    let signed = format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));

    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(hmac_sha256(secret.as_bytes(), signed.as_bytes())))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The claims of a delivery from the site `cloud_id`, as Atlassian sends them to the app.
fn claims(cloud_id: &str) -> Value {
    json!({ "iss": atlassian::CLIENT_ID, "iat": now() - 2, "exp": now() + 180, "context": { "cloudId": cloud_id } })
}

fn hs256() -> Value {
    json!({ "alg": "HS256", "typ": "JWT" })
}

/// The `Authorization` header of a delivery from the site `cloud_id`.
fn signed(cloud_id: &str) -> String {
    format!("Bearer {}", jwt(&hs256(), &claims(cloud_id), atlassian::CLIENT_SECRET))
}

fn issue_updated(key: &str) -> Value {
    let project = key.split('-').next().unwrap_or_default();

    json!({
        "timestamp": 1_800_000_000_000_i64,
        "webhookEvent": "jira:issue_updated",
        "issue": { "id": "10001", "key": key, "fields": { "summary": "Cart", "project": { "id": "10000", "key": project } } },
        "matchedWebhookIds": [1000],
    })
}

/// Sends a delivery with this `Authorization` header (none: without one) and body; the status and
/// the body of the answer.
async fn deliver_raw(app: &App, authorization: Option<&str>, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder().method("POST").uri("/hooks/jira/events").header("content-type", "application/json");

    if let Some(authorization) = authorization {
        request = request.header("authorization", authorization);
    }

    let response = common::hooks(app).oneshot(request.body(Body::from(body)).expect("a request")).await.expect("an answer");
    let status = response.status();

    (status, response.into_body().collect().await.expect("a body").to_bytes().to_vec())
}

async fn deliver(app: &App, authorization: Option<&str>, body: &Value) -> StatusCode {
    deliver_raw(app, authorization, body.to_string().into_bytes()).await.0
}

/// The projects here marked to be pulled, by their key here, and those a delivery named at all.
fn marked(app: &App) -> (Vec<String>, Vec<String>) {
    let rows: Vec<(String, bool, Option<String>)> = app
        .read(|connection| {
            query_all(
                connection,
                "SELECT p.key, j.pull_wanted, j.webhook_at FROM jira_project j JOIN project p ON p.id = j.project_id ORDER BY p.key",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .expect("a read");
    let wanted = rows.iter().filter(|(_, wanted, _)| *wanted).map(|(key, _, _)| key.clone()).collect();
    let heard = rows.iter().filter(|(_, _, at)| at.is_some()).map(|(key, _, _)| key.clone()).collect();

    (wanted, heard)
}

fn nothing_marked(app: &App) {
    assert_eq!(marked(app), (Vec::new(), Vec::new()));
}

fn forget_marks(app: &App) {
    app.db.write(|tx| Ok(tx.execute("UPDATE jira_project SET pull_wanted = 0, webhook_at = NULL", [])?)).expect("a write");
}

/// A project here with key `key` of `owner`'s organization, tied to Jira's project `remote` of the
/// site `site`, sending its changes there (`write_back`), following Jira's board `board`, with the
/// sprint and the version of Jira's with these ids.
fn tied(app: &App, owner: &Client, key: &str, remote: &str, site: &str, write_back: bool, board: Option<&str>, sprint: &str, version: &str) -> Id {
    let new = NewProject {
        key: key.to_string(),
        name: key.to_string(),
        description: String::new(),
        board_mode: None,
        is_private: false,
        lead_id: None,
        template: None,
        language: None,
    };

    app.write(owner.user.actor(), |tx| {
        let id = create_project(tx, &owner.user, &new)?.summary.id;

        tx.execute(
            "INSERT INTO jira_project (project_id, remote_key, base_url, write_back, write_back_by, remote_board) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (id, remote, site, write_back, owner.user.id, board),
        )?;
        tx.execute("INSERT INTO sprint (project_id, name) VALUES (?1, 'Sprint')", [id])?;
        tx.execute("INSERT INTO jira_sprint (project_id, remote_id, sprint_id) VALUES (?1, ?2, ?3)", (id, sprint, tx.last_insert_rowid()))?;
        tx.execute("INSERT INTO version (project_id, name) VALUES (?1, '1.0')", [id])?;
        tx.execute(
            "INSERT INTO jira_version (project_id, remote_id, version_id, snapshot) VALUES (?1, ?2, ?3, '{}')",
            (id, version, tx.last_insert_rowid()),
        )?;

        Ok(id)
    })
    .expect("a project tied to Jira")
}

/// Organization `org` connected to Atlassian's site `cloud_id` at `site`.
fn connect(app: &App, org: Id, cloud_id: &str, site: &str) {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, connected_at) VALUES (?1, 'connected', ?2, ?3, '2026-01-01')",
                (org, cloud_id, site),
            )?;
            Ok(())
        })
        .expect("a connection");
}

/// The instance's Atlassian app set up, and two companies connected to their own sites:
///
/// ```text
/// organization 1, site cloud-acme:  WEB  ← Jira's WEB, sending, board 7, sprint 41, version 10001
///                                   OPS  ← Jira's OPS, sending, sprint 50, version 10002
///                                   OLD  ← Jira's OLD, only read from Jira (not sending)
///                                   ELS  ← Jira's ELS of another site, sending
/// organization 2, site cloud-other: THEIRS ← its own Jira's WEB, sending, board 7, sprint 41, version 10001
/// ```
fn sites() -> App {
    let app = test_app();
    let first = person(&app, "Ada Admin", Role::Admin);
    let other = other_company(&app, "Olga Other");
    let key = app.config.secret_key;

    app.db
        .write(|tx| {
            hub_app::app::set_setting(tx, hub_app::services::atlassian::CLIENT_ID_SETTING, &atlassian::CLIENT_ID)?;
            hub_app::secrets::set_secret(tx, &key, hub_app::services::atlassian::CLIENT_SECRET, atlassian::CLIENT_SECRET)
        })
        .expect("the instance's Atlassian app");
    connect(&app, FIRST_ORG, CLOUD_ID, SITE);
    connect(&app, 2, OTHER_CLOUD, OTHER_SITE);
    tied(&app, &first, "WEB", "WEB", SITE, true, Some("7"), "41", "10001");
    tied(&app, &first, "OPS", "OPS", SITE, true, None, "50", "10002");
    tied(&app, &first, "OLD", "OLD", SITE, false, None, "60", "10003");
    tied(&app, &first, "ELS", "ELS", "https://elsewhere.atlassian.net", true, None, "70", "10004");
    tied(&app, &other, "THEIRS", "WEB", OTHER_SITE, true, Some("7"), "41", "10001");

    app
}

fn strings(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| key.to_string()).collect()
}

#[tokio::test]
async fn a_signed_delivery_marks_the_project_it_names_and_says_nothing_back() {
    let app = sites();
    let (status, body) = deliver_raw(&app, Some(&signed(CLOUD_ID)), issue_updated("WEB-2").to_string().into_bytes()).await;

    assert_eq!((status, body), (StatusCode::NO_CONTENT, Vec::new()));
    assert_eq!(marked(&app), (strings(&["WEB"]), strings(&["WEB"])));

    // The worker takes the mark once: the next round reads WEB, the one after only as usual.
    let web: Id = app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |row| row.get(0))?)).unwrap();

    assert_eq!(write_back::wanted(&app).unwrap(), vec![web]);
    assert_eq!(write_back::wanted(&app).unwrap(), Vec::<Id>::new());
    assert_eq!(marked(&app).1, strings(&["WEB"]), "when a delivery last named the project stays");

    // The scheme's name in any case.
    let lower = signed(CLOUD_ID).replacen("Bearer", "bearer", 1);
    assert_eq!(deliver(&app, Some(&lower), &issue_updated("OPS-1")).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app).0, strings(&["OPS"]));
}

#[tokio::test]
async fn a_delivery_whose_token_does_not_hold_is_refused_and_changes_nothing() {
    let app = sites();
    let body = issue_updated("WEB-2");
    let mut expired = claims(CLOUD_ID);
    expired["exp"] = json!(now() - 3600);
    expired["iat"] = json!(now() - 3800);
    let mut other_app = claims(CLOUD_ID);
    other_app["iss"] = json!("another-client");
    let mut no_expiry = claims(CLOUD_ID);
    no_expiry.as_object_mut().unwrap().remove("exp");
    let unsigned = format!("{}.{}.", URL_SAFE_NO_PAD.encode(json!({ "alg": "none" }).to_string()), URL_SAFE_NO_PAD.encode(claims(CLOUD_ID).to_string()));
    let bearer = |token: String| Some(format!("Bearer {token}"));

    let refused: Vec<(&str, Option<String>)> = vec![
        ("no Authorization", None),
        ("not a bearer", Some(format!("Basic {}", URL_SAFE_NO_PAD.encode("a:b")))),
        ("not a token", bearer("not-a-token".to_string())),
        ("forged: signed with another secret", bearer(jwt(&hs256(), &claims(CLOUD_ID), "a-guessed-secret"))),
        ("expired", bearer(jwt(&hs256(), &expired, atlassian::CLIENT_SECRET))),
        ("without an expiry", bearer(jwt(&hs256(), &no_expiry, atlassian::CLIENT_SECRET))),
        ("for another app", bearer(jwt(&hs256(), &other_app, atlassian::CLIENT_SECRET))),
        ("alg none, unsigned", bearer(unsigned)),
        // A correct HS256 signature under a header that says otherwise.
        ("alg none, signed", bearer(jwt(&json!({ "alg": "none" }), &claims(CLOUD_ID), atlassian::CLIENT_SECRET))),
        ("alg HS512", bearer(jwt(&json!({ "alg": "HS512" }), &claims(CLOUD_ID), atlassian::CLIENT_SECRET))),
        ("alg RS256", bearer(jwt(&json!({ "alg": "RS256" }), &claims(CLOUD_ID), atlassian::CLIENT_SECRET))),
    ];

    for (what, authorization) in refused {
        let (status, answer) = deliver_raw(&app, authorization.as_deref(), body.to_string().into_bytes()).await;
        let answer: Value = serde_json::from_slice(&answer).unwrap_or(Value::Null);

        assert_eq!(status, StatusCode::UNAUTHORIZED, "{what}");
        assert_eq!(answer["error"]["message"], hub_app::services::atlassian::NOT_SIGNED, "{what}");
        nothing_marked(&app);
    }

    // Without the app's secret there is nothing a token could be checked against.
    app.db.write(|tx| hub_app::secrets::clear_secret(tx, hub_app::services::atlassian::CLIENT_SECRET)).unwrap();
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &body).await, StatusCode::UNAUTHORIZED);
    nothing_marked(&app);
}

#[tokio::test]
async fn a_delivery_from_another_organizations_site_changes_only_that_organizations_project() {
    let app = sites();

    // Organization 2's site names its WEB: its THEIRS, never organization 1's WEB.
    assert_eq!(deliver(&app, Some(&signed(OTHER_CLOUD)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app), (strings(&["THEIRS"]), strings(&["THEIRS"])));
    forget_marks(&app);

    // And the other way round.
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app), (strings(&["WEB"]), strings(&["WEB"])));
    forget_marks(&app);

    // Organization 2 connected to organization 1's site as well, with a project of its own from
    // there tied to Jira's WEB: one delivery marks both organizations' projects, and THEIRS, of the
    // site organization 2 no longer has, stays alone.
    app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET cloud_id = ?1, site_url = ?2 WHERE org_id = 2", (CLOUD_ID, SITE))?)).unwrap();
    tied(&app, &other_company(&app, "Oskar Other"), "SHARED", "WEB", SITE, true, None, "80", "10005");
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app), (strings(&["SHARED", "WEB"]), strings(&["SHARED", "WEB"])));
    forget_marks(&app);
    app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET cloud_id = ?1, site_url = ?2 WHERE org_id = 2", (OTHER_CLOUD, OTHER_SITE))?)).unwrap();

    // A site nobody here is connected to, and one whose connection stopped working: the same
    // answer, and nothing stored.
    assert_eq!(deliver(&app, Some(&signed("cloud-unknown")), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);
    app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET state = 'broken' WHERE org_id = 2", [])?)).unwrap();
    assert_eq!(deliver(&app, Some(&signed(OTHER_CLOUD)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);
}

#[tokio::test]
async fn a_project_that_is_not_tied_or_not_known_is_left_alone() {
    let app = sites();

    for key in [
        // Nobody here has it.
        "NOPE-1",
        // Imported from another site with this key.
        "ELS-1",
    ] {
        assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated(key)).await, StatusCode::NO_CONTENT, "{key}");
        nothing_marked(&app);
    }

    // Only read from Jira, its changes not sent there: read all the same (TEAM-57).
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("OLD-1")).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app), (strings(&["OLD"]), strings(&["OLD"])));
    forget_marks(&app);

    // Let go of: no longer tied, nothing to mark.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM jira_project WHERE project_id = (SELECT id FROM project WHERE key = 'OLD')", [])?)).unwrap();
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("OLD-1")).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);

    // The module switched off for the project.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'jira' FROM project WHERE key = 'WEB'", [])?)).unwrap();
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);

    // A token that names no site.
    let mut no_site = claims(CLOUD_ID);
    no_site.as_object_mut().unwrap().remove("context");
    let authorization = format!("Bearer {}", jwt(&hs256(), &no_site, atlassian::CLIENT_SECRET));
    assert_eq!(deliver(&app, Some(&authorization), &issue_updated("OPS-1")).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);
}

#[tokio::test]
async fn a_delivery_to_an_organization_that_is_to_be_deleted_or_suspended_is_acknowledged_and_changes_nothing() {
    // Organization 2 is to be deleted (TEAM-63), or suspended (TEAM-178): nothing changes it, from
    // Jira either.
    for column in ["delete_after", "suspended_at"] {
        let app = sites();
        let mark = |value: &str| app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET {column} = {value} WHERE id = 2"), [])?)).unwrap();
        mark("'2099-01-01T00:00:00.000Z'");

        assert_eq!(deliver(&app, Some(&signed(OTHER_CLOUD)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT, "{column}");
        nothing_marked(&app);

        // Organization 1's projects are marked as before.
        assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
        assert_eq!(marked(&app), (strings(&["WEB"]), strings(&["WEB"])));
        forget_marks(&app);

        // Taken back, or restored, so are organization 2's.
        mark("NULL");
        assert_eq!(deliver(&app, Some(&signed(OTHER_CLOUD)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
        assert_eq!(marked(&app).0, strings(&["THEIRS"]), "{column}");
    }
}

#[tokio::test]
async fn sprint_and_version_events_mark_the_projects_that_have_them() {
    let app = sites();
    let cases = [
        // A sprint WEB has, made on a board none of them follows.
        (json!({ "webhookEvent": "sprint_started", "sprint": { "id": 41, "originBoardId": 99, "state": "active" } }), vec!["WEB"]),
        // A new sprint, on the board WEB follows.
        (json!({ "webhookEvent": "sprint_created", "sprint": { "id": 77, "originBoardId": 7, "state": "future" } }), vec!["WEB"]),
        (json!({ "webhookEvent": "sprint_closed", "sprint": { "id": 50, "originBoardId": 12 } }), vec!["OPS"]),
        (json!({ "webhookEvent": "jira:version_released", "version": { "id": "10002", "projectId": 10010, "name": "2.0" } }), vec!["OPS"]),
        (json!({ "webhookEvent": "jira:version_updated", "version": { "id": "10001", "projectId": 10000, "name": "1.0" } }), vec!["WEB"]),
        // Of a project that only reads Jira: read all the same.
        (json!({ "webhookEvent": "sprint_started", "sprint": { "id": 60 } }), vec!["OLD"]),
        (json!({ "webhookEvent": "jira:version_released", "version": { "id": "10003" } }), vec!["OLD"]),
        // Nobody's sprint, board or version.
        (json!({ "webhookEvent": "sprint_updated", "sprint": { "id": 88, "originBoardId": 99 } }), vec![]),
        (json!({ "webhookEvent": "jira:version_created", "version": { "id": "19999", "projectId": 10000 } }), vec![]),
        (json!({ "webhookEvent": "jira:version_released", "version": { "id": "10004" } }), vec![]),
    ];

    for (event, expected) in cases {
        assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &event).await, StatusCode::NO_CONTENT, "{event}");
        assert_eq!(marked(&app).0, strings(&expected), "{event}");
        forget_marks(&app);
    }

    // Organization 2 has sprint 41 and version 10001 of its own site, and follows board 7 there.
    let started = json!({ "webhookEvent": "sprint_started", "sprint": { "id": 41, "originBoardId": 7 } });
    assert_eq!(deliver(&app, Some(&signed(OTHER_CLOUD)), &started).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app).0, strings(&["THEIRS"]));
}

#[tokio::test]
async fn a_deleted_issue_and_what_is_not_about_a_project_are_acknowledged_and_ignored() {
    let app = sites();
    let deleted = json!({ "webhookEvent": "jira:issue_deleted", "issue": { "key": "WEB-2", "fields": { "project": { "key": "WEB" } } } });

    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &deleted).await, StatusCode::NO_CONTENT);
    nothing_marked(&app);

    for body in [b"not json".to_vec(), json!({ "webhookEvent": "board_updated", "board": { "id": 7 } }).to_string().into_bytes(), b"{}".to_vec()] {
        assert_eq!(deliver_raw(&app, Some(&signed(CLOUD_ID)), body).await.0, StatusCode::NO_CONTENT);
        nothing_marked(&app);
    }

    // A comment names the project of its issue.
    let comment = json!({ "webhookEvent": "comment_created", "issue": { "key": "OPS-4" }, "comment": { "id": "1" } });
    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &comment).await, StatusCode::NO_CONTENT);
    assert_eq!(marked(&app).0, strings(&["OPS"]));
}

#[tokio::test]
async fn an_oversized_delivery_is_not_read() {
    let app = sites();
    let mut big = issue_updated("WEB-2");
    big["issue"]["fields"]["description"] = json!("x".repeat(hub_mod_jira::webhook::MAX_DELIVERY_BYTES));

    assert_eq!(deliver(&app, Some(&signed(CLOUD_ID)), &big).await, StatusCode::PAYLOAD_TOO_LARGE);
    nothing_marked(&app);
}

/// The requests for a search of Jira's issues, among these.
fn searches(requests: &[String]) -> Vec<&String> {
    requests.iter().filter(|request| request.contains("/search")).collect()
}

#[tokio::test]
async fn a_delivery_leads_to_a_pull_of_only_that_project() {
    // Organization 1 is connected to Atlassian and keeps two projects of its Jira in sync: WEB, and
    // APP with one issue of its own.
    let mut upstream = small(true);
    let mut app_project = upstream.projects[0].clone();
    app_project.key = "APP".to_string();
    app_project.name = "App".to_string();
    app_project.boards.clear();
    app_project.sprints.clear();
    app_project.versions.clear();
    upstream.projects.push(app_project);
    let mut app_issue = upstream.issues.iter().find(|issue| issue.key == "WEB-9").cloned().expect("WEB-9");
    app_issue.key = "APP-1".to_string();
    upstream.issues.push(app_issue);
    let setup = connected(upstream).await;

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, SITE, "at-1");
    for key in ["WEB", "APP"] {
        setup.admin.import(json!({ "projectKey": key, "mode": "sync" })).await;

        // Keeping it in sync may start a job of its own: all of them are over first.
        for job in setup.admin.get("/jira/jobs").await.as_array().expect("jobs") {
            assert_eq!(setup.admin.finished(job).await["state"], "done", "{job}");
        }
    }

    // A delivery for one of WEB's issues comes; the worker's next round reads what it names.
    assert_eq!(deliver(&setup.app, Some(&signed(CLOUD_ID)), &issue_updated("WEB-2")).await, StatusCode::NO_CONTENT);
    setup.fake.take_requests();

    // Both were read from Jira just now, by the imports.
    let ids: Vec<Id> = setup.app.read(|connection| query_all(connection, "SELECT project_id FROM jira_project", [], |row| row.get(0))).unwrap();
    let just_now: HashMap<Id, std::time::Instant> = ids.iter().map(|id| (*id, std::time::Instant::now())).collect();
    let (app, pulled) = (setup.app.clone(), just_now.clone());
    let due = tokio::task::spawn_blocking(move || {
        let due = write_back::due_now(&app, &pulled);
        push::round(&app, &mut HashMap::new(), &|id| due.contains(&id)).unwrap();
        due
    })
    .await
    .unwrap();
    let requests = setup.fake.take_requests();

    assert_eq!(due.len(), 1);
    assert!(searches(&requests).iter().any(|request| request.contains("WEB")), "WEB was not read from Jira: {requests:?}");
    assert!(!requests.iter().any(|request| request.contains("APP")), "APP was read from Jira: {requests:?}");

    // Nothing named: a round reads nothing.
    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || {
        let due = write_back::due_now(&app, &just_now);
        assert_eq!(due, Vec::<Id>::new());
        push::round(&app, &mut HashMap::new(), &|id| due.contains(&id)).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(searches(&setup.fake.take_requests()), Vec::<&String>::new());
}
