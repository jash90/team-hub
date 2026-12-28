//! The organization page and the switcher (TEAM-62): a person in several organizations moves one
//! browser session between them, a tab still showing the old one is told to load again, owners
//! rename their organization, and links that leave the application name the organization of the
//! issue they lead to.

mod common;

use axum::http::{Method, StatusCode};
use common::{join_org, other_org, test_app, Client};
use hub_app::App;
use hub_server::build_router;
use serde_json::{json, Value};

/// Organization 1 ("team-hub") with its administrator and project WEB holding WEB-1; organization
/// 2 ("Other company") owned by Olga, with a project WEB of its own holding WEB-1 as well. Mia is a
/// member of organization 1 and of organization 2, and signed in to organization 1.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    mia: Client,
    olga_id: i64,
    mia_id: i64,
}

async fn scene() -> Scene {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "WEB", "name": "Their web" })).await;
    olga.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Secret plan" })).await;
    let (mia, mia_id) = admin.member("Mia Member", "mia@one.example").await;
    join_org(&app, 2, mia_id);

    Scene { app, admin, olga, mia, olga_id, mia_id }
}

fn count(app: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).expect("a count")
}

async fn switch(client: &mut Client, org_id: i64) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/session/org", Some(json!({ "orgId": org_id }))).await
}

/// `client` as a tab that shows organization `org_id`: it names it with every request.
fn showing(client: &Client, org_id: i64) -> Client {
    let mut tab = client.clone();
    tab.headers.retain(|(name, _)| name != "x-org");
    tab.headers.push(("x-org".to_string(), org_id.to_string()));

    tab
}

#[tokio::test(flavor = "multi_thread")]
async fn bootstrap_names_the_current_organization_and_every_one_the_person_is_active_in() {
    let mut scene = scene().await;

    let boot = scene.mia.get("/api/bootstrap").await;
    assert_eq!(boot["org"], json!({ "id": 1, "name": "team-hub" }));
    assert_eq!(
        boot["orgs"],
        json!([{ "id": 2, "name": "Other company", "role": "member", "suspended": false }, { "id": 1, "name": "team-hub", "role": "member", "suspended": false }]),
        "by name, with the role in each"
    );
    assert_eq!(scene.mia.get("/api/me/orgs").await, boot["orgs"]);
    assert_eq!(scene.mia.get("/api/org").await, json!({ "id": 1, "name": "team-hub" }));

    // Somebody in one organization has one to show, and no switcher.
    let admin = scene.admin.get("/api/bootstrap").await;
    assert_eq!(admin["orgs"], json!([{ "id": 1, "name": "team-hub", "role": "owner", "suspended": false }]));

    // An organization the person was switched off in is not theirs to switch to.
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET active = 0 WHERE org_id = 2 AND user_id = ?1", [scene.mia_id])?)).unwrap();
    assert_eq!(scene.mia.get("/api/me/orgs").await, json!([{ "id": 1, "name": "team-hub", "role": "member", "suspended": false }]));

    // Signed out, there is none.
    let boot = Client::new(scene.admin.router.clone()).get("/api/bootstrap").await;
    assert_eq!((&boot["org"], &boot["orgs"]), (&Value::Null, &json!([])));
}

/// Each organization comes with the person's role in it, and they go by name whatever its case.
#[tokio::test(flavor = "multi_thread")]
async fn the_organizations_carry_the_role_in_each_and_go_by_name_whatever_its_case() {
    let mut scene = scene().await;
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = ?1", [scene.mia_id])?)).unwrap();

    let boot = scene.mia.get("/api/bootstrap").await;

    assert_eq!(boot["org"]["id"], 1, "she acts in the one she is a member of");
    assert_eq!(boot["orgs"], json!([{ "id": 2, "name": "Other company", "role": "owner", "suspended": false }, { "id": 1, "name": "team-hub", "role": "member", "suspended": false }]));

    // A lowercase name goes before a capital one that comes after it in the alphabet.
    scene.admin.patch("/api/org", json!({ "name": "acme" })).await;
    assert_eq!(
        scene.mia.get("/api/me/orgs").await,
        json!([{ "id": 1, "name": "acme", "role": "member", "suspended": false }, { "id": 2, "name": "Other company", "role": "owner", "suspended": false }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_switches_this_session_alone_under_a_new_token() {
    let mut scene = scene().await;
    let mut other_session = Client::new(scene.admin.router.clone());
    other_session.post("/api/login", json!({ "email": "mia@one.example", "password": "long enough" })).await;
    let before = scene.mia.csrf.clone().unwrap();

    let (status, answer) = switch(&mut scene.mia, 2).await;

    assert_eq!(status, StatusCode::OK, "{answer}");
    let csrf = answer["csrf"].as_str().unwrap();
    assert_ne!(csrf, before, "a page still holding the old token cannot write into the new organization");
    assert_eq!(scene.mia.get("/api/bootstrap").await["org"], json!({ "id": 2, "name": "Other company" }));
    assert_eq!(scene.mia.get("/api/issues/WEB-1").await["summary"], "Secret plan", "the key means organization 2's issue now");
    assert_eq!(other_session.get("/api/bootstrap").await["org"]["id"], 1, "her other session stays where it was");
    assert_eq!(other_session.get("/api/issues/WEB-1").await["summary"], "Checkout fails");

    // The old token is refused, the new one works.
    let mut stale = Client { csrf: Some(before), ..scene.mia.clone() };
    assert_eq!(stale.refused(Method::POST, "/api/issues", Some(json!({ "projectKey": "WEB", "summary": "Lost" }))).await, StatusCode::FORBIDDEN);
    scene.mia.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Landed" })).await;
    assert_eq!(count(&scene.app, "SELECT count(*) FROM issue i JOIN project p ON p.id = i.project_id WHERE i.summary = 'Landed' AND p.org_id = 2", []), 1);

    // Back again; switching to where the session is changes nothing.
    switch(&mut scene.mia, 1).await;
    let csrf = scene.mia.csrf.clone();
    let (status, answer) = switch(&mut scene.mia, 1).await;
    assert_eq!((status, &answer["csrf"]), (StatusCode::OK, &Value::Null));
    assert_eq!(scene.mia.csrf, csrf);
    assert_eq!(scene.mia.get("/api/bootstrap").await["org"]["id"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_one_is_not_active_in_is_not_found_and_nothing_moves() {
    let mut scene = scene().await;
    let (status, nowhere) = switch(&mut scene.admin, 999).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Not a member: refused as an organization that does not exist.
    assert_eq!(switch(&mut scene.admin, 2).await, (StatusCode::NOT_FOUND, nowhere.clone()));
    assert_eq!(scene.admin.get("/api/bootstrap").await["org"]["id"], 1);

    // Switched off in it.
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET active = 0 WHERE org_id = 2 AND user_id = ?1", [scene.mia_id])?)).unwrap();
    assert_eq!(switch(&mut scene.mia, 2).await, (StatusCode::NOT_FOUND, nowhere.clone()));

    // A former member, whom an owner took out of it.
    scene.app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET active = 1 WHERE org_id = 2 AND user_id = ?1", [scene.mia_id])?)).unwrap();
    scene.olga.delete(&format!("/api/users/{}/membership", scene.mia_id)).await;
    assert_eq!(switch(&mut scene.mia, 2).await, (StatusCode::NOT_FOUND, nowhere));
    assert_eq!(scene.mia.get("/api/bootstrap").await["org"]["id"], 1, "her session stays where it was");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_api_token_acts_in_its_own_organization_and_does_not_switch() {
    let mut scene = scene().await;
    let token = scene.mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(scene.admin.router.clone()) };

    let (status, _) = switch(&mut script, 2).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(script.get("/api/org").await["id"], 1);
    // A token names its organization itself: a header naming another one changes nothing.
    let mut named = showing(&script, 2);
    assert_eq!(named.get("/api/org").await["id"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tab_still_showing_the_old_organization_is_told_to_load_again() {
    let mut scene = scene().await;
    // Another tab of the same browser: the same cookie and token, showing organization 1.
    let mut old_tab = showing(&scene.mia, 1);
    assert_eq!(old_tab.get("/api/org").await["id"], 1, "a tab showing the session's organization works");
    old_tab.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Written from the tab" })).await;

    switch(&mut scene.mia, 2).await;

    let (status, refused) = old_tab.send(Method::GET, "/api/issues/WEB-1", None).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::CONFLICT, &json!("org_changed")), "{refused}");
    // A write carries the old token too; it is told to load again, not that its token is stale,
    // and nothing lands in either organization.
    let (status, refused) = old_tab.send(Method::POST, "/api/issues", Some(json!({ "projectKey": "WEB", "summary": "Meant for one" }))).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::CONFLICT, &json!("org_changed")), "{refused}");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM issue WHERE summary = 'Meant for one'", []), 0);
    let (status, refused) = old_tab.send(Method::GET, "/api/bootstrap", None).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::CONFLICT, &json!("org_changed")));

    // The tab that switched names the new one; a request naming none acts where the session is.
    assert_eq!(showing(&scene.mia, 2).get("/api/org").await["id"], 2);
    let mut unnamed = Client { headers: Vec::new(), ..old_tab.clone() };
    assert_eq!(unnamed.get("/api/bootstrap").await["org"]["id"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_rename_their_organization_and_nobody_else_does() {
    let mut scene = scene().await;

    let renamed = scene.olga.patch("/api/org", json!({ "name": "  Other company Ltd  " })).await;

    assert_eq!(renamed, json!({ "id": 2, "name": "Other company Ltd" }), "trimmed");
    assert_eq!(scene.olga.get("/api/bootstrap").await["org"]["name"], "Other company Ltd");
    assert_eq!(scene.mia.get("/api/me/orgs").await[0]["name"], "Other company Ltd");
    assert_eq!(count(&scene.app, "SELECT count(*) FROM event WHERE kind = 'org.renamed' AND org_id = 2", []), 1, "its people hear of it");
    assert_eq!(scene.admin.get("/api/org").await["name"], "team-hub", "another organization keeps its name");

    for name in ["", "   ", &"x".repeat(81)] {
        assert_eq!(scene.olga.refused(Method::PATCH, "/api/org", Some(json!({ "name": name }))).await, StatusCode::BAD_REQUEST, "{name:?}");
    }
    scene.olga.patch("/api/org", json!({ "name": "ż".repeat(80) })).await;

    // A member of it is not an owner, nor is the instance's administrator for being it.
    switch(&mut scene.mia, 2).await;
    assert_eq!(scene.mia.refused(Method::PATCH, "/api/org", Some(json!({ "name": "Taken over" }))).await, StatusCode::FORBIDDEN);
    let admin_id = scene.admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    join_org(&scene.app, 2, admin_id);
    switch(&mut scene.admin, 2).await;
    assert_eq!(scene.admin.get("/api/bootstrap").await["user"]["role"], "admin");
    assert_eq!(scene.admin.refused(Method::PATCH, "/api/org", Some(json!({ "name": "Taken over" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(scene.mia.get("/api/org").await["name"], "ż".repeat(80));
    assert_eq!(count(&scene.app, "SELECT count(*) FROM organization WHERE name = 'Taken over'", []), 0);
    let _ = scene.olga_id;
}

#[tokio::test(flavor = "multi_thread")]
async fn quick_search_links_name_the_organization_of_the_issue() {
    let mut scene = scene().await;

    let hits = scene.admin.get("/api/quick?q=WEB-1").await;
    assert_eq!(hits[0]["url"], "/issue/WEB-1?org=1", "{hits}");

    let hits = scene.olga.get("/api/quick?q=WEB-1").await;
    assert_eq!(hits[0]["url"], "/issue/WEB-1?org=2", "the same key in another organization is another issue: {hits}");
}
