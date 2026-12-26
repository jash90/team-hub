//! An owner deletes an organization with everything in it (TEAM-63). The request freezes it for a
//! week, its data readable and changed by nobody, while any owner can take it back; then the cleanup
//! deletes every row and file of it, in batches, carrying on after a stop. Organization 1 is never
//! deleted, other organizations lose nothing, and people who belonged to it alone keep their
//! accounts, in no organization. An account without a password that only it had goes with it
//! (TEAM-201).
//!
//! Its archives (`services::exports`) go with it, rows and files; none is made while it waits,
//! and its deletion is not asked for while one is being made.
//!
//! While it waits, what is each person's own still changes: their personal keys, mail preferences,
//! read notifications, password, GitHub link, a desktop app they decline, and their leaving it.
//!
//! Also the audit log's entries for a change of one's own role through `PATCH /api/me`, and for a
//! change of the role on the instance, which every organization of the person logs.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use common::{act_in, join_org, other_org, test_app, Client};
use http_body_util::BodyExt;
use hub_app::db::{query_all, query_one};
use hub_app::services::invitations::password_link_for_operator;
use hub_app::services::{exports, org_deletion};
use hub_app::services::retention::Removed;
use hub_app::services::schedule::Ticker;
use hub_app::{ApiError, ApiResult, App, Config, Module, ModuleMeta};
use hub_core::Id;
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

const OTHER: &str = "Other company";

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| query_one(connection, sql, params, |row| row.get(0))).unwrap().unwrap_or(0)
}

fn exec(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn ids(app: &App, sql: &str, params: impl rusqlite::Params) -> Vec<i64> {
    app.read(|connection| query_all(connection, sql, params, |row| row.get(0))).unwrap()
}

/// A week and a day from now: past the grace period of a deletion requested now.
fn week_later() -> DateTime<Utc> {
    Utc::now() + Duration::days(org_deletion::GRACE_DAYS + 1)
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

/// Every table with a column of this name.
fn tables_with(app: &App, column: &str) -> Vec<String> {
    app.read(|connection| {
        query_all(
            connection,
            "SELECT m.name FROM sqlite_master m WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'
               AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) c WHERE c.name = ?1) ORDER BY 1",
            [column],
            |row| row.get(0),
        )
    })
    .unwrap()
}

/// What is left anywhere in the database of organization `org`, of its projects and of its issues,
/// found by walking the schema, so that a table a module adds later is looked at too.
fn leftovers(app: &App, org: Id, projects: &[Id], issues: &[Id]) -> Vec<String> {
    let mut found = Vec::new();
    let (projects, issues) = (serde_json::to_string(projects).unwrap(), serde_json::to_string(issues).unwrap());
    let mut look = |what: String, rows: i64| {
        if rows > 0 {
            found.push(format!("{what}: {rows}"));
        }
    };

    for table in tables_with(app, "org_id") {
        look(format!("{table}.org_id"), count(app, &format!("SELECT count(*) FROM \"{table}\" WHERE org_id = ?1"), [org]));
    }

    for table in tables_with(app, "project_id") {
        look(format!("{table}.project_id"), count(app, &format!("SELECT count(*) FROM \"{table}\" WHERE project_id IN (SELECT value FROM json_each(?1))"), [&projects]));
    }

    for table in tables_with(app, "issue_id") {
        look(format!("{table}.issue_id"), count(app, &format!("SELECT count(*) FROM \"{table}\" WHERE issue_id IN (SELECT value FROM json_each(?1))"), [&issues]));
    }

    look(
        "link".to_string(),
        count(
            app,
            "SELECT count(*) FROM link WHERE (from_kind = 'issue' AND from_id IN (SELECT CAST(value AS TEXT) FROM json_each(?1)))
                OR (to_kind = 'issue' AND to_id IN (SELECT CAST(value AS TEXT) FROM json_each(?1)))",
            [&issues],
        ),
    );
    look("issue_fts".to_string(), count(app, "SELECT count(*) FROM issue_fts WHERE rowid IN (SELECT value FROM json_each(?1))", [&issues]));
    look("organization".to_string(), count(app, "SELECT count(*) FROM organization WHERE id = ?1", [org]));
    look("org_deletion_file".to_string(), count(app, "SELECT count(*) FROM org_deletion_file", []));
    look("foreign keys".to_string(), count(app, "SELECT count(*) FROM pragma_foreign_key_check", []));

    found
}

/// How many rows of organization 1 each table holds, its sessions aside (people of a deleted
/// organization move theirs there).
fn first_org_rows(app: &App) -> Vec<(String, i64)> {
    let mut rows: Vec<(String, i64)> = tables_with(app, "org_id")
        .into_iter()
        .filter(|table| table != "session")
        .map(|table| {
            let rows = count(app, &format!("SELECT count(*) FROM \"{table}\" WHERE org_id = 1"), []);
            (table, rows)
        })
        .collect();
    rows.push(("issue".to_string(), count(app, "SELECT count(*) FROM issue WHERE project_id IN (SELECT id FROM project WHERE org_id = 1)", [])));
    rows.push((
        "comment".to_string(),
        count(app, "SELECT count(*) FROM comment WHERE issue_id IN (SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 1)", []),
    ));

    rows
}

/// A write refused because the organization is to be deleted.
async fn refused_frozen(client: &mut Client, method: Method, path: &str, body: Option<Value>) {
    let (status, answer) = client.send(method.clone(), path, body).await;
    assert_eq!((status, code(&answer)), (StatusCode::LOCKED, org_deletion::FROZEN), "{method} {path}: {answer}");
}

/// A request with a raw body, as the browser sends a file.
async fn attach(client: &Client, key: &str) -> Value {
    let mut request = Request::builder().method(Method::POST).uri(format!("/api/issues/{key}/attachments"));

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    if let Some(csrf) = &client.csrf {
        request = request.header("x-csrf-token", csrf);
    }

    let request = request.header("content-type", "text/plain").header("x-filename", "notes.txt").body(Body::from(vec![b'a'; 64])).unwrap();
    let response = client.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();

    serde_json::from_slice(&bytes).unwrap()
}

/// Organization 1 with its owner, the instance's administrator, and project WEB; organization 2,
/// "Other company", with its owner Olga, Mia who belongs to it alone, Kai who belongs to both and
/// acts in it, and project OTH with issue OTH-1.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    mia: Client,
    kai: Client,
    olga_id: Id,
    mia_id: Id,
    kai_id: Id,
}

async fn scene_with(modules: Vec<Arc<dyn Module>>) -> Scene {
    scene_in(test_app(modules)).await
}

async fn scene_in(app: App) -> Scene {
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let (mia, mia_id) = olga.member("Mia Member", "mia@other.example").await;
    let (_, kai_id) = admin.member("Kai Both", "kai@both.example").await;
    join_org(&app, 2, kai_id);
    let mut kai = Client::new(admin.router.clone());
    kai.post("/api/login", json!({ "email": "kai@both.example", "password": "long enough" })).await;
    act_in(&app, kai_id, 2);
    kai.get("/api/bootstrap").await;

    Scene { app, admin, olga, mia, kai, olga_id, mia_id, kai_id }
}

async fn scene() -> Scene {
    scene_with(modules()).await
}

#[tokio::test]
async fn only_an_owner_asks_typing_the_name_and_never_for_the_first_organization() {
    let mut s = scene().await;

    let (status, answer) = s.mia.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a member who is no owner: {answer}");

    let (status, _) = s.olga.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": "Other" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the name has to be typed as it is");

    let first = s.admin.get("/api/org").await["name"].as_str().unwrap().to_string();
    let (status, answer) = s.admin.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": first }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "organization 1 is never deleted: {answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("first organization"), "{answer}");

    assert!(s.olga.get("/api/org").await.get("deletion").is_none());
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE delete_after IS NOT NULL", []), 0);
}

#[tokio::test]
async fn a_request_freezes_the_organization_until_an_owner_takes_it_back() {
    let mut s = scene().await;
    let token = s.mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(s.admin.router.clone());
    script.bearer = Some(token);

    let deletion = s.olga.post("/api/org/deletion", json!({ "confirm": format!("  {OTHER} ") })).await;
    let after = DateTime::parse_from_rfc3339(deletion["deleteAfter"].as_str().unwrap()).unwrap().with_timezone(&Utc);
    assert!((after - Utc::now() - Duration::days(7)).num_minutes().abs() < 5, "a week from now: {deletion}");
    assert_eq!(deletion["requestedBy"], "Olga Other");

    // Everybody in it sees that it is to be deleted, and when.
    assert_eq!(s.mia.get("/api/bootstrap").await["org"]["deletion"]["deleteAfter"], deletion["deleteAfter"]);
    let mine = s.kai.get("/api/me/orgs").await;
    assert!(mine.as_array().unwrap().iter().any(|org| org["id"] == 2 && org["deleteAfter"] == deletion["deleteAfter"]), "{mine}");
    // And so does the instance's administrator, with its storage.
    let instance = s.admin.get("/api/admin/orgs").await;
    let listed = instance["organizations"].as_array().unwrap();
    assert!(listed.iter().any(|org| org["orgId"] == 2 && org["deleteAfter"] == deletion["deleteAfter"]), "{instance}");
    assert!(listed.iter().any(|org| org["orgId"] == 1 && org.get("deleteAfter").is_none()), "{instance}");

    // It is read as before, and nobody writes to it: an owner, a member, an API token, a module.
    assert_eq!(s.mia.get("/api/issues/OTH-1").await["summary"], "Other problem");
    refused_frozen(&mut s.olga, Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "One more" }))).await;
    refused_frozen(&mut s.mia, Method::PATCH, "/api/issues/OTH-1", Some(json!({ "summary": "Changed" }))).await;
    refused_frozen(&mut s.olga, Method::PATCH, "/api/org", Some(json!({ "name": "Renamed" }))).await;
    refused_frozen(&mut script, Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "By script" }))).await;
    // Through the agents' endpoint, what reads answers and what writes is refused.
    let call = |name: &str, arguments: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let listed = s.mia.post("/api/m/agents/mcp", call("list_projects", json!({}))).await;
    assert_eq!(listed["result"]["isError"], false, "{listed}");
    let created = s.mia.post("/api/m/agents/mcp", call("create_issue", json!({ "projectKey": "OTH", "summary": "By an agent" }))).await;
    assert_eq!(created["result"]["isError"], true, "{created}");
    assert!(created.to_string().contains("can only be read"), "{created}");
    // An owner's own name changes, the form sending their role as it is.
    s.olga.patch("/api/me", json!({ "name": "Olga Renamed", "orgRole": "owner" })).await;
    s.olga.patch("/api/me", json!({ "name": "Olga Other" })).await;
    // Their own role does not, through their own account.
    let (status, _) = s.olga.send(Method::PATCH, "/api/me", Some(json!({ "orgRole": "member" }))).await;
    assert_eq!(status, StatusCode::LOCKED);
    assert_eq!(count(&s.app, "SELECT count(*) FROM issue WHERE project_id = (SELECT id FROM project WHERE key = 'OTH')", []), 1);
    // A request to join it with its code does nothing.
    exec(&s.app, "UPDATE organization SET join_code = 'other-code' WHERE id = 2", []);
    let (status, _) = s.admin.send(Method::POST, "/api/org/join", Some(json!({ "code": "other-code" }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request WHERE org_id = 2", []), 0);

    // Another organization goes on as before; switching to it and revoking a token go through.
    s.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Still works" })).await;
    let token_id = s.mia.get("/api/me/tokens").await[0]["id"].as_i64().unwrap();
    s.mia.delete(&format!("/api/me/tokens/{token_id}")).await;
    s.kai.post("/api/session/org", json!({ "orgId": 1 })).await;
    s.kai.post("/api/session/org", json!({ "orgId": 2 })).await;

    // A member does not take it back; the cleanup does not delete it before the week is over.
    assert_eq!(s.mia.refused(Method::DELETE, "/api/org/deletion", None).await, StatusCode::FORBIDDEN);
    assert_eq!(org_deletion::run_due(&s.app, Utc::now() + Duration::days(6)).unwrap(), Vec::<Id>::new());
    assert_eq!(count(&s.app, "SELECT count(*) FROM project WHERE key = 'OTH'", []), 1);

    // An owner takes it back, and it is changed again as before.
    let org = s.olga.delete("/api/org/deletion").await;
    assert!(org.get("deletion").is_none(), "{org}");
    s.olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "One more" })).await;
    assert_eq!(s.olga.refused(Method::DELETE, "/api/org/deletion", None).await, StatusCode::CONFLICT, "nothing to take back");
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new(), "taken back, it is not deleted");

    // The log says who asked and who took it back; organization 1's says nothing of it.
    let log = s.olga.get("/api/org/audit").await;
    let entries: Vec<&Value> = log["entries"].as_array().unwrap().iter().filter(|entry| entry["kind"].as_str().unwrap().starts_with("org.")).collect();
    let kinds: Vec<&str> = entries.iter().map(|entry| entry["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["org.deletion_cancelled", "org.deletion_requested"], "{log}");
    assert_eq!(entries[1]["actorName"], "Olga Other");
    assert_eq!(entries[1]["detail"]["deleteAfter"], deletion["deleteAfter"]);
    let first = s.admin.get("/api/org/audit").await;
    assert!(!first.to_string().contains("org.deletion"), "{first}");
}

/// Asks, as Olga, for organization 2 to be deleted.
async fn freeze_other(s: &mut Scene) {
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND delete_after IS NOT NULL", []), 1);
}

#[tokio::test]
async fn what_is_the_account_s_own_changes_while_its_organization_waits_and_the_organization_does_not() {
    let mut s = scene().await;
    let mia_id = s.mia_id;
    let note = "INSERT INTO notification (user_id, kind, text, created_at, org_id) VALUES (?1, 'note', 'News', '2026-01-01', 2)";
    exec(&s.app, note, [mia_id]);
    exec(&s.app, note, [mia_id]);
    exec(&s.app, note, [mia_id]);
    exec(&s.app, note, [s.olga_id]);
    let first_note = ids(&s.app, "SELECT id FROM notification WHERE user_id = ?1 ORDER BY id", [mia_id])[0];
    let router = s.admin.router.clone();
    let anonymous = || Client::new(router.clone());
    let declined = anonymous().post("/api/desktop/pairings", json!({ "name": "Mia's laptop" })).await;
    let approved = anonymous().post("/api/desktop/pairings", json!({ "name": "Mia's desktop" })).await;
    let approved_before = anonymous().post("/api/desktop/pairings", json!({ "name": "Mia's tablet" })).await;
    s.mia.post(&format!("/api/desktop/pairings/{}/approve", approved_before["code"].as_str().unwrap()), json!({})).await;
    let github_link = "INSERT INTO gh_user_link (user_id, github_user_id, login, expires_at, refresh_expires_at, linked_at)
                       VALUES (?1, 4242, 'mia-gh', '2030-01-01', '2030-01-01', '2026-01-01')";
    exec(&s.app, github_link, [mia_id]);
    exec(&s.app, "UPDATE user SET github_login = 'mia-gh' WHERE id = ?1", [mia_id]);
    freeze_other(&mut s).await;

    // Her personal keys: set and removed again.
    let key = format!("user:{mia_id}:anthropic_api_key");
    s.mia.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-mia-0001" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM secret WHERE name = ?1", [&key]), 1);
    s.mia.delete("/api/me/keys/anthropic_api_key").await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM secret WHERE name = ?1", [&key]), 0);

    // What mail she gets, and in which language.
    s.mia.patch("/api/me/mail", json!({ "language": "pl", "kinds": { "assigned": "off" } })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM mail_preference WHERE user_id = ?1 AND kind = 'assigned' AND delivery = 'off'", [mia_id]), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE id = ?1 AND language = 'pl'", [mia_id]), 1);

    // Her notifications, one and then all of them; Olga's stays unread.
    s.mia.post("/api/notifications/read", json!({ "id": first_note })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM notification WHERE user_id = ?1 AND read_at IS NOT NULL", [mia_id]), 1);
    s.mia.post("/api/notifications/read", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM notification WHERE user_id = ?1 AND read_at IS NULL", [mia_id]), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM notification WHERE user_id = ?1 AND read_at IS NULL", [s.olga_id]), 1);

    // Her password, through her account.
    s.mia.patch("/api/me", json!({ "password": "a new password", "currentPassword": "long enough" })).await;
    let mut again = anonymous();
    again.post("/api/login", json!({ "email": "mia@other.example", "password": "a new password" })).await;

    // A desktop app's request is declined; one is not connected, as no API token is made.
    s.mia.post(&format!("/api/desktop/pairings/{}/decline", declined["code"].as_str().unwrap()), json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM desktop_pairing WHERE name = 'Mia''s laptop'", []), 0);
    refused_frozen(&mut s.mia, Method::POST, &format!("/api/desktop/pairings/{}/approve", approved["code"].as_str().unwrap()), Some(json!({}))).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM desktop_pairing WHERE name = 'Mia''s desktop' AND user_id IS NULL", []), 1);
    refused_frozen(&mut s.mia, Method::POST, "/api/me/tokens", Some(json!({ "name": "script" }))).await;
    // Nor does the app she said yes to before the freeze collect one now.
    let collect = format!("/api/desktop/pairings/{}/token", approved_before["id"].as_str().unwrap());
    let (status, _) = anonymous().send(Method::POST, &collect, Some(json!({ "secret": approved_before["secret"] }))).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(count(&s.app, "SELECT count(*) FROM api_token WHERE user_id = ?1", [mia_id]), 0);

    // Her GitHub account: unlinked, and linking gets past the freeze to the missing app.
    assert_eq!(s.mia.delete("/api/m/github/me/link").await["linked"], false);
    assert_eq!(count(&s.app, "SELECT count(*) FROM gh_user_link WHERE user_id = ?1", [mia_id]), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE id = ?1 AND github_login IS NULL", [mia_id]), 1);
    assert_eq!(s.mia.refused(Method::POST, "/api/m/github/me/link", Some(json!({}))).await, StatusCode::CONFLICT, "no app to link through");

    // What belongs to the organization stays as it is, her own saved filter as well.
    refused_frozen(&mut s.mia, Method::POST, "/api/filters", Some(json!({ "name": "Mine", "query": "assignee = currentUser()", "shared": false }))).await;
    refused_frozen(&mut s.mia, Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "One more" }))).await;
    refused_frozen(&mut s.olga, Method::DELETE, &format!("/api/users/{mia_id}/membership"), None).await;
    let (status, _) = s.mia.send(Method::PATCH, "/api/me", Some(json!({ "active": false }))).await;
    assert_eq!(status, StatusCode::LOCKED, "whether she is active belongs to the organization");
    assert_eq!(count(&s.app, "SELECT count(*) FROM filter WHERE org_id = 2", []), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM issue WHERE project_id = (SELECT id FROM project WHERE key = 'OTH')", []), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND active = 1", [mia_id]), 1);
}

#[tokio::test]
async fn somebody_leaves_an_organization_that_waits_for_its_deletion_and_its_last_owner_stays_to_take_it_back() {
    let mut s = scene().await;
    freeze_other(&mut s).await;

    // Kai leaves it, and his session goes on in organization 1.
    s.kai.post("/api/org/leave", json!({})).await;
    assert_eq!(s.kai.get("/api/bootstrap").await["org"]["id"], 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", [s.kai_id]), 0);

    // Mia, in it alone, leaves it for no organization.
    s.mia.post("/api/org/leave", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE user_id = ?1", [s.mia_id]), 0);

    // Its last owner does not, and takes the deletion back.
    assert_eq!(s.olga.refused(Method::POST, "/api/org/leave", Some(json!({}))).await, StatusCode::CONFLICT);
    assert!(s.olga.delete("/api/org/deletion").await.get("deletion").is_none());
}

#[tokio::test]
async fn an_organization_that_holds_the_last_administrator_of_the_instance_is_not_deleted() {
    let mut s = scene().await;
    let only_mia_administers = |app: &App, mia: Id| {
        exec(app, "UPDATE user SET role = CASE WHEN id = ?1 THEN 'admin' ELSE 'member' END", [mia]);
    };
    only_mia_administers(&s.app, s.mia_id);

    let (status, answer) = s.olga.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("last administrator"), "{answer}");

    // With an administrator in organization 1 it is asked for; who administers changes in the week.
    exec(&s.app, "UPDATE user SET role = 'admin' WHERE email = 'admin@example.com'", []);
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    only_mia_administers(&s.app, s.mia_id);

    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new(), "it waits");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", [s.mia_id]), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND deleting_since IS NULL", []), 1, "and has not started");

    exec(&s.app, "UPDATE user SET role = 'admin' WHERE email = 'admin@example.com'", []);
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);
}

#[tokio::test]
async fn administrators_of_organizations_that_are_to_be_deleted_do_not_keep_another_from_holding_the_last_one() {
    let mut s = scene().await;
    // Organization 3, whose owner Theo belongs to it alone.
    let theo_id = s.admin.post("/api/users", json!({ "name": "Theo Third", "email": "theo@third.example", "password": "long enough" })).await["id"]
        .as_i64()
        .unwrap();
    exec(&s.app, "INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third company', 'third', '2026-01-01')", []);
    exec(&s.app, "UPDATE org_member SET org_id = 3, role = 'owner' WHERE user_id = ?1", [theo_id]);
    let mut theo = Client::new(s.admin.router.clone());
    theo.post("/api/login", json!({ "email": "theo@third.example", "password": "long enough" })).await;
    // The instance's administrators are Mia, in organization 2 alone, and Theo, in 3 alone.
    exec(&s.app, "UPDATE user SET role = CASE WHEN id IN (?1, ?2) THEN 'admin' ELSE 'member' END", [s.mia_id, theo_id]);

    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    let (status, answer) = theo.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": "Third company" }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "Mia's organization is to be deleted: {answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("last administrator"), "{answer}");

    // Both asked for before the roles changed: neither goes while the other is to go as well.
    exec(&s.app, "UPDATE organization SET delete_after = (SELECT delete_after FROM organization WHERE id = 2) WHERE id = 3", []);
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new());
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id IN (2, 3) AND deleting_since IS NULL", []), 2);

    exec(&s.app, "UPDATE user SET role = 'admin' WHERE email = 'admin@example.com'", []);
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2, 3]);
}

#[tokio::test]
async fn a_busy_import_holds_the_request_back() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO jira_job (kind, project_key, state, step, created_at, org_id) VALUES ('import', 'JIR', 'running', 'issues', '2027-01-01', 2)", []);

    let (status, answer) = s.olga.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("Jira import"), "{answer}");
}

#[tokio::test]
async fn after_the_week_everything_of_the_organization_goes_and_nothing_of_another() {
    let mut s = scene().await;
    let web_file = attach(&s.admin, "WEB-1").await;
    let oth_file = attach(&s.olga, "OTH-1").await;
    s.mia.post("/api/issues/OTH-1/comments", json!({ "body": "Seen it, @Olga Other" })).await;
    s.olga.post("/api/filters", json!({ "name": "Mine", "query": "assignee = currentUser()", "shared": true })).await;
    s.mia.post("/api/me/tokens", json!({ "name": "script" })).await;
    exec(
        &s.app,
        "INSERT INTO e2e_run (project_id, format, status, started_at, created_at)
         SELECT id, 'json', 'passed', '2027-01-01T00:00:00.000Z', '2027-01-01T00:00:00.000Z' FROM project WHERE key = 'OTH'",
        [],
    );
    let run = count(&s.app, "SELECT max(id) FROM e2e_run", []);
    let run_dir = s.app.config.data_dir.join("e2e-artifacts").join(run.to_string());
    std::fs::create_dir_all(&run_dir).unwrap();
    std::fs::write(run_dir.join("video.webm"), b"recording").unwrap();
    // A test file of its project (TEAM-89), which an upload step of a scenario uploads: the step goes
    // before the file it names, and the file from disk.
    let oth = count(&s.app, "SELECT id FROM project WHERE key = 'OTH'", []);
    let test_file = s.app.config.data_dir.join("e2e-test-files").join(oth.to_string()).join("othtestfile01");
    std::fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    std::fs::write(&test_file, b"merger").unwrap();
    exec(&s.app, "INSERT INTO e2e_test_file (project_id, name, mime, size, sha256, stored, created_at) VALUES (?1, 'merger.pdf', 'application/pdf', 6, 'x', 'othtestfile01', '2027-01-01')", [oth]);
    exec(&s.app, "INSERT INTO e2e_library_step (project_id, kind, title, instruction, created_at, updated_at) VALUES (?1, 'upload', 'Wczytaj plik {plik}', 'Upload', '2027-01-01', '2027-01-01')", [oth]);
    exec(&s.app, "INSERT INTO e2e_library_scenario (project_id, name, created_at, updated_at) VALUES (?1, 'Merger', '2027-01-01', '2027-01-01')", [oth]);
    exec(
        &s.app,
        "INSERT INTO e2e_library_scenario_step (scenario_id, position, step_id, test_file_id)
         SELECT c.id, 1, l.id, f.id FROM e2e_library_scenario c, e2e_library_step l, e2e_test_file f WHERE c.project_id = ?1 AND l.project_id = ?1 AND f.project_id = ?1",
        [oth],
    );
    assert_eq!(count(&s.app, "SELECT used_bytes FROM e2e_storage WHERE org_id = 2", []), 6);
    let export = s.app.config.data_dir.join("exports").join("2");
    std::fs::create_dir_all(&export).unwrap();
    std::fs::write(export.join("archive.zip"), b"zip").unwrap();
    let attachment = |file: &Value| s.app.config.attachments_dir().join(count_path(&s.app, file["id"].as_i64().unwrap()));
    let (web_path, oth_path) = (attachment(&web_file), attachment(&oth_file));
    assert!(web_path.exists() && oth_path.exists());

    // Its connections: a claimed GitHub installation, Atlassian with its sealed tokens, and its identity provider.
    exec(
        &s.app,
        "INSERT INTO gh_installation (id, account_login, account_type, org_id, claimed_by, claimed_at, created_at, updated_at)
         VALUES (77, 'other-co', 'Organization', 2, ?1, '2027-01-01', '2027-01-01', '2027-01-01')",
        [s.olga_id],
    );
    exec(&s.app, "INSERT INTO atlassian_connection (org_id, state, connected_at) VALUES (2, 'connected', '2027-01-01')", []);
    exec(&s.app, "INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at) VALUES (2, 'atlassian.access_token', x'00', x'00', 'abcd', '2027-01-01')", []);
    exec(&s.app, "INSERT INTO org_sso (org_id, issuer, client_id, updated_at) VALUES (2, 'https://login.example', 'c', '2027-01-01')", []);
    exec(&s.app, "INSERT INTO org_domain (org_id, domain, proof_token, verified_at) VALUES (2, 'other.example', 'p', '2027-01-01')", []);
    exec(&s.app, "INSERT INTO sso_sign_in (state_hash, browser_hash, org_id, nonce, verifier, created_at) VALUES ('s', 'b', 2, 'n', 'v', '2027-01-01')", []);
    for table in ["gh_installation", "atlassian_connection", "org_secret", "org_sso", "org_domain", "sso_sign_in"] {
        assert_eq!(count(&s.app, &format!("SELECT count(*) FROM {table} WHERE org_id = 2"), []), 1, "{table}");
    }

    let projects = ids(&s.app, "SELECT id FROM project WHERE org_id = 2", []);
    let issues = ids(&s.app, "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2", []);
    let before = first_org_rows(&s.app);
    let olga_session = s.olga.clone();
    let kai_before = s.kai.clone();

    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);

    assert_eq!(leftovers(&s.app, 2, &projects, &issues), Vec::<String>::new());
    assert!(!oth_path.exists() && !run_dir.exists() && !export.exists() && !test_file.exists(), "its files go from disk");
    assert!(web_path.exists(), "another organization's files stay");
    assert_eq!(first_org_rows(&s.app), before, "organization 1 loses nothing");
    assert_eq!(s.admin.get("/api/issues/WEB-1").await["summary"], "Checkout fails");

    // Who belonged to it alone keeps the account, in no organization: where a new account starts.
    for (client, id) in [(olga_session, s.olga_id), (s.mia.clone(), s.mia_id)] {
        let mut client = client;
        let boot = client.get("/api/bootstrap").await;
        assert!(boot["lobby"].is_object() && boot["user"].is_null(), "an open session lands in the lobby: {boot}");
        assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE id = ?1", [id]), 1);
    }
    let mut again = Client::new(s.admin.router.clone());
    again.post("/api/login", json!({ "email": "mia@other.example", "password": "long enough" })).await;
    assert!(again.get("/api/bootstrap").await["lobby"].is_object(), "and signs in to it");

    // A page still open on it sends no write to the organization the session moved to.
    let mut stale = kai_before.clone();
    let (status, answer) = stale.send(Method::POST, "/api/issues", Some(json!({ "projectKey": "WEB", "summary": "From the old page" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(count(&s.app, "SELECT count(*) FROM issue WHERE summary = 'From the old page'", []), 0);

    // Who belongs to another one too keeps that, and their session acts there now.
    let boot = s.kai.get("/api/bootstrap").await;
    assert_eq!(boot["org"]["id"], 1, "{boot}");
    assert_ne!(boot["csrf"].as_str(), kai_before.csrf.as_deref(), "with a new CSRF token");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE user_id = ?1 AND org_id = 1 AND active = 1", [s.kai_id]), 1);

    // Running it again changes nothing.
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new());
}

/// A scenario of the step library uses a step of it by a foreign key without ON DELETE (TEAM-84):
/// SQLite checks such a key at the end of the statement, so the project's deletion takes the
/// scenario and the step together, and the job-keyed copies of a run go with the jobs. The passwords
/// of the projects' test accounts and the former account secrets go with them too (TEAM-89).
#[tokio::test(flavor = "multi_thread")]
async fn the_scenarios_of_the_step_library_and_their_runs_go_with_their_organization() {
    let mut s = scene().await;
    let at = "'2027-01-01T00:00:00.000Z'";
    for sql in [
        format!("INSERT INTO e2e_library_step (project_id, kind, title, instruction, created_at, updated_at) SELECT id, 'act', 'Pay', 'Pay', {at}, {at} FROM project WHERE key = 'OTH'"),
        format!("INSERT INTO e2e_library_scenario (project_id, name, created_at, updated_at) SELECT id, 'Checkout', {at}, {at} FROM project WHERE key = 'OTH'"),
        "INSERT INTO e2e_library_scenario_step (scenario_id, position, step_id) SELECT max(c.id), 1, max(s.id) FROM e2e_library_scenario c, e2e_library_step s".to_string(),
        format!(
            "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind) SELECT id, 'succeeded', '', '', 'on', 'on', {}, {at}, 'scenario-run' FROM project WHERE key = 'OTH'",
            s.olga_id
        ),
        "INSERT INTO e2e_library_scenario_run (job_id, scenario_id) SELECT max(j.id), max(c.id) FROM e2e_job j, e2e_library_scenario c".to_string(),
        "INSERT INTO e2e_library_run_step (job_id, position, step_id, step_version, title, status) SELECT max(j.id), 1, max(s.id), 1, 'Pay', 'passed' FROM e2e_job j, e2e_library_step s".to_string(),
        "INSERT INTO e2e_former_account_secret (project_id, name) SELECT id, 'OLD_USER' FROM project WHERE key = 'OTH'".to_string(),
        "INSERT INTO secret (name, nonce, sealed, hint, updated_at) SELECT 'e2e-account:' || id || ':admin', x'00', x'00', '', '' FROM project WHERE key = 'OTH'".to_string(),
        // The scenario expects a test file as its result, and its run was checked against it (TEAM-89):
        // the file goes before the scenario that names it.
        format!("INSERT INTO e2e_test_file (project_id, name, mime, size, sha256, stored, created_at) SELECT id, 'receipt.pdf', 'application/pdf', 3, 'x', 'othreceipt01', {at} FROM project WHERE key = 'OTH'"),
        "UPDATE e2e_library_scenario SET expected_file_id = (SELECT max(id) FROM e2e_test_file), download_position = 1".to_string(),
        "INSERT INTO e2e_scenario_run_check (job_id, expected_file_id, expected_name, expected_sha256, expected_stored, download_position, outcome)
         SELECT max(j.id), max(f.id), 'receipt.pdf', 'x', 'othreceipt01', 1, 'matches' FROM e2e_job j, e2e_test_file f".to_string(),
    ] {
        exec(&s.app, &sql, []);
    }
    let tables = [
        "e2e_library_step",
        "e2e_library_scenario",
        "e2e_library_scenario_step",
        "e2e_library_scenario_run",
        "e2e_library_run_step",
        "e2e_former_account_secret",
        "e2e_test_file",
        "e2e_scenario_run_check",
    ];
    assert_eq!(count(&s.app, "SELECT count(*) FROM secret WHERE substr(name, 1, 12) = 'e2e-account:'", []), 1);
    for table in tables {
        assert_eq!(count(&s.app, &format!("SELECT count(*) FROM {table}"), []), 1, "{table}");
    }
    let projects = ids(&s.app, "SELECT id FROM project WHERE org_id = 2", []);
    let issues = ids(&s.app, "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2", []);

    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);

    assert_eq!(leftovers(&s.app, 2, &projects, &issues), Vec::<String>::new());
    for table in tables {
        assert_eq!(count(&s.app, &format!("SELECT count(*) FROM {table}"), []), 0, "{table}");
    }
    assert_eq!(count(&s.app, "SELECT count(*) FROM secret WHERE substr(name, 1, 12) = 'e2e-account:'", []), 0);
}

/// The stored name of attachment `id`.
fn count_path(app: &App, id: Id) -> String {
    app.read(|connection| query_one(connection, "SELECT path FROM attachment WHERE id = ?1", [id], |row| row.get::<_, String>(0))).unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_of_every_module_goes_with_its_organization() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(true).await;

    // The demo is organization 1's: everything of it becomes organization 2's, and organization 1
    // starts again with its owner and a project of its own.
    app.db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Demo company', 'demo', '2026-01-01')", [])?;
            let tables: Vec<String> = query_all(
                tx,
                "SELECT m.name FROM sqlite_master m WHERE m.type = 'table' AND m.name NOT IN ('organization', 'org_deletion_file') AND m.name NOT LIKE 'sqlite_%'
                   AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) c WHERE c.name = 'org_id')",
                [],
                |row| row.get(0),
            )?;

            for table in tables {
                tx.execute(&format!("UPDATE \"{table}\" SET org_id = 2 WHERE org_id = 1"), [])?;
            }

            tx.execute("INSERT INTO org_member (org_id, user_id, role, active, created_at) SELECT 1, user_id, 'owner', 1, created_at FROM org_member WHERE org_id = 2 AND role = 'owner'", [])?;
            Ok(())
        })
        .unwrap();
    admin.post("/api/session/org", json!({ "orgId": 1 })).await;
    admin.post("/api/projects", json!({ "key": "KEEP", "name": "Kept" })).await;
    admin.post("/api/issues", json!({ "projectKey": "KEEP", "summary": "Stays" })).await;
    admin.post("/api/session/org", json!({ "orgId": 2 })).await;

    let projects = ids(&app, "SELECT id FROM project WHERE org_id = 2", []);
    let issues = ids(&app, "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2", []);
    assert!(projects.len() > 1 && issues.len() > 10, "the demo has something to delete");
    for table in ["wiki_page", "event", "comment"] {
        assert!(count(&app, &format!("SELECT count(*) FROM {table}"), []) > 0, "the demo has {table}");
    }

    admin.post("/api/org/deletion", json!({ "confirm": "Demo company" })).await;
    assert_eq!(org_deletion::run_due(&app, week_later()).unwrap(), vec![2]);

    assert_eq!(leftovers(&app, 2, &projects, &issues), Vec::<String>::new());
    assert_eq!(count(&app, "SELECT count(*) FROM wiki_page", []), 0, "every page of the demo was its");
    assert_eq!(count(&app, "SELECT count(*) FROM wiki_fts", []), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM link WHERE from_kind = 'page' OR to_kind = 'page'", []), 0);
    assert_eq!(admin.get("/api/bootstrap").await["org"]["id"], 1, "its owner acts in the organization they still have");
    assert_eq!(admin.get("/api/issues/KEEP-1").await["summary"], "Stays");
}

/// How many rows of organization 1 each module table without an `org_id` of its own holds: rows
/// the deletion of another organization reaches only through a project, run, repository or space.
fn first_org_module_rows(app: &App) -> Vec<(&'static str, i64)> {
    let projects = "(SELECT id FROM project WHERE org_id = 1)";
    let e2e_runs = format!("(SELECT id FROM e2e_run WHERE project_id IN {projects})");
    let agent_runs = format!("(SELECT id FROM agent_run WHERE project_id IN {projects})");
    let repos = format!("(SELECT id FROM gh_repo WHERE project_id IN {projects})");
    let pages = "(SELECT id FROM wiki_page WHERE space_id IN (SELECT id FROM wiki_space WHERE org_id = 1))";

    [
        ("e2e_run", format!("project_id IN {projects}")),
        ("e2e_result", format!("run_id IN {e2e_runs}")),
        ("e2e_artifact", format!("run_id IN {e2e_runs}")),
        ("agent_run", format!("project_id IN {projects}")),
        ("agent_run_event", format!("run_id IN {agent_runs}")),
        ("agent_proposal", format!("run_id IN {agent_runs}")),
        ("gh_repo", format!("project_id IN {projects}")),
        ("gh_pr", format!("repo_id IN {repos}")),
        ("gh_commit", format!("repo_id IN {repos}")),
        ("gh_branch", format!("repo_id IN {repos}")),
        ("gl_connection", "org_id = 1".to_string()),
        ("gl_project", format!("repo_id IN {repos}")),
        ("gl_left", format!("repo_id IN {repos}")),
        ("gl_delivery", format!("repo_id IN {repos}")),
        ("org_secret", "org_id = 1 AND name = 'gitlab.token'".to_string()),
        ("wiki_page", format!("id IN {pages}")),
        ("wiki_fts", format!("rowid IN {pages}")),
    ]
    .into_iter()
    .map(|(table, mine)| (table, count(app, &format!("SELECT count(*) FROM {table} WHERE {mine}"), [])))
    .collect()
}

const REPORT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="e2e" tests="1" failures="0" errors="0" skipped="0" time="1.000">
  <testsuite name="tests/cart.e2e.ts" tests="1" failures="0" errors="0" skipped="0" time="1.000">
    <testcase name="adds a product" classname="tests/cart.e2e.ts" time="1.000"/>
  </testsuite>
</testsuites>"#;

#[tokio::test(flavor = "multi_thread")]
async fn what_the_modules_keep_of_another_organization_stays() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(true).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;

    // What the demo of organization 1 lacks, and something of each module in organization 2.
    for key in ["WEB", "OTH"] {
        exec(
            &app,
            "INSERT INTO agent_run (project_id, kind, state, requested_by, created_at)
             SELECT p.id, 'custom', 'waiting', m.user_id, '2027-01-01' FROM project p JOIN org_member m ON m.org_id = p.org_id AND m.role = 'owner' WHERE p.key = ?1 LIMIT 1",
            [key],
        );
        let run = count(&app, "SELECT max(id) FROM agent_run", []);
        exec(&app, "INSERT INTO agent_run_event (run_id, kind, text, at) VALUES (?1, 'status', 'Started', '2027-01-01')", [run]);
        exec(&app, "INSERT INTO agent_proposal (run_id, kind, payload, created_at) VALUES (?1, 'comment', '{}', '2027-01-01')", [run]);
    }
    exec(&app, "INSERT INTO gh_repo (project_id, owner, name, created_at) SELECT id, 'other-co', 'things', '2027-01-01' FROM project WHERE key = 'OTH'", []);
    // The same project of the same GitLab, connected in both organizations.
    for (org, key) in [(1, "WEB"), (2, "OTH")] {
        exec(&app, "INSERT INTO gl_connection (org_id, base_url, connected_at) VALUES (?1, 'https://gitlab.example', '2027-01-01')", [org]);
        exec(&app, "INSERT INTO gh_repo (project_id, owner, name, created_at, host) SELECT id, 'group/sub', 'shop', '2027-01-01', 'gitlab' FROM project WHERE key = ?1", [key]);
        exec(&app, "INSERT INTO gl_project (repo_id, org_id, remote_id) SELECT max(id), ?1, 7 FROM gh_repo", [org]);
        exec(&app, "INSERT INTO gl_left (repo_id, kind, name) SELECT max(id), 'branch', 'feature/x' FROM gh_repo", []);
        exec(&app, "INSERT INTO gl_delivery (repo_id, id, at) SELECT max(id), 'a-delivery', '2027-01-01' FROM gh_repo", []);
        app.db.write(|tx| hub_app::secrets::set_org_secret(tx, &app.config.secret_key, org, "gitlab.token", "a-token")).unwrap();
    }
    let first_run = count(&app, "SELECT max(id) FROM e2e_run WHERE project_id IN (SELECT id FROM project WHERE org_id = 1)", []);
    exec(&app, "INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES (?1, 'video.webm', 'video', 9, 'a1.webm', '2027-01-01')", [first_run]);
    let first_dir = app.config.data_dir.join("e2e-artifacts").join(first_run.to_string());
    std::fs::create_dir_all(&first_dir).unwrap();
    std::fs::write(first_dir.join("a1.webm"), b"recording").unwrap();
    exec(
        &app,
        "INSERT INTO e2e_run (project_id, format, status, started_at, created_at)
         SELECT id, 'json', 'passed', '2027-01-01T00:00:00.000Z', '2027-01-01T00:00:00.000Z' FROM project WHERE key = 'OTH'",
        [],
    );
    let their_run = count(&app, "SELECT max(id) FROM e2e_run", []);

    let before = first_org_module_rows(&app);
    assert!(before.iter().all(|(_, rows)| *rows > 0), "organization 1 has something in each: {before:?}");
    let projects = ids(&app, "SELECT id FROM project WHERE org_id = 2", []);
    olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(org_deletion::run_due(&app, week_later()).unwrap(), vec![2]);

    assert_eq!(leftovers(&app, 2, &projects, &[]), Vec::<String>::new());
    assert_eq!(first_org_module_rows(&app), before, "organization 1 loses nothing");
    assert!(first_dir.join("a1.webm").exists(), "nor a file of its runs");

    // A run posted now never gets the number of a run of the deleted organization, whose folder a
    // note left behind by a stop would still remove.
    let mut ci = Client::new(admin.router.clone());
    ci.bearer = Some(admin.post("/api/me/tokens", json!({ "name": "ci" })).await["token"].as_str().unwrap().to_string());
    let (status, stored) = ci.send_raw("/api/m/e2e/projects/WEB/runs", &[("content-type", "application/xml".to_string())], REPORT.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert!(stored["run"]["id"].as_i64().unwrap() > their_run, "{stored} after {their_run}");
}

/// A module whose part of a deletion fails the first time, as a stop in the middle would.
struct Stumbling(AtomicBool);

impl Module for Stumbling {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "stumbling", name: "Stumbling", description: "Fails once.", version: "0", depends_on: &[], default_enabled: true }
    }

    fn org_deleting(&self, _app: &App, _org_id: Id) -> ApiResult<Vec<Removed>> {
        if self.0.swap(false, Ordering::SeqCst) {
            return Err(ApiError::internal("stopped half way"));
        }

        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_deletion_that_stopped_half_way_carries_on_in_the_next_round() {
    let mut all = modules();
    all.push(Arc::new(Stumbling(AtomicBool::new(true))));
    let mut s = scene_with(all).await;
    let oth_file = attach(&s.olga, "OTH-1").await;
    let oth_path = s.app.config.attachments_dir().join(count_path(&s.app, oth_file["id"].as_i64().unwrap()));
    let projects = ids(&s.app, "SELECT id FROM project WHERE org_id = 2", []);
    let issues = ids(&s.app, "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2", []);
    brought(&s.app, 2, "zofia");
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new(), "it stopped");
    // Its people are gone already, and the deletion can no longer be taken back.
    assert!(s.mia.get("/api/bootstrap").await["lobby"].is_object());
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND deleting_since IS NOT NULL", []), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2", []), 0);
    assert_eq!(s.olga.get("/api/bootstrap").await["org"], Value::Null);

    // The process also stopped once between deleting a file's row and the file: the note is there.
    let stray = s.app.config.attachments_dir().join("left-behind");
    std::fs::write(&stray, b"x").unwrap();
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, 'attachments/left-behind', '2027-01-01')", []);

    // The next round carries on, even before the week would be over for a new request.
    assert_eq!(org_deletion::run_due(&s.app, Utc::now()).unwrap(), vec![2]);
    assert_eq!(leftovers(&s.app, 2, &projects, &issues), Vec::<String>::new());
    assert!(!oth_path.exists() && !stray.exists());
    assert_eq!(without_password(&s.app), Vec::<String>::new(), "nothing said any more whose the account was");
}

/// Somebody an import from Jira brought to `org`: a switched off member without a password.
fn brought(app: &App, org: Id, name: &str) -> Id {
    exec(app, "INSERT INTO user (email, name, role, color, created_at) VALUES (?1, ?1, 'member', '#888888', '2026-01-01')", [format!("{name}@jira.dev")]);
    let id = count(app, "SELECT max(id) FROM user", []);
    exec(app, "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (?1, ?2, 'member', 0, '2026-01-01')", (org, id));

    id
}

/// The addresses of the accounts nobody ever signed in to.
fn without_password(app: &App) -> Vec<String> {
    app.read(|connection| query_all(connection, "SELECT email FROM user WHERE password_hash IS NULL ORDER BY email", [], |row| row.get(0))).unwrap()
}

#[tokio::test]
async fn accounts_without_a_password_go_with_the_only_organization_that_had_them() {
    let mut s = scene().await;
    let with_password = "SELECT count(*) FROM user WHERE password_hash IS NOT NULL";
    let people = count(&s.app, with_password, []);
    let expire = |table: &str, org: Id, email: &str| {
        exec(
            &s.app,
            &format!("UPDATE {table} SET expires_at = '2000-01-01T00:00:00.000Z' WHERE coalesce(org_id, 0) = ?1 AND user_id = (SELECT id FROM user WHERE email = ?2)"),
            (org, email),
        )
    };

    // Theirs alone: people brought from Jira, one with work there, one who left, one whose link from
    // the operator nobody used, more than go at a time; and people invited who never came in.
    let ada = brought(&s.app, 2, "ada");
    exec(&s.app, "UPDATE issue SET assignee_id = ?1, reporter_id = ?1 WHERE key = 'OTH-1'", [ada]);
    exec(&s.app, "INSERT INTO comment (issue_id, author_id, body, created_at, updated_at) SELECT id, ?1, 'From Jira', '2026-01-01', '2026-01-01' FROM issue WHERE key = 'OTH-1'", [ada]);
    let left = brought(&s.app, 2, "left");
    exec(&s.app, "DELETE FROM org_member WHERE user_id = ?1", [left]);
    exec(&s.app, "INSERT INTO org_former_member (org_id, user_id, left_at) VALUES (2, ?1, '2026-02-01')", [left]);
    brought(&s.app, 2, "linked");
    password_link_for_operator(&s.app, "linked@jira.dev").unwrap();
    expire("password_link", 0, "linked@jira.dev");

    for number in 0..org_deletion::SMALL_BATCH {
        brought(&s.app, 2, &format!("more{number}"));
    }

    for name in ["waiting", "late"] {
        s.olga.post("/api/invitations", json!({ "name": name, "email": format!("{name}@invited.dev") })).await;
    }

    expire("invitation", 2, "late@invited.dev");

    // Somebody else's too: brought to organization 1 as well, or gone from it, or invited there,
    // where its owner can still send the invitation again; or let in by the operator meanwhile.
    let both = brought(&s.app, 2, "keep.both");
    exec(&s.app, "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (1, ?1, 'member', 0, '2026-01-01')", [both]);
    let former = brought(&s.app, 2, "keep.former");
    exec(&s.app, "INSERT INTO org_former_member (org_id, user_id, left_at) VALUES (1, ?1, '2026-02-01')", [former]);

    for name in ["keep.invited", "keep.late"] {
        let invite = json!({ "name": name, "email": format!("{name}@invited.dev") });
        s.olga.post("/api/invitations", invite.clone()).await;
        s.admin.post("/api/invitations", invite).await;
    }

    expire("invitation", 1, "keep.late@invited.dev");
    brought(&s.app, 2, "keep.linked");
    password_link_for_operator(&s.app, "keep.linked@jira.dev").unwrap();
    // Suspended: the suspension would go with the account.
    s.olga.post("/api/invitations", json!({ "name": "Gus", "email": "keep.suspended@invited.dev" })).await;
    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "keep.suspended@invited.dev", "reason": "Spam" })).await;

    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);

    assert_eq!(
        without_password(&s.app),
        [
            "keep.both@jira.dev",
            "keep.former@jira.dev",
            "keep.invited@invited.dev",
            "keep.late@invited.dev",
            "keep.linked@jira.dev",
            "keep.suspended@invited.dev"
        ]
    );
    assert_eq!(count(&s.app, with_password, []), people, "whoever has a password keeps the account, in no organization too");
    assert_eq!(count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 1", []), 2, "an expired invitation of another organization stays on its list");

    // What kept the last two is over: they go in the next round.
    expire("password_link", 0, "keep.linked@jira.dev");
    let suspended = count(&s.app, "SELECT id FROM user WHERE email = 'keep.suspended@invited.dev'", []);
    s.admin.post(&format!("/api/admin/accounts/{suspended}/restore"), json!({})).await;
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new());
    assert_eq!(without_password(&s.app), ["keep.both@jira.dev", "keep.former@jira.dev", "keep.invited@invited.dev", "keep.late@invited.dev"]);
    assert_eq!(count(&s.app, "SELECT count(*) FROM pragma_foreign_key_check", []), 0);
}

#[tokio::test]
async fn a_file_noted_outside_the_data_directory_is_left_alone() {
    let s = scene().await;
    let outside: PathBuf = std::env::temp_dir().join(format!("team-hub-outside-{}", std::process::id()));
    std::fs::write(&outside, b"keep").unwrap();
    let up = Path::new("..").join(outside.file_name().unwrap());
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, ?1, '2027-01-01')", [up.to_str().unwrap()]);
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, ?1, '2027-01-01')", [outside.to_str().unwrap()]);
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, '', '2027-01-01')", []);

    org_deletion::run_due(&s.app, Utc::now()).unwrap();

    assert!(outside.exists(), "nothing outside the data directory is removed");
    assert!(s.app.config.data_dir.exists(), "nor the data directory itself");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_deletion_file", []), 0, "the notes go all the same");
    let _ = std::fs::remove_file(outside);
}

/// A note that names a plain path inside the data directory which a link leads out of.
#[cfg(unix)]
#[tokio::test]
async fn a_file_noted_through_a_link_that_leads_outside_the_data_directory_is_left_alone() {
    let s = scene().await;
    let outside: PathBuf = std::env::temp_dir().join(format!("team-hub-linked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    std::fs::create_dir_all(s.app.config.attachments_dir()).unwrap();
    std::os::unix::fs::symlink(&outside, s.app.config.attachments_dir().join("escape")).unwrap();
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, 'attachments/escape/keep.txt', '2027-01-01')", []);
    exec(&s.app, "INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (2, 'attachments/escape/', '2027-01-01')", []);

    org_deletion::run_due(&s.app, Utc::now()).unwrap();

    assert!(outside.join("keep.txt").exists(), "nothing a link leads to outside the data directory is removed");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_deletion_file", []), 0, "the notes go all the same");
    let _ = std::fs::remove_dir_all(outside);
}

#[tokio::test]
async fn a_new_organization_never_gets_the_number_of_a_deleted_one() {
    let directory = std::env::temp_dir().join(format!("team-hub-org-deletion-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config { registration: true, ..Config::for_tests(directory) }, modules()).unwrap();
    let mut s = scene_in(app).await;
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    org_deletion::run_due(&s.app, week_later()).unwrap();

    // Olga, in no organization now, founds a new one, once her page has loaded again.
    s.olga.get("/api/bootstrap").await;
    let founded = s.olga.post("/api/orgs", json!({ "name": "Fresh start" })).await;
    assert_eq!(founded["organization"]["id"], 3, "{founded}");
}

#[tokio::test]
async fn an_owner_who_changes_their_own_role_through_their_account_is_in_the_log() {
    let mut s = scene().await;
    s.olga.patch(&format!("/api/users/{}", s.mia_id), json!({ "orgRole": "owner" })).await;

    s.mia.patch("/api/me", json!({ "orgRole": "member" })).await;

    let log = s.olga.get("/api/org/audit?kind=member.role_changed").await;
    let entry = &log["entries"][0];
    assert_eq!((entry["actorId"].as_i64(), entry["targetId"].as_i64()), (Some(s.mia_id), Some(s.mia_id)), "{log}");
    assert_eq!(entry["detail"]["role"], json!({ "from": "owner", "to": "member" }));
    // A save that changes nothing of the organization's writes nothing.
    let about_mia = |log: &Value| log["entries"].as_array().unwrap().iter().filter(|entry| entry["targetId"] == s.mia_id).count();
    let before = about_mia(&s.olga.get("/api/org/audit").await);
    s.mia.patch("/api/me", json!({ "name": "Mia Renamed" })).await;
    assert_eq!(about_mia(&s.olga.get("/api/org/audit").await), before);
}

#[tokio::test]
async fn a_change_of_the_role_on_the_instance_is_in_the_log_of_every_organization_of_the_person() {
    let mut s = scene().await;

    s.admin.patch(&format!("/api/users/{}", s.kai_id), json!({ "role": "admin" })).await;

    let kind = "/api/org/audit?kind=member.instance_role_changed";
    let first = s.admin.get(kind).await;
    assert_eq!(first["entries"].as_array().unwrap().len(), 1, "{first}");
    assert_eq!(first["entries"][0]["actorName"], "Bartek Admin");
    let other = s.olga.get(kind).await;
    assert_eq!(other["entries"].as_array().unwrap().len(), 1, "{other}");
    let entry = &other["entries"][0];
    assert_eq!((entry["actorId"].clone(), entry["actorLabel"].clone()), (Value::Null, json!("instance")), "not which account: {other}");
    assert_eq!(entry["targetId"], s.kai_id);
    assert_eq!(entry["detail"]["role"], json!({ "from": "member", "to": "admin" }));

    // Somebody of organization 1 alone is in its log, and in no other organization's.
    let (_, nina_id) = s.admin.member("Nina One", "nina@one.example").await;
    s.admin.patch(&format!("/api/users/{nina_id}"), json!({ "role": "admin" })).await;
    let about_nina = |log: &Value| log["entries"].as_array().unwrap().iter().filter(|entry| entry["targetId"] == nina_id).count();
    assert_eq!(about_nina(&s.admin.get(kind).await), 1);
    assert_eq!(about_nina(&s.olga.get(kind).await), 0, "organization 2 has never had her");
}

#[tokio::test]
async fn a_github_delivery_to_an_organization_that_is_to_be_deleted_is_ignored_and_its_repositories_are_not_polled() {
    let mut s = scene().await;
    exec(
        &s.app,
        "INSERT INTO gh_repo (project_id, owner, name, created_at) SELECT id, 'o', lower(key), '2027-01-01' FROM project WHERE key IN ('WEB', 'OTH') ORDER BY id",
        [],
    );
    let polled = |app: &App| -> Vec<String> { app.read(hub_mod_github::model::repos_to_poll).unwrap().into_iter().map(|repo| repo.full_name).collect() };
    assert_eq!(polled(&s.app), ["o/web", "o/oth"]);
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(polled(&s.app), ["o/web"], "the poll leaves it alone");

    let ingested = s
        .app
        .write(hub_app::Actor::system("GitHub"), |tx| hub_mod_github::ingest::ingest(tx, 2, "push", &json!({ "repository": { "full_name": "o/r" } })))
        .unwrap();
    assert_eq!(ingested.outcome, "ignored: the organization is to be deleted");
}

#[tokio::test]
async fn changes_sent_to_jira_hold_the_request_back() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO jira_project (project_id, remote_key, write_back) SELECT id, 'JIR', 1 FROM project WHERE key = 'OTH'", []);

    let (status, answer) = s.olga.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("go to Jira"), "{answer}");
}

/// Sending left on where Jira is switched off for the instance sends nothing, and its owners
/// cannot reach it to switch it off: it holds nothing back, not even when Jira is switched on again
/// in the week, while nothing goes to or comes from Jira for the organization; the deletion
/// switches it off.
#[tokio::test]
async fn sending_to_jira_left_on_while_jira_is_switched_off_for_the_instance_holds_nothing_back() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO jira_project (project_id, remote_key, write_back) SELECT id, 'JIR', 1 FROM project WHERE key = 'OTH'", []);
    s.admin.put("/api/admin/modules/jira", json!({ "enabled": false })).await;
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    s.admin.put("/api/admin/modules/jira", json!({ "enabled": true })).await;
    let synced = s.app.read(|connection| hub_mod_jira::write_back::projects(&s.app, connection)).unwrap();
    assert!(synced.is_empty(), "the write-back worker leaves an organization that is to be deleted alone: {synced:?}");
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);
    assert_eq!(count(&s.app, "SELECT count(*) FROM jira_project WHERE write_back = 1", []), 0);
}

#[tokio::test]
async fn sending_to_jira_left_on_in_a_project_that_switched_jira_off_holds_nothing_back() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO jira_project (project_id, remote_key, write_back) SELECT id, 'JIR', 1 FROM project WHERE key = 'OTH'", []);
    s.olga.put("/api/projects/OTH/modules/jira", json!({ "enabled": false })).await;
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);
    assert_eq!(count(&s.app, "SELECT count(*) FROM jira_project WHERE write_back = 1", []), 0);
}

#[tokio::test]
async fn an_invitation_into_an_organization_that_is_to_be_deleted_is_not_accepted() {
    let mut s = scene().await;
    exec(&s.app, "UPDATE user SET email_proven = 1 WHERE email = 'admin@example.com'", []);
    exec(
        &s.app,
        "INSERT INTO invitation (org_id, user_id, token_hash, email, role, sent_at, expires_at)
         SELECT 2, id, 'digest', email, 'member', '2026-01-01', '2099-01-01' FROM user WHERE email = 'admin@example.com'",
        [],
    );
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    // Asked from another organization, which is not frozen itself.
    let (status, answer) = s.admin.send(Method::POST, "/api/me/invitations/2/accept", None).await;
    assert_eq!((status, code(&answer)), (StatusCode::LOCKED, org_deletion::FROZEN), "{answer}");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = (SELECT id FROM user WHERE email = 'admin@example.com')", []), 0);
}

#[tokio::test]
async fn somebody_in_an_organization_that_is_to_be_deleted_answers_an_invitation_into_another() {
    let mut s = scene().await;
    let invite = |app: &App, user: Id| {
        exec(
            app,
            "INSERT INTO invitation (org_id, user_id, token_hash, email, role, sent_at, expires_at)
             SELECT 1, id, 'digest-' || id, email, 'member', '2026-01-01', '2099-01-01' FROM user WHERE id = ?1",
            [user],
        );
    };
    exec(&s.app, "UPDATE user SET email_proven = 1 WHERE id IN (?1, ?2)", [s.mia_id, s.olga_id]);
    invite(&s.app, s.mia_id);
    invite(&s.app, s.olga_id);
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    s.mia.post("/api/me/invitations/1/accept", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND active = 1", [s.mia_id]), 1);

    s.olga.delete("/api/me/invitations/1").await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", [s.olga_id]), 0);
}

#[tokio::test]
async fn the_schedule_leaves_an_organization_that_is_to_be_deleted_alone() {
    let mut s = scene().await;
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    // A Wednesday evening: both slots of the day are due everywhere.
    let evening = DateTime::parse_from_rfc3339("2026-11-11T22:30:00Z").unwrap().with_timezone(&Utc);
    let ticker = Ticker::new(&s.app, move || evening);

    let ran: Vec<String> = ticker.tick().unwrap().into_iter().map(|(key, _)| key).collect();
    assert!(ran.iter().any(|key| key == "WEB"), "the schedule ran: {ran:?}");
    assert!(!ran.iter().any(|key| key == "OTH"), "{ran:?}");
}

#[tokio::test]
async fn the_first_organization_is_never_deleted_whatever_its_row_says() {
    let s = scene().await;
    exec(&s.app, "UPDATE organization SET deletion_requested_at = '2026-01-01', delete_after = '2026-01-08' WHERE id = 1", []);

    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), Vec::<Id>::new());
    assert!(org_deletion::purge(&s.app, 1, week_later()).is_err());
    assert_eq!(count(&s.app, "SELECT count(*) FROM project WHERE org_id = 1", []), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 1", []), 2);
}

/// The status of a GET as the browser sends it, whatever the body (an archive is no JSON).
async fn status_of(client: &Client, path: &str) -> StatusCode {
    let mut request = Request::builder().method(Method::GET).uri(path);

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    client.router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap().status()
}

/// Waits until `done` holds, for 15 seconds at most.
async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("{what} did not happen within 15 seconds");
}

/// Organization 2's archives: files and the folder they lie in.
fn exports_folder(app: &App) -> PathBuf {
    app.config.data_dir.join("exports").join("2")
}

#[tokio::test]
async fn the_archives_go_with_their_organization_and_none_is_made_while_it_waits() {
    let mut s = scene().await;
    // A ready archive of organization 2 and one of organization 1, through the page.
    s.olga.post("/api/org/export", json!({})).await;
    s.admin.post("/api/org/export", json!({})).await;
    let app = s.app.clone();
    eventually("both archives being ready", || count(&app, "SELECT count(*) FROM org_export WHERE state = 'ready'", []) == 2).await;
    let ready = s.olga.get("/api/org/export").await;
    let url = ready["downloadUrl"].as_str().unwrap().to_string();
    let file = |org: Id| s.app.config.data_dir.join("exports").join(app.read(|c| query_one(c, "SELECT file FROM org_export WHERE org_id = ?1", [org], |row| row.get::<_, String>(0))).unwrap().unwrap());
    let (oth_archive, web_archive) = (file(2), file(1));
    assert!(oth_archive.is_file() && web_archive.is_file());
    // And an older one that failed, with what a crash left in the folder.
    exec(&s.app, "INSERT INTO org_export (org_id, state, created_at, file) VALUES (2, 'failed', '2027-01-01T00:00:00.000Z', '2/failed.zip')", []);
    std::fs::write(exports_folder(&s.app).join("failed.zip.part"), b"half").unwrap();
    // Its registration of Jira's webhooks, and organization 1's.
    for org in [1, 2] {
        exec(&s.app, "INSERT INTO jira_webhook (org_id, cloud_id, registered_at) VALUES (?1, 'cloud', '2027-01-01T00:00:00.000Z')", [org]);
    }
    let projects = ids(&s.app, "SELECT id FROM project WHERE org_id = 2", []);
    let issues = ids(&s.app, "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2", []);

    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    // While it waits no archive is asked for, and the ready one is still downloaded.
    refused_frozen(&mut s.olga, Method::POST, "/api/org/export", Some(json!({}))).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_export WHERE org_id = 2 AND state = 'running'", []), 0);
    // (Offered as the earlier archive: the failed one is newer.)
    assert_eq!(s.olga.get("/api/org/export").await["earlier"]["downloadUrl"], url.as_str());
    assert_eq!(status_of(&s.olga, &url).await, StatusCode::OK);
    // The audit log says nothing of the refused ask.
    let exported = count(&s.app, "SELECT count(*) FROM org_audit WHERE org_id = 2 AND kind = 'org.exported'", []);
    assert_eq!(exported, 1);

    assert_eq!(org_deletion::run_due(&s.app, week_later()).unwrap(), vec![2]);

    assert_eq!(leftovers(&s.app, 2, &projects, &issues), Vec::<String>::new());
    assert!(!oth_archive.exists() && !exports_folder(&s.app).exists(), "its archives go from disk, with their folder");
    assert!(web_archive.is_file(), "another organization's archive stays");
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_export WHERE org_id = 1", []), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM jira_webhook", []), 1, "organization 1's registration stays");
    assert_eq!(count(&s.app, "SELECT count(*) FROM jira_webhook WHERE org_id = 1", []), 1);
}

#[tokio::test]
async fn no_deletion_is_asked_for_while_an_archive_is_made_and_one_made_when_it_starts_is_stopped() {
    let mut s = scene().await;
    let running = |app: &App| {
        exec(app, "INSERT INTO org_export (org_id, state, created_at, file) VALUES (2, 'running', '2027-01-01T00:00:00.000Z', '2/making.zip')", []);
        count(app, "SELECT max(id) FROM org_export", [])
    };
    running(&s.app);

    let (status, answer) = s.olga.send(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer["error"]["message"].as_str().unwrap().contains("archive of this organization is being made"), "{answer}");
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND delete_after IS NOT NULL", []), 0);

    // Once it is no longer being made the deletion is asked for.
    exec(&s.app, "UPDATE org_export SET state = 'failed' WHERE org_id = 2", []);
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    // An archive still being made when the deletion has started (one that hung, say) does not
    // finish: it fails, and leaves neither its file nor the folder it made.
    exec(&s.app, "UPDATE organization SET deleting_since = '2027-01-01T00:00:00.000Z' WHERE id = 2", []);
    let id = running(&s.app);
    exports::spawn(&s.app, id);
    let app = s.app.clone();
    eventually("the archive stopping", || count(&app, "SELECT count(*) FROM org_export WHERE id = ?1 AND state = 'running'", [id]) == 0).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_export WHERE id = ?1 AND state = 'failed'", [id]), 1);
    let folder = exports_folder(&s.app);
    eventually("its folder going", || !folder.exists()).await;

    // One left being made, with what it wrote, goes with the organization.
    running(&s.app);
    std::fs::create_dir_all(exports_folder(&s.app)).unwrap();
    std::fs::write(exports_folder(&s.app).join("making.zip.part"), b"half").unwrap();
    assert_eq!(org_deletion::run_due(&s.app, Utc::now()).unwrap(), vec![2]);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_export WHERE org_id = 2", []), 0);
    assert!(!exports_folder(&s.app).exists());
}
