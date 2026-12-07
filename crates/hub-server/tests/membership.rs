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
    // In organization 1 he watches WEB-1 and is told he was given it.
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "For Bart", "assigneeId": bart_id })).await;
    bart.put("/api/issues/WEB-1/watch", json!({ "watching": true })).await;
    let watched = "SELECT count(*) FROM watcher w JOIN issue i ON i.id = w.issue_id JOIN project p ON p.id = i.project_id WHERE p.org_id = 1 AND w.user_id = ?1";
    let told = "SELECT count(*) FROM notification WHERE org_id = 1 AND user_id = ?1";
    let (watching, notifications) = (count(&app, watched, bart_id), count(&app, told, bart_id));
    assert!(watching > 0 && notifications > 0, "{watching} watched, {notifications} told");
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
    // Both runners by that name, each module's, not only one of them (the list merges the two).
    for table in ["agent_runner", "e2e_runner"] {
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table} WHERE org_id = 1 AND user_id = ?1"), bart_id), 1, "{table} of organization 1");
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table} WHERE org_id = 2 AND user_id = ?1"), bart_id), 0, "{table} of organization 2");
    }
    assert_eq!((count(&app, watched, bart_id), count(&app, told, bart_id)), (watching, notifications), "what he watches and was told in organization 1");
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
    // The account stays, with no organization to sign in to; the right password is answered as a
    // wrong one, so the answer does not tell a right guess.
    let right = again.send(Method::POST, "/api/login", Some(json!({ "email": "olga@other.example", "password": "long enough" }))).await;
    let wrong = again.send(Method::POST, "/api/login", Some(json!({ "email": "olga@other.example", "password": "not the one" }))).await;
    assert_eq!(right.0, StatusCode::UNAUTHORIZED, "{}", right.1);
    assert_eq!(right, wrong);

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
    // A page still open on organization 2 writes nothing into organization 1 by its keys: the moved
    // session has another CSRF token, which the page gets once it loads again.
    let own = json!({ "name": "Bart Both" });
    assert_eq!(bart_in_second.refused(Method::PATCH, &path, Some(own.clone())).await, StatusCode::FORBIDDEN);
    bart_in_second.get("/api/bootstrap").await;
    bart_in_second.patch(&path, own).await;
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
    // Mail about it, which goes out only to those who may read the issue then, is pinned in
    // mail_outbox.rs (`a_former_member_is_mailed_nothing_more_about_the_organizations_issues`).
    assert_eq!(count(&app, "SELECT count(*) FROM notification WHERE user_id = ?1", bart_id), 0);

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

/// Somebody removed from every organization they had, or who left it, signs in nowhere; an owner
/// takes them back by the address of their account, which comes back as it was: their name and
/// password, and nothing of what went with the membership.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_takes_a_former_member_back_by_the_address_of_their_account() {
    let app = test_app(modules());
    let mut config = app.config.clone();
    config.registration = true;
    let app = App::new(config, modules()).expect("an instance open to registration");
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop", "isPrivate": true })).await;
    let (_, bart_id) = admin.member("Bart Both", "bart@example.com").await;
    admin.put(&format!("/api/projects/WEB/members/{bart_id}"), json!({ "role": "member" })).await;
    admin.delete(&format!("/api/users/{bart_id}/membership")).await;

    let mut bart = Client::new(admin.router.clone());
    let login = json!({ "email": "bart@example.com", "password": "long enough" });
    assert_eq!(bart.refused(Method::POST, "/api/login", Some(login.clone())).await, StatusCode::UNAUTHORIZED);
    // Nobody else takes his address, and registering with it makes no new account.
    let (status, _) = Client::new(admin.router.clone()).send(Method::POST, "/api/register", Some(json!({ "name": "Not Bart", "email": "bart@example.com", "password": "taken over" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // What the owner types for name and password is the account's, not theirs to change.
    let back = admin.post("/api/users", json!({ "name": "Someone Else", "email": "Bart@Example.com", "password": "chosen by the owner", "orgRole": "member" })).await;
    assert_eq!((back["id"].as_i64(), back["name"].as_str(), back["orgRole"].as_str()), (Some(bart_id), Some("Bart Both"), Some("member")), "{back}");
    assert!(ids(&admin.get("/api/users").await).contains(&bart_id));
    assert_eq!(admin.get("/api/bootstrap").await["formerUsers"], json!([]));

    bart.post("/api/login", login).await;
    assert_eq!(bart.get("/api/bootstrap").await["user"]["id"], bart_id);
    assert_eq!(project_keys(&bart.get("/api/projects").await), Vec::<String>::new(), "his place in WEB went with the membership");
    let (status, _) = Client::new(admin.router.clone()).send(Method::POST, "/api/login", Some(json!({ "email": "bart@example.com", "password": "chosen by the owner" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // An address somebody of the organization, or of nobody's past here, already uses is a conflict.
    let (status, _) = admin.send(Method::POST, "/api/users", Some(json!({ "name": "Bart Again", "email": "bart@example.com" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let (status, _) = olga.send(Method::POST, "/api/users", Some(json!({ "name": "Bart", "email": "bart@example.com" }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "Bart was never one of organization 2's people");

    // Taken back, an administrator of the instance would administer it again: an owner who is not
    // one leaves that to the instance's administrator, as with switching one on.
    let igor_id = olga.post("/api/users", json!({ "name": "Igor Operator", "email": "igor@example.com", "password": "long enough" })).await["id"].as_i64().unwrap();
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?)).unwrap();
    olga.delete(&format!("/api/users/{igor_id}/membership")).await;
    let refused = olga.send(Method::POST, "/api/users", Some(json!({ "name": "Igor", "email": "igor@example.com" }))).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN, "{}", refused.1);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", igor_id), 0);
}

/// Somebody whose account has no password (never accepted an invitation, or made by an import)
/// comes back with that account: a password the owner types would not be set, so it is refused
/// rather than dropped, and leaving it blank takes them back for an invitation to follow.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_without_a_password_is_not_taken_back_with_a_typed_one() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let paula_id = admin.post("/api/users", json!({ "name": "Paula Paperless", "email": "paula@example.com" })).await["id"].as_i64().unwrap();
    admin.delete(&format!("/api/users/{paula_id}/membership")).await;

    let refused = admin.send(Method::POST, "/api/users", Some(json!({ "name": "Paula", "email": "paula@example.com", "password": "chosen by the owner" }))).await;
    assert_eq!(refused.0, StatusCode::CONFLICT, "{}", refused.1);
    assert_eq!(
        refused.1["error"]["message"],
        "This person comes back with their own account, which has no password yet; leave the password blank and they set one through an invitation"
    );
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", paula_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND password_hash IS NULL", paula_id), 1);

    let back = admin.post("/api/users", json!({ "name": "Paula", "email": "paula@example.com", "password": null })).await;
    assert_eq!(back["id"].as_i64(), Some(paula_id), "{back}");
    assert!(ids(&admin.get("/api/users").await).contains(&paula_id));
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

/// A queued agent run of somebody switched off in the organization, or taken out of it, waits for
/// nobody: no shared runner takes it, and so none is handed their model key for the organization's
/// work. Switched on again, theirs is offered as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_or_switched_off_members_queued_run_is_offered_to_no_runner() {
    let Scene { app, mut admin, mut bart, bart_id, .. } = scene().await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    bart.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-bart-0001" })).await;
    for _ in 0..2 {
        let run = bart.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement" })).await;
        assert_eq!(run["state"], "queued", "{run}");
    }
    let queued = "SELECT count(*) FROM agent_run WHERE state = 'queued' AND requested_by = ?1";

    let mut cloud = with_token(&mut admin).await;
    let claim = json!({ "runnerId": "cloud", "kinds": ["implement"] });
    cloud.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "cloud", "name": "Cloud", "kinds": ["implement"], "interactive": false, "shared": true, "version": "0.1.0" })).await;
    let path = format!("/api/users/{bart_id}");

    admin.patch(&path, json!({ "active": false })).await;
    assert_eq!(cloud.post("/api/m/agents/runs/claim", claim.clone()).await, Value::Null);
    assert_eq!(count(&app, queued, bart_id), 2);

    // Switched on, his run is taken (and, naming no repository, ends at once: it left the queue).
    admin.patch(&path, json!({ "active": true })).await;
    cloud.send(Method::POST, "/api/m/agents/runs/claim", Some(claim.clone())).await;
    assert_eq!(count(&app, queued, bart_id), 1);

    admin.delete(&format!("{path}/membership")).await;
    assert_eq!(cloud.post("/api/m/agents/runs/claim", claim).await, Value::Null);
    assert_eq!(count(&app, queued, bart_id), 1);
}

/// A shared agent runner stops being shared as soon as its person no longer administers the
/// instance, even before it announces itself again: it would be handed other people's keys.
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_agent_runner_stops_being_shared_once_its_person_is_no_administrator() {
    let Scene { app, mut admin, mut bart, bart_id, .. } = scene().await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    bart.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-bart-0001" })).await;
    bart.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement" })).await;
    let queued = "SELECT count(*) FROM agent_run WHERE state = 'queued' AND requested_by = ?1";

    let mut cloud = with_token(&mut admin).await;
    let claim = json!({ "runnerId": "cloud", "kinds": ["implement"] });
    let beat = json!({ "runnerId": "cloud", "name": "Cloud", "kinds": ["implement"], "interactive": false, "shared": true, "version": "0.1.0" });
    cloud.post("/api/m/agents/runners/heartbeat", beat.clone()).await;
    let shared = |list: &Value| list.as_array().expect("runners").iter().find(|runner| runner["id"] == "cloud").map(|runner| runner["shared"].clone());
    assert_eq!(shared(&admin.get("/api/runners").await), Some(json!(true)));

    // Another administrator, who can sign in, takes the role away.
    let (mut igor, igor_id) = admin.member("Igor Operator", "igor@example.com").await;
    admin.patch(&format!("/api/users/{igor_id}"), json!({ "role": "admin" })).await;
    igor.patch(&format!("/api/users/{admin_id}"), json!({ "role": "member" })).await;

    assert_eq!(cloud.post("/api/m/agents/runs/claim", claim.clone()).await, Value::Null);
    assert_eq!(shared(&admin.get("/api/runners").await), Some(json!(false)));
    assert_eq!(count(&app, queued, bart_id), 1);

    // An administrator again, announcing it as shared once more, it takes Bart's run.
    igor.patch(&format!("/api/users/{admin_id}"), json!({ "role": "admin" })).await;
    cloud.post("/api/m/agents/runners/heartbeat", beat).await;
    cloud.send(Method::POST, "/api/m/agents/runs/claim", Some(claim)).await;
    assert_eq!(count(&app, queued, bart_id), 0);
}

/// Two people of two organizations may each have a runner called `ci`: the id is each
/// organization's, for announcing it, for claiming with it, and in the list of each.
#[tokio::test(flavor = "multi_thread")]
async fn two_people_of_two_organizations_each_have_a_runner_of_the_same_id() {
    let Scene { mut admin, mut olga, .. } = scene().await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let olga_id = olga.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let mut admins = with_token(&mut admin).await;
    let mut olgas = with_token(&mut olga).await;

    announce_runner(&mut admins, "ci").await;
    announce_runner(&mut olgas, "ci").await;
    let claim = json!({ "runnerId": "ci", "kinds": ["implement"] });
    assert_eq!(olgas.post("/api/m/agents/runs/claim", claim.clone()).await, Value::Null);
    assert_eq!(admins.post("/api/m/agents/runs/claim", claim).await, Value::Null);

    for (person, id) in [(&mut admin, admin_id), (&mut olga, olga_id)] {
        let listed = person.get("/api/runners").await;
        let people: Vec<(String, i64)> =
            listed.as_array().expect("runners").iter().map(|runner| (runner["id"].as_str().unwrap_or("").to_string(), runner["userId"].as_i64().unwrap_or_default())).collect();
        assert_eq!(people, [("ci".to_string(), id)], "{listed}");
    }
}

/// The last administrator of the instance who can sign in leaves an organization while active in
/// another, and their session moves there; in the one they have left they stay.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_administrator_leaves_one_organization_while_active_in_another_but_not_the_last() {
    let Scene { app, mut admin, mut bart, bart_id, .. } = scene().await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    // Bart owns organization 1 too, so the administrator is not its last owner.
    admin.patch(&format!("/api/users/{bart_id}"), json!({ "orgRole": "owner" })).await;
    join_org(&app, 2, admin_id);
    let mut admin_in_second = Client::new(admin.router.clone());
    admin_in_second.post("/api/login", json!({ "email": "admin@example.com", "password": "correct horse" })).await;
    act_in(&app, admin_id, 2);

    admin_in_second.post("/api/org/leave", json!({})).await;
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", admin_id), 0);
    assert_eq!(admin_in_second.get("/api/bootstrap").await["user"]["id"], admin_id, "the session acts in organization 1 now");

    let last = |answer: (StatusCode, Value)| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"]["message"], "This is the last administrator of this instance");
    };
    last(admin_in_second.send(Method::POST, "/api/org/leave", Some(json!({}))).await);
    last(bart.send(Method::PATCH, &format!("/api/users/{admin_id}"), Some(json!({ "active": false }))).await);
    last(bart.send(Method::DELETE, &format!("/api/users/{admin_id}/membership"), None).await);
}

/// A link to set a new password is about the account: it stays while the person can sign in to
/// another organization, goes once they can sign in nowhere, and switches no membership back on.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_link_outlives_leaving_one_organization_but_not_the_last_and_switches_nothing_on() {
    let Scene { app, mut admin, mut olga, bart_id, .. } = scene().await;
    let reset = |app: &App, token: &str| {
        app.db
            .write(|tx| {
                tx.execute(
                    "INSERT OR REPLACE INTO invitation (user_id, token_hash, email, sent_at, expires_at, kind) VALUES (?1, ?2, 'bart@example.com', '2026-12-01', '2999-01-01', 'password')",
                    (bart_id, hub_app::auth::digest(token)),
                )?;
                Ok(())
            })
            .unwrap()
    };
    let links = |app: &App| count(app, "SELECT count(*) FROM invitation WHERE user_id = ?1", bart_id);

    // Switched off in organization 2, active in 1: the link he uses sets his password and leaves
    // him switched off in 2.
    olga.patch(&format!("/api/users/{bart_id}"), json!({ "active": false })).await;
    reset(&app, "first-link");
    Client::new(admin.router.clone()).post("/api/invitations/accept", json!({ "token": "first-link", "password": "a new one here" })).await;
    assert_eq!(count(&app, "SELECT active FROM org_member WHERE org_id = 2 AND user_id = ?1", bart_id), 0);
    assert_eq!(count(&app, "SELECT active FROM org_member WHERE org_id = 1 AND user_id = ?1", bart_id), 1);

    reset(&app, "second-link");
    olga.delete(&format!("/api/users/{bart_id}/membership")).await;
    assert_eq!(links(&app), 1, "he still signs in to organization 1");
    admin.delete(&format!("/api/users/{bart_id}/membership")).await;
    assert_eq!(links(&app), 0, "he signs in nowhere");
}
