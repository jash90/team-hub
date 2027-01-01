//! A person deletes their own account (TEAM-184, `services::account_deletion`). It goes at once, with
//! the organizations nobody else can sign in to; what they did in the others stays there and names a
//! deleted account. The last owner of an organization with other people, of the first organization, and
//! the last administrator of the instance are refused, and the plan shown before says so. Somebody who
//! cannot sign in asks the instance's administrator, and the address of a suspended account stays closed.
//!
//! The linked GitHub account is tested in `github_link.rs`, an import from Jira after the person is gone
//! in `modules/jira/tests/jira_import.rs`.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::resend::Resend;
use common::{act_in, join_org, other_org, test_app, Client};
use hub_app::db::{query_all, query_one};
use hub_app::auth::{acting_in, Account, Newcomer};
use hub_app::client::ClientIp;
use hub_app::services::users::{self, UserPatch};
use hub_app::services::{accounts, invitations, joining, org_deletion, personal_keys, signup};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use rusqlite::Connection;
use serde_json::{json, Value};

const PASSWORD: &str = "long enough";
const NAME: &str = "Zenobia Quill";
const EMAIL: &str = "zenobia@quill.example";
const DELETED: &str = "Deleted account";

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn text(app: &App, sql: &str) -> String {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

async fn login(like: &Client, email: &str, password: &str) -> (StatusCode, Client) {
    let mut client = Client::new(like.router.clone());
    let (status, _) = client.send(Method::POST, "/api/login", Some(json!({ "email": email, "password": password }))).await;

    (status, client)
}

async fn delete(client: &mut Client, organizations: &[i64]) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/me/deletion", Some(json!({ "password": PASSWORD, "organizations": organizations }))).await
}

/// What the plan says of each organization: its number, the outcome and why it is refused.
fn outcomes(plan: &Value) -> Vec<(i64, &str, &str)> {
    let listed = plan["organizations"].as_array().unwrap_or_else(|| panic!("a plan: {plan}"));

    listed.iter().map(|org| (org["id"].as_i64().unwrap(), org["outcome"].as_str().unwrap(), org["reason"].as_str().unwrap_or(""))).collect()
}

/// Organization 1 with its owner, the instance's administrator, and project WEB; organization 2,
/// "Other company", with its only owner Olga and project OTH with issue OTH-1.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    olga_id: i64,
}

async fn scene() -> Scene {
    scene_in(test_app(modules())).await
}

async fn scene_in(app: App) -> Scene {
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;

    Scene { app, admin, olga, olga_id }
}

#[tokio::test]
async fn the_only_person_in_an_organization_deletes_it_with_the_account_and_it_goes_a_week_later() {
    let mut s = scene().await;
    let plan = s.olga.get("/api/me/deletion").await;
    assert_eq!((outcomes(&plan), &plan["lastOperator"]), (vec![(2, "deleted", "")], &json!(false)), "{plan}");

    // Not without having read that the organization goes, nor with another password.
    let (status, answer) = delete(&mut s.olga, &[]).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "What goes with the account has changed since you looked; read it again"));
    let wrong = json!({ "password": "a guess at it", "organizations": [2] });
    assert_eq!(s.olga.refused(Method::POST, "/api/me/deletion", Some(wrong)).await, StatusCode::FORBIDDEN);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE delete_after IS NOT NULL"), 0);

    let mut open = s.olga.clone();
    let (status, answer) = delete(&mut s.olga, &[2]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(open.get("/api/bootstrap").await["user"].is_null(), "every session is over");
    assert_eq!(login(&s.admin, "olga@other.example", PASSWORD).await.0, StatusCode::UNAUTHORIZED);

    let row = format!("SELECT name || '|' || email || '|' || role || '|' || active FROM user WHERE id = {}", s.olga_id);
    assert_eq!(text(&s.app, &row), format!("{DELETED}|deleted-{}@deleted.invalid|member|0", s.olga_id));

    // It waits as any other, with nobody left to take it back, and then goes with everything in it.
    assert_eq!(org_deletion::run_due(&s.app, Utc::now() + Duration::days(6)).unwrap(), Vec::<i64>::new());
    assert_eq!(org_deletion::run_due(&s.app, Utc::now() + Duration::days(org_deletion::GRACE_DAYS + 1)).unwrap(), [2]);
    assert_eq!(count(&s.app, "SELECT count(*) FROM project WHERE key = 'OTH'"), 0);
    assert_eq!(text(&s.app, &row), format!("{DELETED}|deleted-{}@deleted.invalid|member|0", s.olga_id), "the row stays");
}

#[tokio::test]
async fn what_an_organization_or_the_instance_cannot_do_without_the_person_refuses_it_and_changes_nothing() {
    let mut s = scene().await;
    let (mut mia, mia_id) = s.olga.member("Mia Member", "mia@other.example").await;
    let before = count(&s.app, "SELECT count(*) FROM session");

    // Other people are in it: one who can sign in, and one the administrator suspended, who may come back.
    for suspended in [0, 1] {
        exec(&s.app, &format!("UPDATE user SET active = 1 - {suspended} WHERE id = {mia_id}"));
        let plan = s.olga.get("/api/me/deletion").await;
        let reason = "Other people are in this organization: make one of them its owner first, or delete the organization";
        assert_eq!(outcomes(&plan), [(2, "refused", reason)]);
        let (status, answer) = delete(&mut s.olga, &[2]).await;
        assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, reason));
    }

    exec(&s.app, &format!("UPDATE user SET active = 1 WHERE id = {mia_id}"));

    // The last administrator of the instance, who owns its first organization alone too.
    let plan = s.admin.get("/api/me/deletion").await;
    let first = "The first organization of this instance is never deleted: make somebody else its owner first";
    assert_eq!((outcomes(&plan), &plan["lastOperator"]), (vec![(1, "refused", first)], &json!(true)), "{plan}");
    let admin = Some(json!({ "password": "correct horse", "organizations": [1] }));
    let (status, answer) = s.admin.send(Method::POST, "/api/me/deletion", admin.clone()).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "This is the last administrator of this instance"));

    // With another administrator, the first organization still needs its owner.
    exec(&s.app, &format!("UPDATE user SET role = 'admin' WHERE id = {mia_id}"));
    let (status, answer) = s.admin.send(Method::POST, "/api/me/deletion", admin).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, first));

    // An API token deletes nobody and reads no plan.
    let token = mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(s.admin.router.clone()) };
    assert_eq!(script.refused(Method::GET, "/api/me/deletion", None).await, StatusCode::FORBIDDEN);
    assert_eq!(delete(&mut script, &[]).await.0, StatusCode::FORBIDDEN);

    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE deleted_at IS NOT NULL"), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE delete_after IS NOT NULL"), 0);
    assert_eq!(count(&s.app, "SELECT count(*) FROM session"), before);
}

#[tokio::test]
async fn the_plan_names_what_holds_an_organization_back_for_now_and_the_deletion_refuses_the_same() {
    let mut s = scene().await;
    let archive = "INSERT INTO org_export (org_id, state, created_at, file) VALUES (2, 'running', '2026-01-01', 'x.zip')";
    let import = "INSERT INTO jira_job (org_id, kind, project_key, state, created_at) VALUES (2, 'api', 'OTH', 'running', '2026-01-01')";
    let sending = "INSERT INTO jira_project (project_id, remote_key, base_url, write_back) SELECT id, 'OTH', 'https://jira.example', 1 FROM project WHERE key = 'OTH'";

    for (insert, table, reason) in [
        (archive, "org_export", "An archive of this organization is being made; wait until it is ready"),
        (import, "jira_job", "A Jira import of this organization is running; wait until it is done or cancel it"),
        (sending, "jira_project", "Changes in a project of this organization go to Jira; switch that off first"),
    ] {
        exec(&s.app, insert);
        assert_eq!(outcomes(&s.olga.get("/api/me/deletion").await), [(2, "refused", reason)]);
        let (status, answer) = delete(&mut s.olga, &[2]).await;
        assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, reason));
        exec(&s.app, &format!("DELETE FROM {table}"));
    }

    assert_eq!(delete(&mut s.olga, &[2]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_organization_that_would_go_only_since_the_person_looked_is_asked_about_again() {
    let mut s = scene().await;
    let (_, mia_id) = s.olga.member("Mia Member", "mia@other.example").await;
    // Olga owns organization 3 alone, and organization 2 with Mia.
    exec(&s.app, "INSERT INTO organization (id, name, join_code, created_at) VALUES (3, 'Third company', 'third', '2026-01-01')");
    exec(&s.app, &format!("INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (3, {}, 'owner', 1, '2026-01-01')", s.olga_id));
    exec(&s.app, &format!("UPDATE org_member SET role = 'owner' WHERE user_id = {mia_id}"));
    assert_eq!(outcomes(&s.olga.get("/api/me/deletion").await), [(2, "leaves", ""), (3, "deleted", "")]);

    // Mia leaves meanwhile: organization 2 would go too, which Olga has not read.
    exec(&s.app, &format!("DELETE FROM org_member WHERE user_id = {mia_id}"));
    assert_eq!(delete(&mut s.olga, &[3]).await.0, StatusCode::CONFLICT);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE delete_after IS NOT NULL"), 0);

    // One asked to be deleted before is no news: it goes as its owner asked.
    exec(&s.app, "UPDATE organization SET delete_after = '2099-01-01', deletion_requested_at = '2026-01-01' WHERE id = 2");
    let plan = s.olga.get("/api/me/deletion").await;
    assert_eq!((outcomes(&plan), &plan["organizations"][0]["deleteAfter"]), (vec![(2, "leaves", ""), (3, "deleted", "")], &json!("2099-01-01")), "{plan}");
    assert_eq!(delete(&mut s.olga, &[3]).await.0, StatusCode::OK);
    assert_eq!(text(&s.app, "SELECT delete_after FROM organization WHERE id = 2"), "2099-01-01");
}

/// Where a deleted account is still named, by its number, in the order of the tables: what they did in
/// organizations that stay, which the pages show as a deleted account's. Beside it,
/// - `org_former_member` tells those pages whom that work names;
/// - `jira_user` keeps an import from making the person again;
/// - `scheduled_task` fails and says that somebody has to save the task again, and so does `automation_rule`,
///   which goes off;
/// - `invitation`, `password_link`, `org_join_request`, `mail_outbox` and `notification` are other
///   people's, about something she did, and so is `instance_message`, which an administrator wrote.
const KEPT: [(&str, &str); 49] = [
    ("agent_proposal", "decided_by"),
    ("agent_run", "requested_by"),
    ("agent_run", "runner_user_id"),
    ("agent_run_event", "actor_id"),
    ("attachment", "uploader_id"),
    ("automation_rule", "run_as"),
    ("change", "actor_id"),
    ("comment", "author_id"),
    ("component", "lead_id"),
    ("confluence_create", "by_user"),
    ("confluence_push", "by_user"),
    ("e2e_finding_issue", "created_by"),
    ("e2e_job", "requested_by"),
    ("e2e_job", "runner_user_id"),
    ("e2e_library_scenario", "created_by"),
    ("e2e_library_scenario", "updated_by"),
    ("e2e_library_step", "created_by"),
    ("e2e_library_step", "updated_by"),
    ("e2e_library_step_revision", "author_id"),
    ("e2e_run", "created_by"),
    ("e2e_test_file", "uploaded_by"),
    ("filter", "owner_id"),
    ("gh_installation", "claimed_by"),
    ("gh_unfinished_installation", "started_by"),
    ("instance_message", "author_id"),
    ("invitation", "invited_by"),
    ("issue", "assignee_id"),
    ("issue", "reporter_id"),
    ("jira_job", "started_by"),
    ("jira_project", "write_back_by"),
    ("jira_upload", "uploaded_by"),
    ("jira_user", "user_id"),
    ("mail_outbox", "actor_id"),
    ("notification", "actor_id"),
    ("org_export", "requested_by"),
    ("org_former_member", "user_id"),
    ("org_join_request", "decided_by"),
    ("organization", "deletion_requested_by"),
    ("organization", "founded_by"),
    ("password_link", "sent_by"),
    ("project", "lead_id"),
    ("scheduled_task", "run_as"),
    ("time_period", "changed_by"),
    ("time_period", "user_id"),
    ("wiki_deleted", "by_user"),
    ("wiki_page", "author_id"),
    ("wiki_page", "updated_by"),
    ("wiki_revision", "author_id"),
    ("worklog", "user_id"),
];

/// Every column of every table, of the core and of the modules, that points at an account.
fn account_columns(connection: &Connection) -> Vec<(String, String)> {
    let sql = "SELECT m.name, f.\"from\" FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table' AND f.\"table\" = 'user' ORDER BY 1, 2";

    query_all(connection, sql, [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
}

fn rows(connection: &Connection, table: &str, column: &str, id: i64) -> i64 {
    connection.query_row(&format!("SELECT count(*) FROM \"{table}\" WHERE \"{column}\" = ?1"), [id], |row| row.get(0)).unwrap()
}

/// A row of `table` whose columns that point at an account point at whom `account` says, and that is
/// otherwise as empty as the table allows, in organization 2, its project and its issue. So a table a
/// migration adds later is walked too, whoever remembers this test.
fn fill(connection: &Connection, table: &str, account: &dyn Fn(&str) -> i64) {
    let columns: Vec<(String, String, bool, bool, i64)> =
        query_all(connection, &format!("SELECT name, type, \"notnull\", dflt_value IS NOT NULL, pk FROM pragma_table_info('{table}')"), [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap();
    let parents: Vec<(String, String, Option<String>)> =
        query_all(connection, &format!("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list('{table}')"), [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    let (mut names, mut values) = (Vec::new(), Vec::new());

    for (name, kind, required, defaulted, key) in columns {
        let value = match parents.iter().find(|(from, _, _)| *from == name) {
            Some((_, parent, _)) if parent == "user" => account(&name).to_string(),
            Some((_, parent, _)) if parent == "organization" => "2".to_string(),
            Some((_, parent, to)) => {
                if (required || key > 0) && query_one(connection, &format!("SELECT 1 FROM \"{parent}\""), [], |row| row.get::<_, i64>(0)).unwrap().is_none() {
                    fill(connection, parent, account);
                }

                let to = to.clone().unwrap_or_else(|| "rowid".to_string());
                let of_org = if parent == "project" { " WHERE org_id = 2" } else { "" };
                format!("(SELECT \"{to}\" FROM \"{parent}\"{of_org} ORDER BY rowid DESC LIMIT 1)")
            }
            None if key > 0 && kind == "INTEGER" && !required => continue,
            None if defaulted || !(required || key > 0) => continue,
            None if kind == "TEXT" => "'filler ' || hex(randomblob(8))".to_string(),
            None if kind == "BLOB" => "x'00'".to_string(),
            None => "1".to_string(),
        };
        names.push(format!("\"{name}\""));
        values.push(value);
    }

    // One that would be a second of its kind is there already.
    let sql = format!("INSERT OR IGNORE INTO \"{table}\" ({}) VALUES ({})", names.join(", "), values.join(", "));
    connection.execute(&sql, []).unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// Every place the text `wanted` stands in, as table and column.
fn holding(connection: &Connection, wanted: &str) -> Vec<(String, String)> {
    let columns: Vec<(String, String)> = query_all(
        connection,
        "SELECT m.name, c.name FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type = 'table' ORDER BY 1, 2",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap();

    columns
        .into_iter()
        .filter(|(table, column)| {
            let sql = format!("SELECT EXISTS (SELECT 1 FROM \"{table}\" WHERE instr(lower(CAST(\"{column}\" AS TEXT)), lower(?1)) > 0)");
            connection.query_row(&sql, [wanted], |row| row.get(0)).unwrap_or_else(|error| panic!("{table}.{column}: {error}"))
        })
        .collect()
}

/// Zenobia, one of the people of organization 2 and once of organization 1, does what leaves her name
/// and her things behind, through the routes; and what other systems and a long time would leave is
/// written down beside it.
async fn a_life_in_the_organization(s: &mut Scene) -> (Client, i64) {
    let (mut zenobia, id) = s.olga.member(NAME, EMAIL).await;
    let hers = json!({ "projectKey": "OTH", "summary": "Hers", "description": "For @olga.other", "assigneeId": id });
    zenobia.post("/api/issues", hers).await;
    zenobia.post("/api/issues/OTH-1/comments", json!({ "body": "Look at it, @olga.other" })).await;
    s.olga.patch("/api/issues/OTH-1", json!({ "assigneeId": id })).await;
    s.olga.patch("/api/issues/OTH-1", json!({ "assigneeId": s.olga_id, "reporterId": id })).await;
    zenobia.post("/api/issues/OTH-1/comments", json!({ "body": "Done" })).await;
    zenobia.post("/api/issues/OTH-2/worklogs", json!({ "minutes": 30 })).await;
    zenobia.post("/api/filters", json!({ "name": "Mine", "query": "assignee = currentUser()", "shared": false })).await;
    zenobia.post("/api/filters", json!({ "name": "Everybody's", "query": "project = OTH", "shared": true })).await;
    zenobia.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-zenobia-0001" })).await;
    zenobia.post("/api/me/tokens", json!({ "name": "script" })).await;
    zenobia.patch("/api/me/mail", json!({ "language": "pl" })).await;

    // The first organization's administrator reads that she asks to join it, and invites her too.
    exec(&s.app, "UPDATE organization SET join_code = 'first-code' WHERE id = 1");
    zenobia.post("/api/org/join", json!({ "code": "first-code" })).await;
    s.admin.post("/api/notifications/read", json!({})).await;
    exec(&s.app, "UPDATE notification SET read_at = '2026-01-01' WHERE kind = 'join_request'");
    s.admin.post("/api/users", json!({ "name": NAME, "email": EMAIL })).await;

    let mapping = json!({
        "boardMode": null, "types": [], "statuses": [], "priorities": [], "createUsers": true,
        "users": [{ "account": "acc-1", "name": NAME, "email": EMAIL, "userId": id }, { "account": "acc-2", "name": "Jan Kowalski", "email": "jan@k.example", "userId": null }],
    });
    let report = json!({ "usersCreated": [NAME, "Jan Kowalski"] });
    let mut texts = vec![
        format!("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = {id}"),
        format!("INSERT INTO jira_user (org_id, account, user_id, name) VALUES (2, 'acc-1', {id}, '{NAME}')"),
        format!("INSERT INTO jira_project (project_id, remote_key, base_url, mapping, write_back_by) SELECT id, 'OTH', '', '{mapping}', {id} FROM project WHERE key = 'OTH'"),
        format!("INSERT INTO jira_job (org_id, kind, project_key, state, created_at, started_by, report) VALUES (2, 'api', 'OTH', 'done', '2026-01-01', {id}, '{report}')"),
        format!("INSERT INTO mail_suppression (email, reason, at) VALUES ('{EMAIL}', 'bounced', '2026-01-01')"),
        format!(
            "INSERT INTO scheduled_task (project_id, kind, name, slot, run_as, created_at, last_error) SELECT id, 'filler', 'Nightly', 'night', {id}, '2026-01-01',
                    '{NAME} has been deactivated, and the task runs with their permissions; save the task again to run it as yourself' FROM project WHERE key = 'OTH'"
        ),
        // Taken by her MCP client; asked for by her, and not over.
        format!(
            "INSERT INTO agent_run (id, project_id, kind, state, requested_by, runner_id, runner_name, runner_user_id, created_at)
             SELECT 71, id, 'plan', 'succeeded', {id}, 'mcp-{id}', 'MCP · {NAME}', {id}, '2026-01-01' FROM project WHERE key = 'OTH'"
        ),
        format!("INSERT INTO agent_run_event (run_id, kind, text, actor_id, at) VALUES (71, 'status', 'Taken by MCP · {NAME}', {id}, '2026-01-01')"),
        format!("INSERT INTO agent_run (id, project_id, kind, state, requested_by, created_at) SELECT 72, id, 'plan', 'queued', {id}, '2026-01-01' FROM project WHERE key = 'OTH'"),
        format!("INSERT INTO agent_run (id, project_id, kind, state, requested_by, created_at) SELECT 73, id, 'plan', 'running', {id}, '2026-01-01' FROM project WHERE key = 'OTH'"),
        format!("INSERT INTO org_setting (org_id, key, value) VALUES (2, 'agent_run_default:user:{id}', '{{}}')"),
        format!(
            "INSERT INTO e2e_job (id, project_id, state, repo, git_ref, video, trace, requested_by, runner_user_id, created_at)
             SELECT 81, id, 'succeeded', 'o/r', 'main', 'off', 'off', {id}, {id}, '2026-01-01' FROM project WHERE key = 'OTH'"
        ),
        format!("INSERT INTO e2e_job_log (job_id, seq, text) VALUES (81, 1, '[server] {NAME} sent the recording a.webm (1.0 MB) after the job ended, at 2026-01-01')"),
        format!("INSERT INTO e2e_job (id, project_id, state, repo, git_ref, video, trace, requested_by, created_at) SELECT 82, id, 'queued', 'o/r', 'main', 'off', 'off', {id}, '2026-01-01' FROM project WHERE key = 'OTH'"),
        format!("INSERT INTO e2e_job (id, project_id, state, repo, git_ref, video, trace, requested_by, created_at) SELECT 83, id, 'running', 'o/r', 'main', 'off', 'off', {id}, '2026-01-01' FROM project WHERE key = 'OTH'"),
        format!(
            "INSERT INTO mail_outbox (user_id, issue_id, kind, actor_id, created_at, next_attempt_at)
             SELECT {}, id, 'comment', {id}, '2026-01-01', '2026-01-01' FROM issue WHERE key = 'OTH-1'",
            s.olga_id
        ),
        format!("INSERT INTO org_former_member (org_id, user_id, left_at) VALUES (1, {id}, '2026-01-01')"),
        format!("UPDATE organization SET founded_by = {id}, deletion_requested_by = {id} WHERE id = 2"),
        // Her own accesses to Atlassian: the organization's connection, and API tokens beside her address, in
        // the organization she has left too.
        format!("INSERT INTO atlassian_connection (org_id, state, connected_by, connected_at) VALUES (2, 'connected', {id}, '2026-01-01')"),
        "INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at) VALUES (2, 'atlassian.refresh_token', x'00', x'00', '', '')".to_string(),
        format!("INSERT INTO org_setting (org_id, key, value) VALUES (2, 'jira:email', '\"{EMAIL}\"')"),
        "INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at) VALUES (2, 'jira.token', x'00', x'00', '', '')".to_string(),
        format!("INSERT INTO org_setting (org_id, key, value) VALUES (1, 'confluence:email', '\"{EMAIL}\"'), (1, 'jira:email', '\"{EMAIL}\"')"),
        "INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at) VALUES (1, 'confluence.token', x'00', x'00', '', '')".to_string(),
        // An agent's proposals to give the issue to her and to take it from her, and one that could not be applied.
        format!(
            "INSERT INTO agent_proposal (id, run_id, kind, payload, preview, state, note, created_at) VALUES
             (91, 71, 'update_fields', '{{\"assignee\":\"{NAME}\"}}',
              '{{\"changes\":[{{\"field\":\"summary\",\"before\":\"a\",\"after\":\"b\"}},{{\"field\":\"assignee\",\"before\":null,\"after\":\"{NAME}\"}}]}}', 'approved', NULL, '2026-01-01'),
             (92, 71, 'update_fields', '{{\"assignee\":\"Kai Gone\"}}', '{{\"changes\":[{{\"field\":\"assignee\",\"before\":\"{NAME}\",\"after\":\"Kai Gone\"}}]}}', 'failed',
              'Unknown person \"Kai Gone\" (valid: Olga Other, {NAME})', '2026-01-01')"
        ),
        // What Jira would not take of the issue assigned to her.
        format!(
            "INSERT INTO jira_problem (project_id, issue_id, subject, reason, since)
             SELECT project_id, id, 'assignee', '{NAME} has no account in Jira that is known here', '2026-01-01' FROM issue WHERE key = 'OTH-2'"
        ),
    ];
    // The keys of another account, whose number begins with hers.
    texts.push(format!("INSERT INTO secret (name, nonce, sealed, hint, updated_at) VALUES ('user:{id}0:anthropic_api_key', x'00', x'00', '', '')"));
    texts.iter().for_each(|sql| exec(&s.app, sql));

    s.app
        .db
        .write(|tx| {
            let columns = account_columns(tx);

            for (table, column) in &columns {
                if rows(tx, table, column, id) == 0 {
                    fill(tx, table, &|_| id);
                }

                // Also where the rest of the row is somebody else's: an invitation she sent, say.
                let alone = columns.iter().filter(|(other, _)| other == table).count() == 1;

                if !alone && !["agent_run", "issue", "organization"].contains(&table.as_str()) {
                    fill(tx, table, &|name| if name == column { id } else { s.olga_id });
                }

                assert!(rows(tx, table, column, id) > 0, "{table}.{column} names her");
            }

            let page = "UPDATE wiki_revision SET message = 'Version 7 from Confluence, kept by ' || ?1 || ' in place of the edits made here'";
            assert_eq!(tx.execute(page, [NAME])?, 1);

            Ok(())
        })
        .unwrap();

    (zenobia, id)
}

#[tokio::test]
async fn nothing_of_the_person_stays_but_what_is_written_here_and_no_text_of_the_application_names_them() {
    let mut s = scene().await;
    let (mut zenobia, id) = a_life_in_the_organization(&mut s).await;
    let plan = zenobia.get("/api/me/deletion").await;
    assert_eq!((outcomes(&plan), &plan["organizations"][0]["endsAtlassian"]), (vec![(2, "leaves", "")], &json!(true)), "{plan}");
    assert_eq!(plan["endsAtlassianElsewhere"], true, "organization 1, which she has left: {plan}");
    let (status, answer) = delete(&mut zenobia, &[]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    s.app
        .read(|connection| {
            let named: Vec<(String, String)> = account_columns(connection).into_iter().filter(|(table, column)| rows(connection, table, column, id) > 0).collect();
            let kept: Vec<(String, String)> = KEPT.iter().map(|(table, column)| (table.to_string(), column.to_string())).collect();
            assert_eq!(named, kept, "what still points at the account, on the left, and what is to, on the right");

            // Her name and address: in the audit logs, which are only added to and go within a year, and
            // the address among those mail is not sent to again, or a mailbox that refused it would get more.
            let log = |column: &str| ("org_audit".to_string(), column.to_string());
            assert_eq!(holding(connection, NAME), [log("actor_name"), log("target_label")]);
            assert_eq!(holding(connection, EMAIL), [("mail_suppression".to_string(), "email".to_string()), log("target_label")]);

            let keys = query_all(connection, "SELECT name FROM secret WHERE name LIKE 'user:%'", [], |row| row.get::<_, String>(0))?;
            assert_eq!(keys, [format!("user:{id}0:anthropic_api_key")], "another account's keys, whose number begins with hers, stay");
            let settings = format!("SELECT count(*) FROM org_setting WHERE key LIKE '%user:{id}' OR key IN ('jira:email', 'confluence:email')");
            assert_eq!(connection.query_row(&settings, [], |row| row.get::<_, i64>(0))?, 0);
            let secrets = "SELECT count(*) FROM org_secret WHERE name IN ('jira.token', 'confluence.token', 'atlassian.refresh_token')";
            assert_eq!(connection.query_row(secrets, [], |row| row.get::<_, i64>(0))?, 0, "nobody acts at Atlassian as her");
            assert_eq!(connection.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get::<_, i64>(0))?, 0);

            Ok(())
        })
        .unwrap();

    // What the application wrote about her says whose it was without saying who.
    let texts = |sql: &str| s.app.read(|connection| query_all(connection, sql, [], |row| row.get::<_, String>(0))).unwrap();
    let history = format!("SELECT coalesce(old_value, '') || '>' || coalesce(new_value, '') FROM change WHERE field = 'assignee' AND issue_id = (SELECT id FROM issue WHERE key = 'OTH-1') AND '{id}' IN (old_ref, new_ref) ORDER BY id");
    assert_eq!(texts(&history), [format!(">{DELETED}"), format!("{DELETED}>Olga Other")]);
    let news = format!("SELECT DISTINCT kind || ': ' || substr(text, 1, 32) FROM notification WHERE actor_id = {id} AND kind NOT LIKE 'filler%' ORDER BY 1");
    assert_eq!(texts(&news), ["comment: Deleted account commented on OTH", "join_request: Deleted account asks to join the", "mention: Deleted account mentioned you in", "mention: You were mentioned in OTH-2: Her"]);
    assert_eq!(text(&s.app, "SELECT substr(last_error, 1, 41) FROM scheduled_task WHERE name = 'Nightly'"), "Deleted account has been deactivated, and");
    assert_eq!(text(&s.app, "SELECT runner_name || '|' || (SELECT text FROM agent_run_event WHERE run_id = 71) FROM agent_run WHERE id = 71"), "MCP|Taken by MCP");
    assert_eq!(text(&s.app, "SELECT substr(text, 1, 44) FROM e2e_job_log WHERE job_id = 81"), "[server] Deleted account sent the recording ");
    let proposals = "SELECT json_extract(payload, '$.assignee') || '|' || coalesce(json_extract(preview, '$.changes[#-1].before'), '') || '|' || json_extract(preview, '$.changes[#-1].after')
                     || '|' || coalesce(note, '') FROM agent_proposal WHERE id IN (91, 92) ORDER BY id";
    assert_eq!(texts(proposals), [format!("{DELETED}||{DELETED}|"), format!("Kai Gone|{DELETED}|Kai Gone|Unknown person \"Kai Gone\" (valid: Olga Other, {DELETED})")]);
    assert_eq!(text(&s.app, "SELECT json_extract(preview, '$.changes[0].after') FROM agent_proposal WHERE id = 91"), "b", "the rest of a proposal is as it was");
    assert_eq!(text(&s.app, "SELECT reason FROM jira_problem WHERE subject = 'assignee'"), "Deleted account has no account in Jira that is known here");
    let mapping: Value = serde_json::from_str(&text(&s.app, "SELECT mapping FROM jira_project WHERE remote_key = 'OTH'")).unwrap();
    assert_eq!(mapping["users"][0], json!({ "account": "acc-1", "name": DELETED, "email": null, "userId": id }));
    assert_eq!(mapping["users"][1]["name"], "Jan Kowalski");

    // What she asked for and was not done is called off: at once, or by whoever is at it.
    assert_eq!(texts("SELECT id || ' ' || state || ' ' || cancel_requested FROM agent_run WHERE id IN (72, 73) ORDER BY id"), ["72 cancelled 0", "73 running 1"]);
    assert_eq!(texts("SELECT id || ' ' || state || ' ' || cancel_requested FROM e2e_job WHERE id IN (82, 83) ORDER BY id"), ["82 cancelled 0", "83 running 1"]);

    // The organization's pages name a deleted account where they named her.
    let boot = s.olga.get("/api/bootstrap").await;
    let former: Vec<&Value> = boot["formerUsers"].as_array().unwrap().iter().filter(|user| user["id"] == id).collect();
    assert_eq!((former.len(), &former[0]["name"], &former[0]["deleted"], &former[0]["email"]), (1, &json!(DELETED), &json!(true), &json!("")), "{boot}");
    let issue = s.olga.get("/api/issues/OTH-1").await;
    assert_eq!((&issue["reporterId"], issue["comments"].as_array().unwrap().len()), (&json!(id), 2), "{issue}");
    let log = s.olga.get("/api/org/audit?kind=member.left").await;
    assert_eq!((&log["entries"][0]["actorName"], &log["entries"][0]["targetLabel"]), (&json!(DELETED), &json!(DELETED)), "{log}");
}

#[tokio::test]
async fn somebody_of_the_same_name_in_another_organization_keeps_it_where_only_the_name_tells_whose_it_is() {
    let mut s = scene().await;
    let (_, here) = s.admin.member("Jan Kowalski", "jan@first.example").await;
    let (mut jan, there) = s.olga.member("Jan Kowalski", "jan@other.example").await;

    // The same in both organizations: a page he kept Confluence's version of, a run his MCP client took and
    // gave back since, one it took under the name he had then, after somebody else's, and a proposal.
    for (org, key, id) in [(1, "WEB", here), (2, "OTH", there)] {
        let project = format!("(SELECT id FROM project WHERE key = '{key}')");
        let run = |at: i64, runner: &str| {
            format!("INSERT INTO agent_run (id, project_id, kind, state, requested_by, runner_id, created_at) VALUES ({org}{at}, {project}, 'plan', 'succeeded', 1, {runner}, '2026-01-01')")
        };

        for sql in [
            format!("INSERT INTO wiki_space (id, key, name, created_at, org_id) VALUES ({org}00, 'DOC{org}', 'Docs', '2026-01-01', {org})"),
            format!("INSERT INTO wiki_page (id, space_id, title, created_at, updated_at) VALUES ({org}00, {org}00, 'Home', '2026-01-01', '2026-01-01')"),
            format!(
                "INSERT INTO wiki_revision (page_id, version, title, body, message, created_at)
                 VALUES ({org}00, 1, 'Home', '', 'Version 2 from Confluence, kept by Jan Kowalski in place of the edits made here', '2026-01-01')"
            ),
            run(1, "NULL"),
            run(2, &format!("'mcp-{id}'")),
            format!(
                "INSERT INTO agent_run_event (run_id, kind, text, at) VALUES ({org}1, 'status', 'Taken by MCP · Jan Kowalski', '2026-01-01'),
                 ({org}2, 'status', 'Taken by MCP · Olga Other', '2026-01-01'), ({org}2, 'status', 'Taken by MCP · Jan Before', '2026-01-01')"
            ),
            format!("INSERT INTO agent_proposal (run_id, kind, payload, created_at) VALUES ({org}1, 'update_fields', '{{\"assignee\":\"Jan Kowalski\"}}', '2026-01-01')"),
        ] {
            exec(&s.app, &sql);
        }
    }

    assert_eq!(delete(&mut jan, &[]).await.0, StatusCode::OK);

    let named = |org: i64| {
        let sql = format!(
            "SELECT message FROM wiki_revision WHERE page_id = {org}00
             UNION ALL SELECT text FROM (SELECT text FROM agent_run_event WHERE run_id IN ({org}1, {org}2) ORDER BY id)
             UNION ALL SELECT json_extract(payload, '$.assignee') FROM agent_proposal WHERE run_id = {org}1"
        );

        s.app.read(|connection| query_all(connection, &sql, [], |row| row.get::<_, String>(0))).unwrap()
    };
    let kept_by = |name: &str| format!("Version 2 from Confluence, kept by {name} in place of the edits made here");
    assert_eq!(named(1), [&kept_by("Jan Kowalski"), "Taken by MCP · Jan Kowalski", "Taken by MCP · Olga Other", "Taken by MCP · Jan Before", "Jan Kowalski"]);
    assert_eq!(named(2), [&kept_by(DELETED), "Taken by MCP", "Taken by MCP · Olga Other", "Taken by MCP", DELETED]);
}

#[tokio::test]
async fn the_address_is_free_at_once_and_the_new_account_has_nothing_of_the_old_one() {
    let mut s = scene_in(App::new(Config { registration: true, ..Config::for_tests(directory("free")) }, modules()).unwrap()).await;
    let (mut mia, mia_id) = s.olga.member("Mia Member", "mia@other.example").await;
    mia.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-mia-0001" })).await;
    assert_eq!(delete(&mut mia, &[]).await.0, StatusCode::OK);

    let mut again = Client::new(s.admin.router.clone());
    let register = |email: &str| Some(json!({ "name": "Mia Again", "email": email, "password": PASSWORD }));
    let made = again.send(Method::POST, "/api/register", register("mia@other.example")).await;
    assert_eq!(made.0, StatusCode::OK, "{}", made.1);
    let new_id = made.1["user"]["id"].as_i64().unwrap();
    assert!(new_id > mia_id, "a number of its own");
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM secret WHERE name GLOB 'user:{new_id}:*'")), 0);

    // Nobody takes the address the deleted account has, however it is given, and its row stays.
    let taken = format!("deleted-{mia_id}@deleted.invalid");
    assert_eq!(Client::new(s.admin.router.clone()).refused(Method::POST, "/api/register", register(&taken)).await, StatusCode::BAD_REQUEST);
    let person = Some(json!({ "name": "Nobody", "email": taken, "orgRole": "member" }));
    assert_eq!(s.olga.refused(Method::POST, "/api/users", person.clone()).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.olga.refused(Method::POST, "/api/invitations", person).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.olga.refused(Method::PATCH, "/api/me", Some(json!({ "email": taken, "currentPassword": PASSWORD }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/find", Some(json!({ "email": taken }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(s.admin.refused(Method::POST, "/api/admin/accounts/suspend", Some(json!({ "email": taken, "reason": "Spam" }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(invitations::password_link_for_operator(&s.app, &taken).unwrap_err().status, StatusCode::NOT_FOUND);

    // Nor does the administrator switch it on again by its number, and it is listed nowhere.
    assert_eq!(s.admin.refused(Method::POST, &format!("/api/admin/accounts/{mia_id}/restore"), Some(json!({}))).await, StatusCode::CONFLICT);
    assert_eq!(s.admin.get("/api/admin/accounts/suspended").await, json!([]));
    assert_eq!(count(&s.app, &format!("SELECT active FROM user WHERE id = {mia_id} AND deleted_at IS NOT NULL")), 0);

    // Nothing points at it any more once the organizations are gone: still nobody's row to delete.
    exec(&s.app, &format!("DELETE FROM org_former_member WHERE user_id = {mia_id}"));
    exec(&s.app, &format!("UPDATE user SET active = 1 WHERE id = {mia_id}"));
    s.app.db.write(|tx| tx.execute("UPDATE user SET email = 'given@back.example' WHERE id = ?1", [mia_id]).map_err(Into::into)).unwrap();
    assert_eq!(Client::new(s.admin.router.clone()).refused(Method::POST, "/api/register", register("given@back.example")).await, StatusCode::CONFLICT);
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM user WHERE id = {mia_id}")), 1);
}

fn directory(name: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-deletion-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

#[tokio::test]
async fn a_newcomer_in_the_lobby_and_an_owner_of_a_suspended_organization_delete_theirs() {
    let mut s = scene_in(App::new(Config { registration: true, ..Config::for_tests(directory("lobby")) }, modules()).unwrap()).await;
    let mut newcomer = Client::new(s.admin.router.clone());
    newcomer.post("/api/register", json!({ "name": "Nora New", "email": "nora@new.example", "password": PASSWORD, "joinCode": "other" })).await;
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request WHERE decision IS NULL"), 1);
    assert_eq!(newcomer.get("/api/me/deletion").await, json!({ "organizations": [], "lastOperator": false, "endsAtlassianElsewhere": false }));
    assert_eq!(delete(&mut newcomer, &[]).await.0, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request"), 0, "Olga has nobody to answer");
    assert_eq!(s.olga.get("/api/notifications").await.to_string().matches("Nora").count(), 0);

    s.admin.post("/api/admin/organizations/2/suspend", json!({ "reason": "Spam" })).await;
    assert_eq!(outcomes(&s.olga.get("/api/me/deletion").await), [(2, "deleted", "")]);
    assert_eq!(delete(&mut s.olga, &[2]).await.0, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND delete_after IS NOT NULL"), 1);
}

#[tokio::test]
async fn the_administrator_deletes_an_account_only_for_somebody_who_cannot_sign_in() {
    let mut s = scene().await;
    let (mut mia, mia_id) = s.olga.member("Mia Member", "mia@other.example").await;
    let path = "/api/admin/accounts/delete";
    let mia_s = || Some(json!({ "email": "mia@other.example", "organizations": [] }));

    // Somebody who can sign in does it themselves, the administrator's own account included.
    assert!(s.admin.post("/api/admin/accounts/find", json!({ "email": "mia@other.example" })).await.get("deletion").is_none());
    for email in ["mia@other.example", "admin@example.com"] {
        let (status, answer) = s.admin.send(Method::POST, path, Some(json!({ "email": email, "organizations": [] }))).await;
        assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "This person can sign in: only they delete their account"));
    }

    // Nobody else deletes anybody, with an API token neither.
    let token = s.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(s.admin.router.clone()) };
    mia.post("/api/org/leave", json!({})).await;

    for client in [&mut s.olga, &mut script] {
        assert_eq!(client.refused(Method::POST, path, mia_s()).await, StatusCode::FORBIDDEN);
    }

    // She has left her only organization, and asks the administrator.
    let found = s.admin.post("/api/admin/accounts/find", json!({ "email": "mia@other.example" })).await;
    assert_eq!(found["deletion"], json!({ "organizations": [], "lastOperator": false, "endsAtlassianElsewhere": false }), "{found}");
    assert_eq!(s.admin.send(Method::POST, path, mia_s()).await.0, StatusCode::OK);
    assert_eq!(text(&s.app, &format!("SELECT name FROM user WHERE id = {mia_id}")), DELETED);
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE barred_address IS NOT NULL"), 0, "she was not suspended");

    // Of an organization the person does not own the administrator reads only that one goes off Atlassian.
    let (_, kai_id) = s.olga.member("Kai Member", "kai@other.example").await;
    exec(&s.app, &format!("INSERT INTO atlassian_connection (org_id, state, connected_by, connected_at) VALUES (2, 'connected', {kai_id}, '2026-01-01')"));
    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "kai@other.example", "reason": "Spam" })).await;
    let found = s.admin.post("/api/admin/accounts/find", json!({ "email": "kai@other.example" })).await;
    assert_eq!(found["deletion"], json!({ "organizations": [], "lastOperator": false, "endsAtlassianElsewhere": true }), "{found}");
    assert_eq!(s.admin.send(Method::POST, path, Some(json!({ "email": "kai@other.example", "organizations": [] }))).await.0, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM atlassian_connection"), 0);

    // The owner of an organization nobody else can sign in to: it goes with the account, as the
    // administrator read, and its log does not say which account did it.
    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "olga@other.example", "reason": "Spam" })).await;
    let listed = s.admin.get("/api/admin/accounts/suspended").await;
    assert_eq!(outcomes(&listed[0]["deletion"]), [(2, "deleted", "")], "{listed}");
    let before = count(&s.app, "SELECT max(id) FROM org_audit");
    let olga_s = |organizations: Value| Some(json!({ "email": "olga@other.example", "organizations": organizations }));
    assert_eq!(s.admin.refused(Method::POST, path, olga_s(json!([]))).await, StatusCode::CONFLICT);
    assert_eq!(s.admin.send(Method::POST, path, olga_s(json!([2]))).await.0, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE id = 2 AND delete_after IS NOT NULL"), 1);
    let entries = format!("SELECT group_concat(kind || ' ' || actor_label || ' ' || target_label, '; ') FROM (SELECT * FROM org_audit WHERE org_id = 2 AND id > {before} ORDER BY id)");
    assert_eq!(text(&s.app, &entries), format!("org.deletion_requested instance Other company; member.removed instance {DELETED}"));
}

#[tokio::test]
async fn the_address_of_a_suspended_account_stays_closed_after_it_is_deleted() {
    let mut s = scene_in(App::new(Config { registration: true, ..Config::for_tests(directory("barred")) }, modules()).unwrap()).await;
    s.olga.member("Mia Member", "mia@other.example").await;
    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "mia@other.example", "reason": "Invitations sent to strangers" })).await;
    s.admin.post("/api/admin/accounts/delete", json!({ "email": "mia@other.example", "organizations": [] })).await;
    let kept = text(&s.app, "SELECT barred_address FROM user WHERE suspended_at IS NULL AND barred_address IS NOT NULL");
    assert!(!kept.contains("mia"), "nothing readable of it: {kept}");
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE email LIKE 'mia%' OR suspension_reason IS NOT NULL"), 0);

    // Not registered, however it is spelled, nor taken by another account.
    let register = Some(json!({ "name": "Mia Again", "email": " Mia@Other.example ", "password": PASSWORD }));
    let (status, answer) = Client::new(s.admin.router.clone()).send(Method::POST, "/api/register", register).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "Somebody already uses that e-mail address"));
    let moved = Some(json!({ "email": "mia@other.example", "currentPassword": PASSWORD }));
    assert_eq!(s.olga.refused(Method::PATCH, "/api/me", moved).await, StatusCode::CONFLICT);
    assert!(s.admin.post("/api/admin/accounts/find", json!({ "email": "mia@other.example" })).await.is_null());

    // An owner who invites it is told what they are told of any address an account has, and lets nobody in.
    let person = |email: &str| json!({ "name": "Mia Again", "email": email, "password": PASSWORD });
    s.admin.member("Kai Elsewhere", "kai@both.example").await;
    let of_an_account = s.olga.post("/api/users", person("kai@both.example")).await;
    let invited = s.olga.post("/api/users", person("mia@other.example")).await;
    let fields = |answer: &Value| answer.as_object().unwrap().keys().filter(|key| *key != "link").cloned().collect::<Vec<_>>();
    assert_eq!((fields(&invited), &invited["email"]), (fields(&of_an_account), &json!("mia@other.example")), "{invited}");
    let link = invited["link"].as_str().unwrap().rsplit_once('#').unwrap().1.to_string();
    let answer = Some(json!({ "token": link, "password": PASSWORD }));
    // As any account the link does not set a password for refuses: its holder learns nothing of the suspension.
    assert_eq!(Client::new(s.admin.router.clone()).refused(Method::POST, "/api/invitations/accept", answer.clone()).await, StatusCode::UNAUTHORIZED);

    // The account it made is suspended, and restoring it is how the administrator opens the address.
    let listed = s.admin.get("/api/admin/accounts/suspended").await;
    assert_eq!((listed.as_array().unwrap().len(), &listed[0]["email"]), (1, &json!("mia@other.example")), "{listed}");
    assert_eq!(listed[0]["suspension"]["reason"], "An account with this address was deleted while it was suspended");
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE barred_address IS NOT NULL"), 0);
    s.admin.post(&format!("/api/admin/accounts/{}/restore", listed[0]["id"]), json!({})).await;
    assert_eq!(Client::new(s.admin.router.clone()).send(Method::POST, "/api/invitations/accept", answer).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_address_is_told_and_a_closed_one_hears_nothing_when_somebody_registers_with_it() {
    let (resend, url): (Arc<Resend>, String) = Resend::start();
    let config = Config { registration: true, resend_url: url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory("mail")) };
    let mut s = scene_in(App::new(config, modules()).unwrap()).await;
    let (mut mia, _) = s.olga.member("Mia Member", "mia@other.dev").await;
    s.olga.member("Kai Member", "kai@other.dev").await;
    s.admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    mia.patch("/api/me/mail", json!({ "language": "pl" })).await;

    assert_eq!(delete(&mut mia, &[]).await.0, StatusCode::OK);
    let letter = resend.last();
    assert_eq!((resend.count(), &letter["to"][0], &letter["subject"]), (1, &json!("mia@other.dev"), &json!("Twoje konto w TeamHub zostało usunięte")));
    assert!(!letter.to_string().contains("Mia Member"), "{letter}");

    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "kai@other.dev", "reason": "Spam" })).await;
    s.admin.post("/api/admin/accounts/delete", json!({ "email": "kai@other.dev", "organizations": [] })).await;
    assert_eq!((resend.count(), &resend.last()["subject"]), (2, &json!("Your TeamHub account is deleted")));
    let register = json!({ "name": "Kai Again", "email": "kai@other.dev", "password": PASSWORD });
    assert_eq!(Client::new(s.admin.router.clone()).post("/api/register", register).await, json!({ "confirmationSent": true }), "the answer is any address's");
    assert_eq!(resend.count(), 2, "and nothing is sent");
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE email = 'kai@other.dev'"), 0);
}

/// Mail goes out, so an address can be confirmed: until it is, it takes an API token for Jira from no
/// organization but one the person owns, or anybody could take an organization's by naming its address.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_nobody_confirmed_takes_no_token_from_an_organization_the_person_does_not_own() {
    let (_resend, url): (Arc<Resend>, String) = Resend::start();
    let config = Config { resend_url: url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory("token")) };
    let mut s = scene_in(App::new(config, modules()).unwrap()).await;
    let (mut mia, mia_id) = s.olga.member("Mia Member", "jira@other.dev").await;
    s.admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    exec(&s.app, "INSERT INTO org_setting (org_id, key, value) VALUES (2, 'jira:email', '\"Jira@other.dev\"')");
    exec(&s.app, "INSERT INTO org_secret (org_id, name, nonce, sealed, hint, updated_at) VALUES (2, 'jira.token', x'00', x'00', '', '')");

    for (proven, role, theirs) in [(1, "member", true), (0, "owner", true), (0, "member", false)] {
        exec(&s.app, &format!("UPDATE user SET email_proven = {proven} WHERE id = {mia_id}"));
        exec(&s.app, &format!("UPDATE org_member SET role = '{role}' WHERE user_id = {mia_id}"));
        assert_eq!(mia.get("/api/me/deletion").await["organizations"][0]["endsAtlassian"], theirs, "{proven} {role}");
    }

    assert_eq!(delete(&mut mia, &[]).await.0, StatusCode::OK);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_secret WHERE org_id = 2 AND name = 'jira.token'"), 1);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_setting WHERE org_id = 2 AND key = 'jira:email'"), 1);
}

/// A request that was let in just before the account was deleted, and writes only after.
#[tokio::test]
async fn what_was_asked_for_as_the_account_was_being_deleted_is_refused_once_it_is_gone() {
    let mut s = scene_in(App::new(Config { registration: true, ..Config::for_tests(directory("late")) }, modules()).unwrap()).await;
    let mut nora = Client::new(s.admin.router.clone());
    let made = nora.post("/api/register", json!({ "name": "Nora New", "email": "nora@new.example", "password": PASSWORD })).await;
    let nora_id = made["user"]["id"].as_i64().unwrap();
    let (mut mia, mia_id) = s.olga.member("Mia Member", "mia@other.example").await;
    let let_in = s.app.read(|connection| acting_in(connection, mia_id, 2)).unwrap().unwrap();
    assert_eq!(delete(&mut nora, &[]).await.0, StatusCode::OK);
    assert_eq!(delete(&mut mia, &[]).await.0, StatusCode::OK);

    let caller = Account::Newcomer(Newcomer { id: nora_id, name: "Nora New".to_string(), email: "nora@new.example".to_string() });
    let client = ClientIp { ip: None, trusted: false };
    let organizations = count(&s.app, "SELECT count(*) FROM organization");
    let refused = [
        signup::found(&s.app, &caller, "Too late", &client, None, false).err(),
        s.app.write(caller.actor(), |tx| joining::ask(tx, &caller, "other")).err(),
        s.app.write(caller.actor(), |tx| users::change_newcomer(tx, nora_id, &UserPatch { name: Some("Nora Again".to_string()), ..Default::default() })).err(),
        s.app.db.write(|tx| personal_keys::set(&s.app, tx, &let_in, "anthropic_api_key", "sk-ant-mia-0001")).err(),
    ];

    for error in refused {
        assert_eq!(error.expect("refused").message, "The account of whoever started this has been deleted");
    }

    assert_eq!(count(&s.app, "SELECT count(*) FROM organization"), organizations);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_join_request"), 0);
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM secret WHERE name GLOB 'user:{mia_id}:*'")), 0);
    assert_eq!(text(&s.app, &format!("SELECT name FROM user WHERE id = {nora_id}")), DELETED);
}

#[tokio::test]
async fn a_person_of_two_organizations_leaves_both_and_work_they_started_says_why_it_stops() {
    let mut s = scene().await;
    let (_, kai_id) = s.admin.member("Kai Both", "kai@both.example").await;
    join_org(&s.app, 2, kai_id);
    let (_, mut kai) = login(&s.admin, "kai@both.example", PASSWORD).await;
    act_in(&s.app, kai_id, 2);
    kai.get("/api/bootstrap").await;
    let issues = count(&s.app, "SELECT count(*) FROM issue");
    assert_eq!(delete(&mut kai, &[]).await.0, StatusCode::OK);

    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM org_member WHERE user_id = {kai_id}")), 0);
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM org_former_member WHERE user_id = {kai_id}")), 2);
    assert_eq!((count(&s.app, "SELECT count(*) FROM issue"), count(&s.app, "SELECT count(*) FROM organization WHERE delete_after IS NOT NULL")), (issues, 0));
    let refused = s.app.read(|connection| accounts::refuse_work(connection, kai_id)).unwrap_err();
    assert_eq!(refused.message, "The account of whoever started this has been deleted");
    assert_eq!(s.olga.get("/api/org").await["name"], "Other company");
}
