//! The instance's administrator suspends an organization and restores it (TEAM-178,
//! `services::suspension`): suspended, its data is read by its people and changed by nobody, through
//! the browser, an API token or the agents' tools, and what works for it in the background leaves it
//! alone; restored, all of it works again as before. Each person still changes their own account and
//! leaves; its owners still download an archive of its data and ask for its deletion, which a
//! suspension neither starts nor ends. The administrator sees who owns each organization, and nobody
//! else of it, and nothing of what is in it.
//!
//! What is under way in a module when the suspension comes is tested with the module: an import from
//! Jira (`modules/jira/tests/suspension.rs`), a run of the server's agent (`modules/agents/tests/runs.rs`),
//! the pull requests and comparisons of tests (`modules/e2e/tests`); an app connected through OAuth in
//! `oauth.rs`.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use common::{act_in, join_org, other_org, test_app, Client};
use hub_app::db::{query_all, query_one};
use hub_app::services::exports;
use hub_app::services::org_deletion;
use hub_app::services::schedule::Ticker;
use hub_app::{ApiResult, App, AuthUser, Module, ModuleMeta};
use hub_core::schedule::{ScheduledTask, TaskKind, TaskStarted};
use hub_core::Id;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const OTHER: &str = "Other company";
const REASON: &str = "Invitations sent to strangers";
const SUSPENDED: &str = "The administrator of this instance suspended this organization: its data can only be read";

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().unwrap_or(0)
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

/// A write refused because the organization is suspended, in the words that say so.
async fn refused_suspended(client: &mut Client, method: Method, path: &str, body: Option<Value>) {
    let (status, answer) = client.send(method.clone(), path, body).await;
    assert_eq!((status, answer["error"]["code"].as_str(), message(&answer)), (StatusCode::LOCKED, Some(org_deletion::FROZEN), SUSPENDED), "{method} {path}: {answer}");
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
}

async fn scene_with(modules: Vec<Arc<dyn Module>>) -> Scene {
    let app = test_app(modules);
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let (mia, _) = olga.member("Mia Member", "mia@other.example").await;
    let (_, kai_id) = admin.member("Kai Both", "kai@both.example").await;
    join_org(&app, 2, kai_id);
    let mut kai = Client::new(admin.router.clone());
    kai.post("/api/login", json!({ "email": "kai@both.example", "password": "long enough" })).await;
    act_in(&app, kai_id, 2);
    kai.get("/api/bootstrap").await;

    Scene { app, admin, olga, mia, kai }
}

async fn scene() -> Scene {
    scene_with(modules()).await
}

impl Scene {
    async fn suspend(&mut self) {
        self.admin.post("/api/admin/organizations/2/suspend", json!({ "reason": REASON })).await;
    }

    async fn restore(&mut self) {
        self.admin.post("/api/admin/organizations/2/restore", json!({})).await;
    }
}

#[tokio::test]
async fn only_the_administrator_in_the_browser_suspends_and_never_the_first_organization() {
    let mut s = scene().await;
    let suspend = || Some(json!({ "reason": REASON }));
    let token = s.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(s.admin.router.clone());
    script.bearer = Some(token);

    for path in ["/api/admin/organizations/2/suspend", "/api/admin/organizations/2/restore"] {
        assert_eq!(s.olga.refused(Method::POST, path, suspend()).await, StatusCode::FORBIDDEN, "{path} by an owner");
        assert_eq!(s.mia.refused(Method::POST, path, suspend()).await, StatusCode::FORBIDDEN, "{path} by a member");
        assert_eq!(script.refused(Method::POST, path, suspend()).await, StatusCode::FORBIDDEN, "{path} by the administrator's API token");
    }

    assert_eq!(s.olga.refused(Method::GET, "/api/admin/organizations", None).await, StatusCode::FORBIDDEN);
    assert_eq!(s.mia.refused(Method::GET, "/api/admin/organizations", None).await, StatusCode::FORBIDDEN);
    assert_eq!(script.refused(Method::GET, "/api/admin/organizations", None).await, StatusCode::FORBIDDEN, "the owners' addresses by the administrator's API token");

    for reason in ["", "   ", &"ż".repeat(501)] {
        assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/2/suspend", Some(json!({ "reason": reason }))).await, StatusCode::BAD_REQUEST, "{reason:?}");
    }

    assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/1/suspend", suspend()).await, StatusCode::CONFLICT, "the first organization");
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/99/suspend", suspend()).await, StatusCode::NOT_FOUND);
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/99/restore", None).await, StatusCode::NOT_FOUND);
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/2/restore", Some(json!({}))).await, StatusCode::CONFLICT, "not suspended");
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE suspended_at IS NOT NULL OR suspension_reason IS NOT NULL"), 0);

    s.suspend().await;
    // Suspended already: the reason its people read stays the one it was suspended for.
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/organizations/2/suspend", Some(json!({ "reason": "Another" }))).await, StatusCode::CONFLICT);
    assert_eq!(s.mia.get("/api/org").await["suspension"]["reason"], REASON);
    // A path that looks like deleting it is none.
    assert_eq!(s.admin.refused(Method::DELETE, "/api/admin/organizations/2", None).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND delete_after IS NULL"), 1);
}

#[tokio::test]
async fn a_suspended_organization_is_read_by_its_people_and_changed_by_nobody_until_it_is_restored() {
    let mut s = scene().await;
    let token = s.mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client::new(s.admin.router.clone());
    script.bearer = Some(token);
    s.suspend().await;

    // Everybody in it sees that it is suspended and why, never by which account; so does the list of
    // somebody's organizations.
    let seen = s.mia.get("/api/bootstrap").await["org"]["suspension"].clone();
    assert_eq!(seen["reason"], REASON);
    let since = DateTime::parse_from_rfc3339(seen["suspendedAt"].as_str().unwrap()).unwrap();
    assert!((Utc::now() - since.with_timezone(&Utc)).num_minutes().abs() < 5, "{seen}");
    assert_eq!(seen.as_object().unwrap().len(), 2, "{seen}");
    let mine = s.kai.get("/api/me/orgs").await;
    let suspended = |id: i64| mine.as_array().unwrap().iter().find(|org| org["id"] == id).unwrap()["suspended"].clone();
    assert_eq!((suspended(1), suspended(2)), (json!(false), json!(true)), "{mine}");
    // Open pages hear of it, and are not told whose account it was.
    assert_eq!(count(&s.app, "SELECT count(*) FROM event WHERE kind = 'org.suspension' AND org_id = 2 AND actor_id IS NULL"), 1);

    // It is read as before.
    assert_eq!(s.mia.get("/api/issues/OTH-1").await["summary"], "Other problem");
    assert_eq!(script.get("/api/issues/OTH-1").await["summary"], "Other problem");
    // And nobody writes to it: an owner, a member, an API token, a module's routes, a runner.
    let new_issue = |summary: &str| Some(json!({ "projectKey": "OTH", "summary": summary }));
    refused_suspended(&mut s.olga, Method::POST, "/api/issues", new_issue("One more")).await;
    refused_suspended(&mut s.olga, Method::PATCH, "/api/org", Some(json!({ "name": "Renamed" }))).await;
    refused_suspended(&mut s.olga, Method::POST, "/api/users", Some(json!({ "name": "New", "email": "new@other.example" }))).await;
    refused_suspended(&mut s.olga, Method::POST, "/api/me/tokens", Some(json!({ "name": "another" }))).await;
    refused_suspended(&mut s.olga, Method::POST, "/api/m/wiki/spaces", Some(json!({ "key": "OTH", "name": "Notes" }))).await;
    refused_suspended(&mut s.mia, Method::PATCH, "/api/issues/OTH-1", Some(json!({ "summary": "Changed" }))).await;
    refused_suspended(&mut script, Method::POST, "/api/issues", new_issue("By script")).await;
    let claims = [
        ("/api/m/agents/runs/claim", json!({ "runnerId": "mia-laptop", "kinds": ["implement"] })),
        ("/api/m/e2e/jobs/claim", json!({ "runnerId": "mia-laptop" })),
    ];
    for (path, body) in &claims {
        refused_suspended(&mut script, Method::POST, path, Some(body.clone())).await;
    }
    // Through the agents' endpoint, what reads answers and what writes is refused.
    let call = |name: &str, arguments: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let create = || call("create_issue", json!({ "projectKey": "OTH", "summary": "By an agent" }));
    let listed = script.post("/api/m/agents/mcp", call("list_projects", json!({}))).await;
    assert_eq!(listed["result"]["isError"], false, "{listed}");
    let created = script.post("/api/m/agents/mcp", create()).await;
    assert_eq!(created["result"]["isError"], true, "{created}");
    assert!(created.to_string().contains(SUSPENDED), "{created}");
    assert_eq!(count(&s.app, "SELECT count(*) FROM issue i JOIN project p ON p.id = i.project_id WHERE p.org_id = 2"), 1);

    // Another organization goes on as before.
    s.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Still works" })).await;

    s.restore().await;
    assert!(s.mia.get("/api/bootstrap").await["org"].get("suspension").is_none());
    assert_eq!(s.kai.get("/api/me/orgs").await.as_array().unwrap().iter().filter(|org| org["suspended"] == true).count(), 0);
    s.olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "One more" })).await;
    s.mia.patch("/api/issues/OTH-1", json!({ "summary": "Changed" })).await;
    script.post("/api/issues", json!({ "projectKey": "OTH", "summary": "By script" })).await;
    assert_eq!(script.post("/api/m/agents/mcp", create()).await["result"]["isError"], false);
    for (path, body) in claims {
        let (status, answer) = script.send(Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }

    // The organization's log says it was suspended and why, and restored, by the instance's
    // administrator, who is none of its people and is not named; organization 1's says nothing of it.
    let log = s.olga.get("/api/org/audit").await;
    let entries: Vec<&Value> = log["entries"].as_array().unwrap().iter().filter(|entry| ["org.suspended", "org.restored"].contains(&entry["kind"].as_str().unwrap())).collect();
    assert_eq!(entries.iter().map(|entry| entry["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["org.restored", "org.suspended"], "{log}");
    for entry in &entries {
        assert_eq!((entry["actorId"].clone(), entry["actorName"].clone(), entry["actorLabel"].clone(), entry["targetLabel"].clone()), (Value::Null, Value::Null, json!("instance"), json!(OTHER)), "{entry}");
    }
    assert_eq!(entries[1]["detail"], json!({ "reason": REASON }));
    assert!(!s.admin.get("/api/org/audit").await.to_string().contains("org.suspended"));
}

#[tokio::test]
async fn its_people_still_change_their_own_account_and_leave_it_and_nobody_joins_it() {
    let mut s = scene().await;
    exec(&s.app, "UPDATE organization SET join_code = 'other-code' WHERE id = 2");
    exec(&s.app, "UPDATE user SET email_proven = 1 WHERE email = 'admin@example.com'");
    exec(
        &s.app,
        "INSERT INTO invitation (org_id, user_id, token_hash, email, role, sent_at, expires_at)
         SELECT 2, id, 'digest', email, 'member', '2026-01-01', '2099-01-01' FROM user WHERE email = 'admin@example.com'",
    );
    s.suspend().await;

    s.mia.patch("/api/me", json!({ "name": "Mia Renamed" })).await;
    s.mia.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-mia-0001" })).await;
    s.kai.post("/api/session/org", json!({ "orgId": 1 })).await;
    s.kai.post("/api/session/org", json!({ "orgId": 2 })).await;

    // Somebody invited into it is refused in words that keep the reason to its people, and a request
    // to join it with its code does nothing.
    refused_suspended(&mut s.admin, Method::POST, "/api/me/invitations/2/accept", None).await;
    s.admin.post("/api/org/join", json!({ "code": "other-code" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request WHERE org_id = 2"), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2"), 3);

    s.mia.post("/api/org/leave", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2"), 2);

    // Restored, both ways in work again.
    s.restore().await;
    s.admin.post("/api/org/join", json!({ "code": "other-code" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request WHERE org_id = 2"), 1);
    s.admin.post("/api/me/invitations/2/accept", json!({})).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2"), 3);
}

#[tokio::test]
async fn an_administrator_whose_session_acts_in_the_suspended_organization_restores_it() {
    let mut s = scene().await;
    exec(&s.app, "UPDATE user SET role = 'admin' WHERE email = 'kai@both.example'");
    s.kai.post("/api/admin/organizations/2/suspend", json!({ "reason": REASON })).await;

    // What else an administrator changes waits, as every write from a session in it does.
    refused_suspended(&mut s.kai, Method::PUT, "/api/admin/orgs/2/quota", Some(json!({ "quotaBytes": 1000 }))).await;
    s.kai.post("/api/admin/organizations/2/restore", json!({})).await;
    s.kai.put("/api/admin/orgs/2/quota", json!({ "quotaBytes": 1000 })).await;

    // One of its people, so its log names them.
    let log = s.olga.get("/api/org/audit?kind=org.suspended").await;
    assert_eq!(log["entries"][0]["actorName"], "Kai Both", "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn its_owners_download_an_archive_and_delete_it_also_with_changes_left_going_to_jira() {
    let mut s = scene().await;
    exec(&s.app, "INSERT INTO jira_project (project_id, remote_key, write_back) SELECT id, 'JIR', 1 FROM project WHERE key = 'OTH'");
    s.suspend().await;

    assert_eq!(s.mia.refused(Method::POST, "/api/org/export", Some(json!({}))).await, StatusCode::FORBIDDEN);
    let export = s.olga.post("/api/org/export", json!({})).await["id"].as_i64().unwrap();
    let app = s.app.clone();
    tokio::task::spawn_blocking(move || exports::wait_until_made(&app, export)).await.unwrap();
    let ready = s.olga.get("/api/org/export").await;
    assert_eq!(ready["state"], "ready", "{ready}");
    assert!(ready["downloadUrl"].is_string(), "{ready}");

    // Its owners cannot switch sending to Jira off now, and nothing is sent: it holds nothing back.
    assert_eq!(s.mia.refused(Method::POST, "/api/org/deletion", Some(json!({ "confirm": OTHER }))).await, StatusCode::FORBIDDEN);
    s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;
    // To be deleted, no other archive of it is made, suspended or not.
    let (status, answer) = s.olga.send(Method::POST, "/api/org/export", Some(json!({}))).await;
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::LOCKED, Some(org_deletion::FROZEN)), "{answer}");
    assert!(message(&answer).contains("is to be deleted"), "{answer}");

    let week_later = Utc::now() + Duration::days(org_deletion::GRACE_DAYS + 1);
    assert_eq!(org_deletion::run_due(&s.app, week_later).unwrap(), vec![2], "a suspension does not hold the deletion up");
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2"), 0);
}

#[tokio::test]
async fn a_pending_deletion_is_touched_neither_by_the_suspension_nor_by_restoring() {
    let mut s = scene().await;
    let deletion = s.olga.post("/api/org/deletion", json!({ "confirm": OTHER })).await;

    s.suspend().await;
    let both = s.mia.get("/api/org").await;
    assert_eq!((both["deletion"].clone(), both["suspension"]["reason"].clone()), (deletion.clone(), json!(REASON)), "both hold");
    refused_suspended(&mut s.olga, Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "One more" }))).await;

    s.restore().await;
    let restored = s.mia.get("/api/org").await;
    assert_eq!((restored["deletion"].clone(), restored.get("suspension")), (deletion, None));
    let (status, answer) = s.olga.send(Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "One more" }))).await;
    assert_eq!(status, StatusCode::LOCKED);
    assert!(message(&answer).contains("is to be deleted"), "still to be deleted: {answer}");

    // An owner takes the deletion back in a suspended organization too, which stays suspended.
    s.suspend().await;
    let kept = s.olga.delete("/api/org/deletion").await;
    assert_eq!((kept.get("deletion"), kept["suspension"]["reason"].clone()), (None, json!(REASON)), "{kept}");
    refused_suspended(&mut s.olga, Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "One more" }))).await;
}

#[tokio::test]
async fn the_administrator_sees_who_owns_each_organization_and_nobody_else_and_nothing_of_its_content() {
    let mut s = scene().await;
    s.olga.post("/api/projects", json!({ "key": "SEC", "name": "Secret project", "isPrivate": true })).await;
    s.olga.post("/api/m/wiki/spaces", json!({ "key": "OTH", "name": "Secret notes" })).await;
    // A former owner who was switched off is nobody to write to.
    let (_, ola_id) = s.olga.member("Ola Former", "ola@other.example").await;
    exec(&s.app, &format!("UPDATE org_member SET role = 'owner', active = 0 WHERE user_id = {ola_id}"));
    s.suspend().await;

    let all = s.admin.get("/api/admin/organizations").await;
    let other = all.as_array().unwrap().iter().find(|org| org["id"] == 2).unwrap().clone();
    let mut fields: Vec<&str> = other.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["createdAt", "id", "name", "owners", "people", "suspension", "usedBytes"], "{other}");
    assert_eq!((other["name"].clone(), other["people"].clone(), other["createdAt"].clone()), (json!(OTHER), json!(3), json!("2026-01-01")));
    assert_eq!(other["owners"].as_array().unwrap().len(), 1, "{other}");
    assert_eq!((other["owners"][0]["name"].clone(), other["owners"][0]["email"].clone()), (json!("Olga Other"), json!("olga@other.example")));
    assert_eq!(other["suspension"]["reason"], REASON);

    let text = all.to_string();
    for hidden in ["Mia", "mia@", "Kai", "kai@", "Ola", "ola@", "OTH", "Other things", "Other problem", "Secret"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }

    // What an organization's own people are answered, and the Storage tab's list, name no address.
    assert!(!s.olga.get("/api/org/storage").await.to_string().contains('@'));
    assert!(!s.mia.get("/api/org").await.to_string().contains('@'));
    assert!(!s.admin.get("/api/admin/orgs").await.to_string().contains('@'));
}

#[tokio::test]
async fn work_in_the_background_leaves_it_alone_and_takes_it_up_again_once_it_is_restored() {
    let mut s = scene().await;
    exec(
        &s.app,
        "INSERT INTO gh_repo (project_id, owner, name, created_at) SELECT id, 'o', lower(key), '2027-01-01' FROM project WHERE key IN ('WEB', 'OTH') ORDER BY id",
    );
    exec(&s.app, "INSERT INTO jira_project (project_id, remote_key, write_back) SELECT id, key, 1 FROM project WHERE key IN ('WEB', 'OTH')");
    let polled = |app: &App| -> Vec<String> { app.read(hub_mod_github::model::repos_to_poll).unwrap().into_iter().map(|repo| repo.full_name).collect() };
    let synced = |app: &App| -> Vec<String> { app.read(|connection| hub_mod_jira::write_back::projects(app, connection)).unwrap().into_iter().map(|(_, key, _)| key).collect() };
    let pushed = |app: &App| {
        app.write(hub_app::Actor::system("GitHub"), |tx| {
            hub_mod_github::ingest::ingest(tx, 2, "push", &json!({ "repository": { "full_name": "o/oth" }, "ref": "refs/heads/OTH-1-fix", "after": "abc" }))
        })
        .unwrap()
        .outcome
    };
    // A Wednesday evening: both slots of the day are due everywhere.
    let evening = DateTime::parse_from_rfc3339("2026-11-11T22:30:00Z").unwrap().with_timezone(&Utc);
    let ticker = Ticker::new(&s.app, move || evening);
    s.suspend().await;

    assert_eq!((polled(&s.app), synced(&s.app)), (vec!["o/web".to_string()], vec!["WEB".to_string()]));
    assert_eq!(pushed(&s.app), "ignored: the organization is suspended");
    assert_eq!(count(&s.app, "SELECT count(*) FROM gh_branch"), 0);
    let ran: Vec<String> = ticker.tick().unwrap().into_iter().map(|(key, _)| key).collect();
    assert_eq!(ran, ["WEB", "WEB"]);

    s.restore().await;
    assert_eq!((polled(&s.app), synced(&s.app)), (vec!["o/web".to_string(), "o/oth".to_string()], vec!["WEB".to_string(), "OTH".to_string()]));
    pushed(&s.app);
    assert_eq!(count(&s.app, "SELECT count(*) FROM gh_branch"), 1);
    // The slots it missed are still due, and run once.
    let ran: Vec<String> = ticker.tick().unwrap().into_iter().map(|(key, _)| key).collect();
    assert_eq!(ran, ["OTH", "OTH"]);
    assert!(ticker.tick().unwrap().is_empty());
}

/// A module whose tasks suspend organization 2 as they start: the suspension that comes while the
/// schedule is at work.
struct Suspending;

impl Module for Suspending {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "probe", name: "Probe", description: "Tasks for this test.", version: "0", depends_on: &[], default_enabled: true }
    }

    fn scheduled_tasks(&self) -> &dyn hub_app::module::ScheduledTasks {
        self
    }
}

impl hub_app::module::ScheduledTasks for Suspending {
    fn task_kinds(&self) -> Vec<TaskKind> {
        vec![TaskKind { id: "probe.suspend".to_string(), module: "probe".to_string(), name: "Suspend".to_string(), ..TaskKind::default() }]
    }

    fn start_task(&self, app: &App, _task: &ScheduledTask, _actor: &AuthUser) -> Option<ApiResult<TaskStarted>> {
        Some(hub_app::services::suspension::suspend(app, &hub_app::Actor::system("test"), 2, REASON).map(|()| TaskStarted::Done { summary: "Done".to_string(), link: None }))
    }
}

#[tokio::test]
async fn a_suspension_that_comes_while_the_schedule_is_at_work_stops_the_tasks_and_the_projects_that_were_to_follow() {
    let mut s = scene_with(vec![Arc::new(Suspending)]).await;
    s.olga.post("/api/projects", json!({ "key": "OTZ", "name": "Later" })).await;

    for (project, name) in [("OTH", "First"), ("OTH", "Second"), ("OTZ", "Third")] {
        s.olga.post(&format!("/api/projects/{project}/tasks"), json!({ "kind": "probe.suspend", "name": name, "slot": "morning", "config": {} })).await;
    }

    let noon = DateTime::parse_from_rfc3339("2026-11-11T12:00:00Z").unwrap().with_timezone(&Utc);
    Ticker::new(&s.app, move || noon).tick().unwrap();
    let tasks: Vec<(String, String, Option<String>)> = s
        .app
        .read(|connection| query_all(connection, "SELECT name, state, last_error FROM scheduled_task ORDER BY id", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))))
        .unwrap();

    assert_eq!((tasks[0].1.as_str(), tasks[1].1.as_str()), ("ok", "failed"), "{tasks:?}");
    assert_eq!(tasks[1].2.as_deref(), Some(SUSPENDED));
    // The other project's slot was not begun: it runs once the organization is restored.
    assert!(tasks[2].1 != "ok" && tasks[2].1 != "failed" && tasks[2].2.is_none(), "{tasks:?}");
    let ran: Vec<Id> = s.app.read(|connection| query_all(connection, "SELECT p.id FROM schedule_slot_run r JOIN project p ON p.id = r.project_id WHERE p.key = 'OTZ'", [], |row| row.get(0))).unwrap();
    assert!(ran.is_empty(), "{ran:?}");
}
