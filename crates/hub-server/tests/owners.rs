//! An organization's owners run it, not the instance's administrator (TEAM-62). Owners are
//! `org_member.role`; the administrator of the instance (`user.role`) switches modules, sets up
//! sending mail, registers the GitHub App and limits what costs, and owns nothing for being it.

mod common;

use axum::http::{Method, StatusCode};
use common::{join_org, other_org, test_app, Client};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

/// What only an owner of the organization the request acts in may do, each with a body that
/// works when it is allowed.
fn owner_only() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (Method::GET, "/api/admin/access", None),
        (Method::GET, "/api/invitations/ready", None),
        (Method::PUT, "/api/admin/schedule", Some(json!({ "morning": "09:00", "afternoon": "14:00", "timezone": "UTC", "weekdaysOnly": true }))),
        (Method::GET, "/api/m/jira/settings", None),
        (Method::GET, "/api/m/confluence/settings", None),
        (Method::GET, "/api/m/github/deliveries", None),
        (Method::PUT, "/api/m/agents/settings", Some(json!({}))),
    ]
}

/// What an owner of the organization the request acts in may see, and so may the instance's
/// administrator, who registers the GitHub App whichever organization they act in.
fn owner_or_operator() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![(Method::GET, "/api/m/github/app", None), (Method::GET, "/api/m/github/settings", None)]
}

/// What only the instance's administrator may do.
fn operator_only() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (Method::GET, "/api/admin/mail", None),
        (Method::PUT, "/api/admin/mail", Some(json!({}))),
        (Method::PUT, "/api/admin/modules/timeline", Some(json!({ "enabled": true }))),
        (Method::PUT, "/api/m/github/settings", Some(json!({}))),
        // The limits on what costs (`services::limits`): the instance's, and each organization's.
        (Method::GET, "/api/admin/limits", None),
        (Method::PUT, "/api/admin/limits", Some(json!({}))),
        (Method::GET, "/api/admin/orgs/1/limits", None),
        (Method::PUT, "/api/admin/orgs/1/ai", Some(json!({}))),
        (Method::PUT, "/api/admin/orgs/1/modules/timeline", Some(json!({ "enabled": true }))),
    ]
}

async fn status(client: &mut Client, (method, path, body): &(Method, &'static str, Option<Value>)) -> StatusCode {
    client.send(method.clone(), path, body.clone()).await.0
}

fn person<'a>(list: &'a Value, id: i64) -> &'a Value {
    list.as_array().expect("people").iter().find(|person| person["id"] == id).expect("the person is listed")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_who_is_not_the_instances_administrator_runs_their_organization_and_nothing_else() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop", "isPrivate": true })).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;

    let boot = olga.get("/api/bootstrap").await;
    assert_eq!((boot["user"]["role"].as_str(), boot["user"]["orgRole"].as_str()), (Some("member"), Some("owner")), "{}", boot["user"]);

    for call in owner_only().iter().chain(&owner_or_operator()) {
        assert_eq!(status(&mut olga, call).await, StatusCode::OK, "{} {}", call.0, call.1);
    }

    for call in operator_only() {
        assert_eq!(status(&mut olga, &call).await, StatusCode::FORBIDDEN, "{} {}", call.0, call.1);
    }

    // The people and projects of organization 2 are hers to run.
    let piotr = olga.post("/api/users", json!({ "name": "Piotr Other", "email": "piotr@other.example", "password": "long enough" })).await;
    assert_eq!(piotr["orgRole"], "member", "somebody an owner adds is a member unless the owner says otherwise");
    let piotr_id = piotr["id"].as_i64().unwrap();
    let mut piotr_client = Client::new(admin.router.clone());
    piotr_client.post("/api/login", json!({ "email": "piotr@other.example", "password": "long enough" })).await;
    piotr_client.post("/api/projects", json!({ "key": "OTH", "name": "Other things", "isPrivate": true })).await;
    olga.patch("/api/projects/OTH", json!({ "name": "Renamed by the owner" })).await;
    // A knowledge base space of no project is the owners' to administer.
    piotr_client.post("/api/m/wiki/spaces", json!({ "key": "TEAM", "name": "Team" })).await;
    assert_eq!(olga.get("/api/m/wiki/spaces/TEAM").await["canAdmin"], true);
    assert_eq!(piotr_client.get("/api/m/wiki/spaces/TEAM").await["canAdmin"], false);
    olga.patch(&format!("/api/users/{piotr_id}"), json!({ "active": false })).await;
    olga.patch(&format!("/api/users/{piotr_id}"), json!({ "active": true })).await;

    // An owner does not make anybody the instance's administrator, not even a new person.
    let made = json!({ "name": "Ewa Other", "email": "ewa@other.example", "password": "long enough", "role": "admin" });
    assert_eq!(olga.refused(Method::POST, "/api/users", Some(made)).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.refused(Method::PATCH, &format!("/api/users/{piotr_id}"), Some(json!({ "role": "admin" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.refused(Method::PATCH, &format!("/api/users/{olga_id}"), Some(json!({ "role": "admin" }))).await, StatusCode::FORBIDDEN);

    // Organization 1 is not hers: there she is a member, and owns nothing. A token made in
    // organization 2 keeps acting there.
    let token = olga.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    join_org(&app, 1, olga_id);
    let mut in_first = Client::new(admin.router.clone());
    in_first.post("/api/login", json!({ "email": "olga@other.example", "password": "long enough" })).await;
    assert_eq!(in_first.get("/api/bootstrap").await["user"]["orgRole"], "member", "a new session starts in organization 1");

    for call in owner_only().iter().chain(&owner_or_operator()) {
        assert_eq!(status(&mut in_first, call).await, StatusCode::FORBIDDEN, "{} {} in organization 1", call.0, call.1);
    }

    let new = json!({ "name": "Nobody", "email": "nobody@example.com", "password": "long enough" });
    assert_eq!(in_first.refused(Method::POST, "/api/users", Some(new)).await, StatusCode::FORBIDDEN);
    assert_eq!(in_first.refused(Method::GET, "/api/projects/WEB", None).await, StatusCode::NOT_FOUND, "a private project of organization 1 stays hidden");

    let mut scripted = Client::new(admin.router.clone());
    scripted.bearer = Some(token);
    assert_eq!(scripted.get("/api/bootstrap").await["user"]["orgRole"], "owner");
    scripted.get("/api/admin/access").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_instances_administrator_who_is_only_a_member_of_an_organization_does_not_run_it() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things", "isPrivate": true })).await;

    // Igor runs the instance, and is a member of organization 2 alone.
    let igor = admin.post("/api/users", json!({ "name": "Igor Operator", "email": "igor@example.com", "password": "long enough" })).await;
    let igor_id = igor["id"].as_i64().unwrap();
    app.db
        .write(|tx| {
            tx.execute("UPDATE org_member SET org_id = 2, role = 'member' WHERE user_id = ?1", [igor_id])?;
            tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?;
            Ok(())
        })
        .unwrap();
    let mut igor = Client::new(admin.router.clone());
    igor.post("/api/login", json!({ "email": "igor@example.com", "password": "long enough" })).await;

    let boot = igor.get("/api/bootstrap").await;
    assert_eq!((boot["user"]["role"].as_str(), boot["user"]["orgRole"].as_str()), (Some("admin"), Some("member")), "{}", boot["user"]);
    assert!(boot["projects"].as_array().unwrap().is_empty(), "a private project of organization 2 is not his: {}", boot["projects"]);

    for call in owner_only() {
        assert_eq!(status(&mut igor, &call).await, StatusCode::FORBIDDEN, "{} {}", call.0, call.1);
    }

    for call in operator_only().iter().chain(&owner_or_operator()) {
        assert_eq!(status(&mut igor, call).await, StatusCode::OK, "{} {}", call.0, call.1);
    }

    // He sees the GitHub App, which is the instance's, but not the installations of organization 2,
    // which are its owners'.
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO gh_installation (id, account_login, account_type, org_id, created_at, updated_at) VALUES (77, 'other-co', 'Organization', 2, '2026-01-01', '2026-01-01')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(olga.get("/api/m/github/app").await["installations"][0]["id"], 77);
    assert_eq!(igor.get("/api/m/github/app").await["installations"], json!([]));

    let new = json!({ "name": "Nobody", "email": "nobody@example.com", "password": "long enough" });
    assert_eq!(igor.refused(Method::POST, "/api/users", Some(new)).await, StatusCode::FORBIDDEN);
    assert_eq!(igor.refused(Method::GET, "/api/projects/OTH", None).await, StatusCode::NOT_FOUND);
    assert_eq!(igor.refused(Method::PATCH, "/api/users/2", Some(json!({ "active": false }))).await, StatusCode::FORBIDDEN);

    olga.post("/api/m/wiki/spaces", json!({ "key": "TEAM", "name": "Team" })).await;
    assert_eq!(igor.get("/api/m/wiki/spaces/TEAM").await["canAdmin"], false, "a space of no project is not the instance administrator's");
    assert_eq!(igor.refused(Method::DELETE, "/api/m/wiki/spaces/TEAM", None).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_of_the_first_organization_who_is_not_the_instances_administrator_runs_it_but_not_the_instance() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@example.com").await;

    for call in owner_only().iter().chain(&owner_or_operator()) {
        assert_eq!(status(&mut anna, call).await, StatusCode::FORBIDDEN, "{} {} as a member", call.0, call.1);
    }

    let anna_now = admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    assert_eq!((anna_now["orgRole"].as_str(), anna_now["role"].as_str()), (Some("owner"), Some("member")));

    for call in owner_only() {
        assert_eq!(status(&mut anna, &call).await, StatusCode::OK, "{} {} as an owner", call.0, call.1);
    }

    for call in operator_only() {
        assert_eq!(status(&mut anna, &call).await, StatusCode::FORBIDDEN, "{} {} as an owner", call.0, call.1);
    }

    for call in operator_only() {
        assert_eq!(status(&mut admin, &call).await, StatusCode::OK, "{} {} as the instance's administrator", call.0, call.1);
    }

    // An owner names an owner when adding somebody.
    let made = anna.post("/api/users", json!({ "name": "Marek Owner", "email": "marek@example.com", "password": "long enough", "orgRole": "owner" })).await;
    assert_eq!((made["orgRole"].as_str(), made["role"].as_str()), (Some("owner"), Some("member")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_keeps_an_active_owner_and_the_instance_its_administrator() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let path = format!("/api/users/{olga_id}");

    let last_owner = |answer: (StatusCode, Value)| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"]["message"], "This is the last owner of the organization");
    };
    last_owner(olga.send(Method::PATCH, &path, Some(json!({ "orgRole": "member" }))).await);
    last_owner(olga.send(Method::PATCH, &path, Some(json!({ "active": false }))).await);

    // With a second owner, the first may step down; then the second is the last.
    let piotr = olga.post("/api/users", json!({ "name": "Piotr Other", "email": "piotr@other.example", "password": "long enough", "orgRole": "owner" })).await;
    let piotr_id = piotr["id"].as_i64().unwrap();
    olga.patch(&path, json!({ "orgRole": "member" })).await;
    let mut piotr_client = Client::new(admin.router.clone());
    piotr_client.post("/api/login", json!({ "email": "piotr@other.example", "password": "long enough" })).await;
    last_owner(piotr_client.send(Method::PATCH, &format!("/api/users/{piotr_id}"), Some(json!({ "orgRole": "member" }))).await);
    assert_eq!(olga.refused(Method::PATCH, &path, Some(json!({ "orgRole": "owner" }))).await, StatusCode::FORBIDDEN, "a member does not make herself an owner");

    // A deactivated owner does not count.
    piotr_client.patch(&path, json!({ "orgRole": "owner" })).await;
    piotr_client.patch(&path, json!({ "active": false })).await;
    last_owner(piotr_client.send(Method::PATCH, &format!("/api/users/{piotr_id}"), Some(json!({ "active": false }))).await);

    // Organization 1's owner is also the instance's only administrator, which stays.
    let boot = admin.get("/api/bootstrap").await;
    let admin_path = format!("/api/users/{}", boot["user"]["id"]);
    last_owner(admin.send(Method::PATCH, &admin_path, Some(json!({ "orgRole": "member" }))).await);
    let last_operator = |answer: (StatusCode, Value)| {
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"]["message"], "This is the last administrator of this instance");
    };
    last_operator(admin.send(Method::PATCH, &admin_path, Some(json!({ "role": "member" }))).await);

    // The instance's administrators are counted across organizations: with Igor running it from
    // organization 2 alone, the first may step down, and then Igor is the last.
    let igor = admin.post("/api/users", json!({ "name": "Igor Operator", "email": "igor@example.com", "password": "long enough" })).await;
    let igor_id = igor["id"].as_i64().unwrap();
    app.db
        .write(|tx| {
            tx.execute("UPDATE org_member SET org_id = 2, role = 'member' WHERE user_id = ?1", [igor_id])?;
            tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?;
            Ok(())
        })
        .unwrap();
    admin.patch(&admin_path, json!({ "role": "member" })).await;
    let mut igor = Client::new(admin.router.clone());
    igor.post("/api/login", json!({ "email": "igor@example.com", "password": "long enough" })).await;
    last_operator(igor.send(Method::PATCH, &format!("/api/users/{igor_id}"), Some(json!({ "role": "member" }))).await);
}

/// An owner who has not set a password yet may never come, so they do not keep an organization
/// owned; they can still be demoted by the owner who does.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_who_cannot_sign_in_yet_does_not_keep_the_organization_owned() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, olga_id) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let piotr = olga.post("/api/users", json!({ "name": "Piotr Other", "email": "piotr@other.example", "orgRole": "owner" })).await;
    let piotr_path = format!("/api/users/{}", piotr["id"]);

    for patch in [json!({ "orgRole": "member" }), json!({ "active": false })] {
        let answer = olga.send(Method::PATCH, &format!("/api/users/{olga_id}"), Some(patch)).await;
        assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
        assert_eq!(answer.1["error"]["message"], "This is the last owner of the organization");
    }

    let demoted = olga.patch(&piotr_path, json!({ "orgRole": "member" })).await;
    assert_eq!(demoted["orgRole"], "member");
}

/// Whether somebody is active is their membership's (TEAM-62): an owner who does not administer
/// the instance switches its administrator off in their organization like anybody else, and the
/// role on the instance stays; only the instance's administrator switches them on again. The
/// instance keeps an administrator who can sign in.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_switches_the_instances_administrator_off_in_their_organization_but_not_the_last_one_who_can_sign_in() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@example.com").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let (_, igor_id) = admin.member("Igor Operator", "igor@example.com").await;
    let igor_path = format!("/api/users/{igor_id}");
    admin.patch(&igor_path, json!({ "role": "admin" })).await;

    let off = anna.patch(&igor_path, json!({ "active": false })).await;
    assert_eq!((off["active"].as_bool(), off["role"].as_str()), (Some(false), Some("admin")));

    // Igor can sign in nowhere now, so the instance's other administrator is its last one who can.
    let last = anna.send(Method::PATCH, &format!("/api/users/{admin_id}"), Some(json!({ "active": false }))).await;
    assert_eq!(last.0, StatusCode::CONFLICT, "{}", last.1);
    assert_eq!(last.1["error"]["message"], "This is the last administrator of this instance");
    let removed = anna.send(Method::DELETE, &format!("/api/users/{admin_id}/membership"), None).await;
    assert_eq!(removed.1["error"]["message"], "This is the last administrator of this instance");

    // Switched on, he administers the instance again, with any API token he kept: that is the
    // instance administrator's to give back, as an invitation to his account is.
    let refused = anna.send(Method::PATCH, &igor_path, Some(json!({ "active": true }))).await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN, "{}", refused.1);
    assert_eq!(refused.1["error"]["message"], "Only the administrator of this instance can do that");
    let back = admin.patch(&igor_path, json!({ "active": true })).await;
    assert_eq!((back["active"].as_bool(), back["role"].as_str()), (Some(true), Some("admin")));
    anna.patch(&format!("/api/users/{admin_id}"), json!({ "active": false })).await;
}

/// An owner may make the instance's administrator a member of the organization; the administrator
/// still gives and takes the instance's role there, but changes nothing else of anybody's: not
/// even whether an account is active, which making it an administrator's first would otherwise
/// open to them.
#[tokio::test(flavor = "multi_thread")]
async fn the_instances_administrator_whom_an_owner_made_a_member_still_hands_out_the_instances_role() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let admin_id = admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let (mut anna, anna_id) = admin.member("Anna Owner", "anna@example.com").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let (_, igor_id) = admin.member("Igor Operator", "igor@example.com").await;
    let (_, marta_id) = admin.member("Marta Member", "marta@example.com").await;
    let igor_path = format!("/api/users/{igor_id}");
    let marta_path = format!("/api/users/{marta_id}");

    let demoted = anna.patch(&format!("/api/users/{admin_id}"), json!({ "orgRole": "member" })).await;
    assert_eq!((demoted["orgRole"].as_str(), demoted["role"].as_str()), (Some("member"), Some("admin")));

    let made = admin.patch(&igor_path, json!({ "role": "admin" })).await;
    assert_eq!((made["role"].as_str(), made["orgRole"].as_str()), (Some("admin"), Some("member")));
    assert_eq!(admin.patch(&igor_path, json!({ "role": "member" })).await["role"], "member");

    // The organization stays its owners'.
    admin.patch(&marta_path, json!({ "role": "admin" })).await;
    for (path, patch) in [
        (&marta_path, json!({ "active": false })),
        (&igor_path, json!({ "orgRole": "owner" })),
        (&igor_path, json!({ "name": "Renamed" })),
        (&marta_path, json!({ "role": "member", "orgRole": "owner" })),
        (&marta_path, json!({ "role": "member", "active": false })),
    ] {
        assert_eq!(admin.refused(Method::PATCH, path, Some(patch.clone())).await, StatusCode::FORBIDDEN, "{patch}");
    }
    assert_eq!(admin.refused(Method::PATCH, &format!("/api/users/{admin_id}"), Some(json!({ "orgRole": "owner" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(admin.patch(&marta_path, json!({ "role": "member" })).await["active"], true);
    let igor = admin.refused(Method::PATCH, &igor_path, Some(json!({ "active": false }))).await;
    assert_eq!(igor, StatusCode::FORBIDDEN, "nor a member's");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deactivated_person_is_still_listed_and_comes_back_when_reactivated() {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (_, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let path = format!("/api/users/{anna_id}");

    admin.patch(&path, json!({ "active": false })).await;
    let membership: (String, bool) = app
        .read(|connection| Ok(connection.query_row("SELECT role, active FROM org_member WHERE user_id = ?1", [anna_id], |row| Ok((row.get(0)?, row.get(1)?)))?))
        .unwrap();
    assert_eq!(membership, ("member".to_string(), false), "the membership is switched off");
    let account: bool = app.read(|connection| Ok(connection.query_row("SELECT active FROM user WHERE id = ?1", [anna_id], |row| row.get(0))?)).unwrap();
    assert!(account, "the account is not: it is every organization's the person is in");
    assert_eq!(person(&admin.get("/api/users").await, anna_id)["active"], false, "a deactivated person is still one of the organization's");

    // With no other organization there is nothing to sign in to; the right password is answered
    // as a wrong one would be.
    let mut anna = Client::new(admin.router.clone());
    let (refused, _) = anna.send(Method::POST, "/api/login", Some(json!({ "email": "anna@example.com", "password": "long enough" }))).await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED);

    let back = admin.patch(&path, json!({ "active": true })).await;
    assert_eq!((back["active"].as_bool(), back["orgRole"].as_str()), (Some(true), Some("member")));
    anna.post("/api/login", json!({ "email": "anna@example.com", "password": "long enough" })).await;
    assert_eq!(anna.get("/api/bootstrap").await["user"]["id"], anna_id);
}
