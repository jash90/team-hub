//! A person's place in one organization (TEAM-62): their role and whether they are active there
//! are the membership's, owners name owners, and a person leaves or is removed from one
//! organization without anything changing in their others.

mod common;

use axum::http::{Method, StatusCode};
use common::{act_in, join_org, other_org, test_app, Client};
use hub_app::App;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

/// Organization 1 (the instance's administrator owns it, with the private project WEB) and
/// organization 2 (Olga owns it, with the private project OTH), and Bart, a member of both and of
/// both projects, signed in twice: once acting in each organization.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    bart: Client,
    bart_in_second: Client,
    bart_id: i64,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop", "isPrivate": true })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things", "isPrivate": true })).await;

    let (bart, bart_id) = admin.member("Bart Both", "bart@example.com").await;
    join_org(&app, 2, bart_id);
    admin.put(&format!("/api/projects/WEB/members/{bart_id}"), json!({ "role": "member" })).await;
    olga.put(&format!("/api/projects/OTH/members/{bart_id}"), json!({ "role": "member" })).await;

    let mut bart_in_second = Client::new(admin.router.clone());
    bart_in_second.post("/api/login", json!({ "email": "bart@example.com", "password": "long enough" })).await;
    act_in(&app, bart_id, 2);

    Scene { app, admin, olga, bart, bart_in_second, bart_id }
}

fn project_keys(list: &Value) -> Vec<String> {
    let mut keys: Vec<String> = list.as_array().expect("projects").iter().map(|project| project["key"].as_str().unwrap_or("").to_string()).collect();
    keys.sort();

    keys
}

fn ids(list: &Value) -> Vec<i64> {
    list.as_array().expect("a list").iter().map(|item| item["id"].as_i64().unwrap_or_default()).collect()
}

fn runner_ids(list: &Value) -> Vec<String> {
    list.as_array().expect("runners").iter().map(|runner| runner["id"].as_str().unwrap_or("").to_string()).collect()
}

fn count(app: &App, sql: &str, user_id: i64) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [user_id], |row| row.get(0))?)).expect("a count")
}

/// A client that sends the person's API token, made in the organization the client acts in.
async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "machine" })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(person.router.clone());
    client.bearer = Some(token);

    client
}

async fn announce_runner(machine: &mut Client, id: &str) {
    machine.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": id, "name": "Laptop", "kinds": ["implement"], "version": "0.1.0" })).await;
    machine.post("/api/m/e2e/jobs/claim", json!({ "runnerId": id, "runnerName": "Laptop", "pinnedOnly": true, "version": "0.1.0" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removal_from_one_organization_leaves_everything_of_the_other_as_it_was() {
    let Scene { app, mut admin, mut olga, mut bart, mut bart_in_second, bart_id } = scene().await;

    let mut first_machine = with_token(&mut bart).await;
    let mut second_machine = with_token(&mut bart_in_second).await;
    // The same runner id in both: each organization has its own runner by that name.
    announce_runner(&mut first_machine, "laptop").await;
    announce_runner(&mut second_machine, "laptop").await;
    app.db
        .write(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO desktop_pairing (id, code, secret_hash, name, user_id, created_at, expires_at, org_id) VALUES
                    ('p1', 'AAAA2222', 'x', 'Desktop', {bart_id}, '2026-01-01', '2999-01-01', 1),
                    ('p2', 'BBBB3333', 'y', 'Desktop', {bart_id}, '2026-01-01', '2999-01-01', 2);
                 INSERT INTO invitation (user_id, token_hash, email, sent_at, expires_at, kind)
                    VALUES ({bart_id}, 'digest', 'bart@example.com', '2026-12-01', '2999-01-01', 'invite');"
            ))?;
            Ok(())
        })
        .unwrap();
    assert_eq!(runner_ids(&olga.get("/api/runners").await), ["laptop"]);

    olga.delete(&format!("/api/users/{bart_id}/membership")).await;

    // Gone from organization 2: the membership, OTH, its token, its runners, its pairing.
    assert!(!ids(&olga.get("/api/users").await).contains(&bart_id));
    assert_eq!(second_machine.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(runner_ids(&olga.get("/api/runners").await), Vec::<String>::new());
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM project_member m JOIN project p ON p.id = m.project_id WHERE p.key = 'OTH' AND m.user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM api_token WHERE org_id = 2 AND user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM desktop_pairing WHERE org_id = 2 AND user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1", bart_id), 0, "an invitation to come in");

    // Organization 1 as it was: the membership, WEB, the token, the runner, the pairing, the session.
    assert_eq!(project_keys(&bart.get("/api/projects").await), ["WEB"]);
    assert_eq!(project_keys(&first_machine.get("/api/projects").await), ["WEB"]);
    assert!(ids(&admin.get("/api/users").await).contains(&bart_id));
    assert_eq!(runner_ids(&admin.get("/api/runners").await), ["laptop"]);
    assert_eq!(count(&app, "SELECT count(*) FROM project_member m JOIN project p ON p.id = m.project_id WHERE p.key = 'WEB' AND m.user_id = ?1", bart_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM desktop_pairing WHERE org_id = 1 AND user_id = ?1", bart_id), 1);

    // The session that acted in organization 2 acts in organization 1 now, the one he still has.
    assert_eq!(project_keys(&bart_in_second.get("/api/projects").await), ["WEB"]);
    assert_eq!(bart_in_second.get("/api/bootstrap").await["user"]["id"], bart_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_keeps_an_active_owner_who_can_sign_in_and_owners_name_owners() {
    let Scene { mut olga, mut bart_in_second, bart_id, .. } = scene().await;
    let olga_id = olga.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let olga_path = format!("/api/users/{olga_id}");
    let last = |answer: (StatusCode, Value)| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"]["message"], "This is the last owner of the organization");
    };

    last(olga.send(Method::POST, "/api/org/leave", Some(json!({}))).await);
    last(olga.send(Method::PATCH, &olga_path, Some(json!({ "orgRole": "member" }))).await);
    last(olga.send(Method::PATCH, &olga_path, Some(json!({ "active": false }))).await);
    last(olga.send(Method::DELETE, &format!("{olga_path}/membership"), None).await);

    // An owner who has never set a password may never come, so does not count.
    let piotr = olga.post("/api/users", json!({ "name": "Piotr Paperless", "email": "piotr@other.example" })).await;
    let piotr_path = format!("/api/users/{}", piotr["id"]);
    assert_eq!(olga.patch(&piotr_path, json!({ "orgRole": "owner" })).await["orgRole"], "owner");
    last(olga.send(Method::POST, "/api/org/leave", Some(json!({}))).await);

    // A member is not an owner, so names nobody one.
    assert_eq!(bart_in_second.refused(Method::PATCH, &piotr_path, Some(json!({ "orgRole": "member" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.patch(&format!("/api/users/{bart_id}"), json!({ "orgRole": "owner" })).await["orgRole"], "owner");
    // Now an owner, Bart takes the role back from the one who never came.
    assert_eq!(bart_in_second.patch(&piotr_path, json!({ "orgRole": "member" })).await["orgRole"], "member");

    // With Bart there, Olga may go; her only organization, so her session ends with it.
    olga.post("/api/org/leave", json!({})).await;
    assert_eq!(olga.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    let mut again = Client::new(olga.router.clone());
    let (status, _) = again.send(Method::POST, "/api/login", Some(json!({ "email": "olga@other.example", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the account stays, with no organization to sign in to");

    // Bart is the last one now.
    last(bart_in_second.send(Method::PATCH, &format!("/api/users/{bart_id}"), Some(json!({ "orgRole": "member" }))).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_leaves_one_organization_and_their_session_moves_to_the_other() {
    let Scene { app, mut admin, mut bart, mut bart_in_second, bart_id, .. } = scene().await;

    bart_in_second.post("/api/org/leave", json!({})).await;
    assert_eq!(project_keys(&bart_in_second.get("/api/projects").await), ["WEB"], "the session acts in organization 1 now");
    assert_eq!(project_keys(&bart.get("/api/projects").await), ["WEB"]);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", bart_id), 1);

    // Leaving the last one ends every session; the account stays.
    bart.post("/api/org/leave", json!({})).await;
    assert_eq!(bart.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(bart_in_second.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1", bart_id), 1);
    assert!(!ids(&admin.get("/api/users").await).contains(&bart_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_in_one_organization_a_person_works_on_in_the_other() {
    let Scene { app, mut olga, mut bart, mut bart_in_second, bart_id, .. } = scene().await;
    let mut first_machine = with_token(&mut bart).await;
    let mut second_machine = with_token(&mut bart_in_second).await;
    let path = format!("/api/users/{bart_id}");

    let off = olga.patch(&path, json!({ "active": false })).await;
    assert_eq!(off["active"], false);

    // The session that acted in organization 2 moved to organization 1; the token of organization 2
    // does nothing while he is switched off there, the one of organization 1 works.
    assert_eq!(project_keys(&bart_in_second.get("/api/projects").await), ["WEB"]);
    assert_eq!(project_keys(&first_machine.get("/api/projects").await), ["WEB"]);
    assert_eq!(second_machine.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&app, "SELECT active FROM org_member WHERE org_id = 1 AND user_id = ?1", bart_id), 1);
    assert_eq!(count(&app, "SELECT active FROM user WHERE id = ?1", bart_id), 1, "the account is everybody's, and stays active");
    // Still one of organization 2's people, to be switched on again.
    assert!(ids(&olga.get("/api/users").await).contains(&bart_id));

    olga.patch(&path, json!({ "active": true })).await;
    assert_eq!(project_keys(&second_machine.get("/api/projects").await), ["OTH"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_stays_on_the_issues_and_is_shown_as_one_but_offered_for_nothing() {
    let Scene { app, mut admin, mut olga, mut bart_in_second, bart_id, .. } = scene().await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Bart's work", "assigneeId": bart_id })).await;
    bart_in_second.post("/api/issues/OTH-1/comments", json!({ "body": "On it" })).await;
    bart_in_second.put("/api/issues/OTH-1/watch", json!({ "watching": true })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM watcher WHERE user_id = ?1", bart_id), 1);

    // He also reported OTH-2 and only logged work on OTH-3, so the pages name him there too.
    bart_in_second.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Reported by Bart" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Worked on by Bart" })).await;
    bart_in_second.post("/api/issues/OTH-3/worklogs", json!({ "minutes": 30, "startedAt": "2026-12-01T09:00:00Z" })).await;

    olga.delete(&format!("/api/users/{bart_id}/membership")).await;

    // Still assignee of OTH-1 and reporter of OTH-2, he is told of nothing that happens there now.
    olga.post("/api/issues/OTH-1/comments", json!({ "body": "Taking over, @bart.both" })).await;
    olga.post("/api/issues/OTH-2/comments", json!({ "body": "Seen" })).await;
    let done = olga.get("/api/projects/OTH").await["statuses"].as_array().unwrap().iter().find(|status| status["category"] == "done").unwrap()["id"].clone();
    olga.patch("/api/issues/OTH-1", json!({ "statusId": done })).await;
    olga.patch("/api/issues/OTH-2", json!({ "statusId": done })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM notification WHERE user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM mail_outbox WHERE user_id = ?1", bart_id), 0);

    let boot = olga.get("/api/bootstrap").await;
    assert!(!ids(&boot["users"]).contains(&bart_id));
    let former = &boot["formerUsers"];
    assert_eq!(ids(former), [bart_id], "{former}");
    assert_eq!((former[0]["name"].as_str(), former[0]["former"].as_bool(), former[0]["email"].as_str()), (Some("Bart Both"), Some(true), Some("")));
    assert!(former[0].get("orgRole").is_none());
    // Organization 1, where he still is, has nobody to show as one.
    assert_eq!(admin.get("/api/bootstrap").await["formerUsers"], json!([]));

    // The issue keeps him, other fields change as before, and nobody gives him work any more.
    let issue = olga.get("/api/issues/OTH-1").await;
    assert_eq!(issue["assigneeId"], bart_id);
    assert_eq!(olga.patch("/api/issues/OTH-1", json!({ "summary": "Bart's old work" })).await["assigneeId"], bart_id);
    let (status, _) = olga.send(Method::POST, "/api/issues", Some(json!({ "projectKey": "OTH", "summary": "New", "assigneeId": bart_id }))).await;
    assert!(status.is_client_error(), "{status}");
    olga.patch("/api/issues/OTH-1", json!({ "assigneeId": null })).await;
    let (status, _) = olga.send(Method::PATCH, "/api/issues/OTH-1", Some(json!({ "assigneeId": bart_id }))).await;
    assert!(status.is_client_error(), "{status}");

    // He hears nothing more of it.
    assert_eq!(count(&app, "SELECT count(*) FROM watcher WHERE user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM notification WHERE org_id = 2 AND user_id = ?1", bart_id), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_is_not_removed_by_another_member_nor_found_in_another_organization() {
    let Scene { mut admin, mut olga, mut bart, bart_id, .. } = scene().await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();

    assert_eq!(bart.refused(Method::DELETE, &format!("/api/users/{admin_id}/membership"), None).await, StatusCode::FORBIDDEN);
    // Olga owns organization 2; the administrator is no person of hers.
    assert_eq!(olga.refused(Method::DELETE, &format!("/api/users/{admin_id}/membership"), None).await, StatusCode::NOT_FOUND);
    // Removed from organization 2, Bart is no longer found there.
    olga.delete(&format!("/api/users/{bart_id}/membership")).await;
    assert_eq!(olga.refused(Method::DELETE, &format!("/api/users/{bart_id}/membership"), None).await, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::PATCH, &format!("/api/users/{bart_id}"), Some(json!({ "active": true }))).await, StatusCode::NOT_FOUND);
}

/// The instance's administrator counts only while they can sign in: one who never set a password
/// is no administrator to fall back on.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_administrator_of_the_instance_is_the_last_one_who_can_sign_in() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let paperless = admin.post("/api/users", json!({ "name": "Paweł Paperless", "email": "pawel@example.com", "role": "admin" })).await;
    assert_eq!(paperless["role"], "admin");

    let answer = admin.send(Method::PATCH, &format!("/api/users/{admin_id}"), Some(json!({ "role": "member" }))).await;
    assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
    assert_eq!(answer.1["error"]["message"], "This is the last administrator of this instance");

    // One who can sign in is somebody to fall back on.
    let (_, igor_id) = admin.member("Igor Operator", "igor@example.com").await;
    admin.patch(&format!("/api/users/{igor_id}"), json!({ "role": "admin" })).await;
    assert_eq!(admin.patch(&format!("/api/users/{admin_id}"), json!({ "role": "member" })).await["role"], "member");
}

/// A link sent to an administrator stays when they become a member: it hands over less than it
/// was sent for. Only a promotion takes a link away, which would otherwise hand over an account
/// administering the instance. So the instance's administrator who only acts in an organization
/// cannot withdraw the owners' invitations there by taking the role away.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_promotion_to_the_instances_administrator_takes_a_pending_link_away() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@example.com").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let zofia = admin.post("/api/users", json!({ "name": "Zofia Maj", "email": "zofia@example.com" })).await;
    // The instance's administrator now only acts in the organization.
    anna.patch(&format!("/api/users/{admin_id}"), json!({ "orgRole": "member" })).await;
    let zofia_id = zofia["id"].as_i64().unwrap();
    let path = format!("/api/users/{zofia_id}");
    let pending = |app: &App| count(app, "SELECT count(*) FROM invitation WHERE user_id = ?1", zofia_id);
    let invite = |app: &App| {
        app.db
            .write(|tx| {
                tx.execute(
                    "INSERT OR REPLACE INTO invitation (user_id, token_hash, email, invited_by, sent_at, expires_at, kind)
                     VALUES (?1, 'digest', 'zofia@example.com', ?2, '2026-12-01', '2999-01-01', 'invite')",
                    (zofia_id, anna_id),
                )?;
                Ok(())
            })
            .unwrap()
    };

    admin.patch(&path, json!({ "role": "admin" })).await;
    invite(&app);
    admin.patch(&path, json!({ "role": "member" })).await;
    assert_eq!(pending(&app), 1, "a member's link hands over less than it was sent for");

    admin.patch(&path, json!({ "role": "admin" })).await;
    assert_eq!(pending(&app), 0, "an administrator's account is not handed to a link sent for a member's");
}

/// A shared runner is handed what its work needs. For a test job that is the organization's own
/// (the project's secrets, a token of the GitHub App), which its owners hold anyway, so an owner's
/// runner may be shared. For an agent run it is the requester's own model key, kept on their
/// account for every organization, so only the instance's administrator runs a shared one.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_shares_a_test_runner_but_only_the_instances_administrator_an_agent_runner() {
    let Scene { mut admin, mut olga, mut bart_in_second, .. } = scene().await;
    let mut owners = with_token(&mut olga).await;
    let mut members = with_token(&mut bart_in_second).await;
    let tests = |shared: bool| json!({ "runnerId": "cloud", "runnerName": "Cloud", "interactive": false, "shared": shared, "version": "0.1.0" });
    let agents = json!({ "runnerId": "cloud", "name": "Cloud", "kinds": ["implement"], "interactive": false, "shared": true, "version": "0.1.0" });

    assert_eq!(owners.post("/api/m/e2e/jobs/claim", tests(true)).await, Value::Null);
    let listed = olga.get("/api/runners").await;
    assert_eq!(listed[0]["shared"], true, "{listed}");
    assert_eq!(members.refused(Method::POST, "/api/m/e2e/jobs/claim", Some(json!({ "runnerId": "bart-cloud", "interactive": false, "shared": true }))).await, StatusCode::FORBIDDEN);
    assert_eq!(owners.refused(Method::POST, "/api/m/agents/runners/heartbeat", Some(agents.clone())).await, StatusCode::FORBIDDEN);

    // The instance's administrator runs a shared agent runner, called `cloud` as well: its own,
    // in organization 1.
    let mut operators = with_token(&mut admin).await;
    operators.post("/api/m/agents/runners/heartbeat", agents).await;
    let mut first: Vec<String> = runner_ids(&admin.get("/api/runners").await);
    first.sort();
    assert_eq!(first, ["cloud"]);

    // Within one organization an id stays its first person's.
    let (status, _) = members.send(Method::POST, "/api/m/e2e/jobs/claim", Some(tests(false))).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

/// A queued agent run of somebody taken out of the organization waits for nobody: no shared
/// runner takes it, and so none is handed their model key for the organization's work.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_members_queued_run_is_offered_to_no_runner() {
    let Scene { mut admin, mut bart, bart_id, .. } = scene().await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    bart.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-bart-0001" })).await;
    let run = bart.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement" })).await;
    assert_eq!(run["state"], "queued", "{run}");

    let mut cloud = with_token(&mut admin).await;
    let claim = json!({ "runnerId": "cloud", "kinds": ["implement"] });
    cloud.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "cloud", "name": "Cloud", "kinds": ["implement"], "interactive": false, "shared": true, "version": "0.1.0" })).await;

    admin.delete(&format!("/api/users/{bart_id}/membership")).await;
    assert_eq!(cloud.post("/api/m/agents/runs/claim", claim).await, Value::Null);
}
