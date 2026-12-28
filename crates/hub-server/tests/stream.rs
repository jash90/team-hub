//! The live stream: who hears what.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::identity::{identify, let_in};
use common::{join_org, other_org, test_app, test_app_with, Client};
use http_body_util::BodyExt;
use hub_app::{Actor, Config, Module, ModuleMeta};
use hub_server::build_router;
use serde_json::{json, Value};
use tower::ServiceExt;

/// An open stream, and the kinds of the events that have arrived on it.
struct Listener {
    body: Body,
}

impl Listener {
    async fn open(client: &Client) -> Self {
        let (name, value) = match &client.bearer {
            Some(token) => (header::AUTHORIZATION, format!("Bearer {token}")),
            None => (header::COOKIE, client.cookie.clone().expect("a signed-in client")),
        };
        let request = Request::builder().uri("/api/stream").header(name, value).body(Body::empty()).expect("a valid request");
        let response = client.router.clone().oneshot(request).await.expect("the router answers");
        assert_eq!(response.status(), StatusCode::OK);

        Self { body: response.into_body() }
    }

    /// The kinds of everything heard until the stream falls quiet.
    async fn heard(&mut self) -> Vec<String> {
        let mut kinds = Vec::new();

        while let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_millis(300), self.body.frame()).await {
            let Some(data) = frame.data_ref() else { continue };

            for line in String::from_utf8_lossy(data).lines() {
                if let Some(event) = line.strip_prefix("data:").and_then(|json| serde_json::from_str::<Value>(json.trim()).ok()) {
                    assert!(event.get("ownersOnly").is_none(), "the mark is the server's own business");
                    kinds.push(event["kind"].as_str().unwrap_or_default().to_string());
                }
            }
        }

        kinds
    }

    /// The names of all messages until the stream falls quiet, what is said to the page itself too.
    async fn names(&mut self) -> Vec<String> {
        let mut names = Vec::new();

        while let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_millis(300), self.body.frame()).await {
            let Some(data) = frame.data_ref() else { continue };
            names.extend(String::from_utf8_lossy(data).lines().filter_map(|line| line.strip_prefix("event:")).map(|name| name.trim().to_string()));
        }

        names
    }

    /// Whether the server has closed the stream: it ends, rather than only falling quiet.
    async fn ended(&mut self) -> bool {
        loop {
            match tokio::time::timeout(Duration::from_millis(300), self.body.frame()).await {
                Ok(Some(Ok(_))) => continue,
                Ok(_) => return true,
                Err(_) => return false,
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_reaches_only_those_who_may_see_what_it_is_about() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (member, member_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let (outsider, _) = admin.member("Piotr Zieliński", "piotr@example.com").await;

    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    admin.post("/api/projects", json!({ "key": "PUB", "name": "Public" })).await;
    admin.put(&format!("/api/projects/SEC/members/{member_id}"), json!({ "role": "viewer" })).await;

    let mut for_admin = Listener::open(&admin).await;
    let mut for_member = Listener::open(&member).await;
    let mut for_outsider = Listener::open(&outsider).await;

    admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Hidden plan" })).await;
    admin.post("/api/issues", json!({ "projectKey": "PUB", "summary": "Open plan" })).await;
    app.write(Actor::system("test"), |tx| {
        tx.emit_to_owners(1, "import.progress", json!({ "projectKey": "SEC" }))?;
        tx.emit_in(1, "instance.note", None, json!({}))
    })
    .expect("the events are recorded");

    let created = |heard: &[String]| heard.iter().filter(|kind| *kind == "issue.created").count();
    let has = |heard: &[String], kind: &str| heard.iter().any(|heard| heard == kind);

    let heard = for_admin.heard().await;
    assert_eq!((created(&heard), has(&heard, "import.progress"), has(&heard, "instance.note")), (2, true, true), "{heard:?}");

    let heard = for_member.heard().await;
    assert_eq!((created(&heard), has(&heard, "import.progress"), has(&heard, "instance.note")), (2, false, true), "{heard:?}");

    let heard = for_outsider.heard().await;
    assert_eq!((created(&heard), has(&heard, "import.progress"), has(&heard, "instance.note")), (1, false, true), "{heard:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_hears_nothing_of_another() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other" })).await;

    let mut first = Listener::open(&admin).await;
    let mut second = Listener::open(&olga).await;

    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Ours" })).await;
    app.write(Actor::system("test"), |tx| {
        tx.emit_to_owners(1, "import.progress", json!({}))?;
        tx.emit_in(1, "instance.note", None, json!({}))
    })
    .expect("the events are recorded");
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Theirs" })).await;

    assert_eq!(first.heard().await, ["issue.created", "import.progress", "instance.note"]);
    assert_eq!(second.heard().await, ["issue.created"], "the second company hears only its own issue");
}

/// What is for an organization's owners reaches its owners, whether or not they run the instance,
/// and not the instance's administrator when only a member there (TEAM-62).
#[tokio::test(flavor = "multi_thread")]
async fn what_is_for_owners_reaches_the_owners_and_not_the_instances_administrator() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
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

    let mut owner = Listener::open(&olga).await;
    let mut operator = Listener::open(&igor).await;
    app.write(Actor::system("test"), |tx| {
        tx.emit_to_owners(2, "import.progress", json!({}))?;
        tx.emit_in(2, "instance.note", None, json!({}))
    })
    .expect("the events are recorded");

    assert_eq!(owner.heard().await, ["import.progress", "instance.note"]);
    assert_eq!(operator.heard().await, ["instance.note"]);
}

/// Who listens is read again for each event (TEAM-62): an owner made a member stops hearing what
/// is for owners and of the private projects only owners see, at once, and the stream of
/// somebody taken out of the organization ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_follows_its_listener_being_demoted_and_removed() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    let (anna, anna_id) = admin.member("Anna Owner", "anna@example.com").await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "owner" })).await;
    let (piotr, piotr_id) = admin.member("Piotr Member", "piotr@example.com").await;

    let mut demoted = Listener::open(&anna).await;
    let mut removed = Listener::open(&piotr).await;
    admin.patch(&format!("/api/users/{anna_id}"), json!({ "orgRole": "member" })).await;
    admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Hidden plan" })).await;
    app.write(Actor::system("test"), |tx| {
        tx.emit_to_owners(1, "import.progress", json!({}))?;
        tx.emit_in(1, "instance.note", None, json!({}))
    })
    .expect("the events are recorded");
    assert_eq!(demoted.heard().await, ["instance.note"], "neither the private project's issue nor what is for owners");

    admin.delete(&format!("/api/users/{piotr_id}/membership")).await;
    app.write(Actor::system("test"), |tx| tx.emit_in(1, "instance.note", None, json!({}))).expect("an event");
    assert!(removed.ended().await, "the stream of somebody no longer in the organization ends");
    assert!(!demoted.ended().await, "the member's goes on");
}

/// A stream of somebody the organization's identity provider let in, by a session or by an API token made in
/// one, ends at once with what let them in (TEAM-220): when the provider goes, and when another one takes its
/// place. One they opened with their password goes on, as does another organization's.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_a_provider_let_in_ends_with_the_provider() {
    let app = test_app_with(Vec::new(), |config| Config { sso: true, ..config });
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mia, mia_id) = admin.member("Mia Member", "mia@example.com").await;
    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    join_org(&app, 2, mia_id);
    let provider = |issuer: &str| json!({ "issuer": issuer, "clientId": "team-hub", "clientSecret": "secret" });
    admin.put("/api/org/sso", provider("https://login.example")).await;

    for how in ["another issuer", "removed"] {
        identify(&app, 1, mia_id);
        let mut inside = let_in(&app, &admin.router, 1, mia_id).await;
        let token = inside.post("/api/me/tokens", json!({ "name": "made inside" })).await["token"].as_str().unwrap().to_string();
        let script = Client { bearer: Some(token), ..Client::new(admin.router.clone()) };
        let mut confined = [Listener::open(&inside).await, Listener::open(&script).await];
        let mut others = [Listener::open(&mia).await, Listener::open(&admin).await, Listener::open(&olga).await];

        // What changes nothing about who was let in ends nothing.
        admin.post("/api/projects", json!({ "key": if how == "removed" { "TWO" } else { "ONE" }, "name": how })).await;

        for listener in &mut confined {
            assert_eq!(listener.heard().await, ["project.created"], "{how}");
        }

        if how == "removed" {
            admin.delete("/api/org/sso").await;
        } else {
            admin.put("/api/org/sso", provider("https://other.example")).await;
        }

        for listener in &mut confined {
            assert!(listener.ended().await, "{how}");
        }

        for listener in &mut others {
            assert!(!listener.ended().await, "{how}: opened with a password");
        }
    }
}

/// A module that does nothing but can be switched on and off.
struct Quiet;

impl Module for Quiet {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "quiet", name: "Quiet", description: "Nothing.", version: "0", depends_on: &[], default_enabled: true }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_company_hears_that_a_module_of_the_instance_was_switched() {
    let app = test_app(vec![Arc::new(Quiet) as Arc<dyn Module>]);
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;

    let mut first = Listener::open(&admin).await;
    let mut second = Listener::open(&olga).await;
    admin.put("/api/admin/modules/quiet", json!({ "enabled": false })).await;

    assert_eq!(first.heard().await, ["instance.modules"]);
    assert_eq!(second.heard().await, ["instance.modules"], "the switch is the instance's, so the other company's screens change too");
}

/// The stream keeps 256 events for whoever is behind, those of every organization together: a large
/// change of one makes the others lose theirs, and each is told to load again what it shows (TEAM-195).
#[tokio::test(flavor = "multi_thread")]
async fn a_listener_that_fell_behind_hears_that_it_lost_something() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;

    let mut behind = Listener::open(&admin).await;
    app.write(Actor::system("test"), |tx| (0..300).try_for_each(|_| tx.emit_in(2, "instance.note", None, json!({})))).expect("the events are recorded");
    assert_eq!(behind.names().await, ["alive", "gap"], "nothing of the other organization, only that some went by");

    app.write(Actor::system("test"), |tx| tx.emit_in(1, "instance.note", None, json!({}))).expect("an event");
    assert_eq!(behind.heard().await, ["instance.note"], "and the stream goes on");
}

/// The administrator asks everybody to load the page again (TEAM-195): every organization hears it, as
/// something said to the page, which a desktop app or a runner does not take for work, and none
/// learns whose account asked.
#[tokio::test(flavor = "multi_thread")]
async fn every_company_hears_the_administrator_ask_to_reload_and_nobody_else_may_ask() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let (mut kate, _) = admin.member("Kate Member", "kate@example.com").await;
    let token = admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();

    let mut first = Listener::open(&admin).await;
    let mut second = Listener::open(&olga).await;

    assert_eq!(olga.refused(Method::POST, "/api/admin/reload", Some(json!({}))).await, StatusCode::FORBIDDEN, "an owner");
    assert_eq!(kate.refused(Method::POST, "/api/admin/reload", Some(json!({}))).await, StatusCode::FORBIDDEN, "a member");
    let by_token = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/reload")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(admin.router.clone().oneshot(by_token).await.unwrap().status(), StatusCode::FORBIDDEN, "the administrator's token");
    assert_eq!(first.names().await, ["alive"], "nobody was asked");

    admin.post("/api/admin/reload", json!({})).await;
    assert_eq!(first.names().await, ["reload"]);
    assert_eq!(second.names().await, ["alive", "reload"]);

    let written: (i64, i64) = app
        .read(|connection| Ok(connection.query_row("SELECT count(*), count(actor_id) FROM event WHERE kind = 'instance.reload'", [], |row| Ok((row.get(0)?, row.get(1)?)))?))
        .unwrap();
    assert_eq!(written, (1, 0), "one event for all, which names nobody");
}

/// News of requests to join reaches the owners of the organization asked to join, and nobody
/// else: not its members, not the owner of the organization the person asked from (TEAM-62).
#[tokio::test(flavor = "multi_thread")]
async fn requests_to_join_are_heard_by_the_owners_of_the_organization_asked_alone() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let (mia, _) = olga.member("Mia Member", "mia@other.example").await;
    let (mut rita, _) = admin.member("Rita Requester", "rita@example.com").await;
    let (mut ann, _) = admin.member("Ann Asker", "ann@example.com").await;

    let mut owner = Listener::open(&olga).await;
    let mut member = Listener::open(&mia).await;
    let mut asked_from = Listener::open(&admin).await;
    let mut requester = Listener::open(&rita).await;

    rita.post("/api/org/join", json!({ "code": "other" })).await;
    ann.post("/api/org/join", json!({ "code": "other" })).await;
    let ritas = rita.get("/api/me/join-requests").await[0]["id"].as_i64().unwrap();
    let anns = ann.get("/api/me/join-requests").await[0]["id"].as_i64().unwrap();
    rita.delete(&format!("/api/me/join-requests/{ritas}")).await;
    olga.post(&format!("/api/org/join-requests/{anns}/reject"), json!({})).await;

    assert_eq!(owner.heard().await, ["org.join_requests"; 4], "asked twice, withdrawn, answered");
    assert_eq!(member.heard().await, Vec::<String>::new());
    assert_eq!(asked_from.heard().await, Vec::<String>::new());
    assert_eq!(requester.heard().await, Vec::<String>::new());
}
