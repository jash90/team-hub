//! The instance's administrator limits how many people and projects an organization may have
//! (TEAM-177, `services::limits`): a default for every organization and a limit of its own for a
//! chosen one, 0 being no limit, which is what an instance starts with. A limit refuses only
//! adding: whoever and whatever is over it stays. The import from Jira is in the Jira module's tests.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::resend::Resend;
use common::{other_org, Client};
use hub_app::config::{LegalText, LegalTexts};
use hub_app::services::invitations;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Organization 1, owned by the instance's administrator, and organization 2 ("Other company"),
/// owned by Olga, its only person.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    /// The mail that went out; none in a scene without mail.
    resend: Arc<Resend>,
}

async fn scene(mail: bool) -> Scene {
    scene_with(mail, LegalTexts::default()).await
}

async fn scene_with(mail: bool, legal: LegalTexts) -> Scene {
    let directory = std::env::temp_dir().join(format!("team-hub-people-limit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let (resend, url) = Resend::start();
    let app = App::new(Config { legal, resend_url: url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) }, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;

    if mail {
        admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    }

    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;

    Scene { app, admin, olga, resend }
}

impl Scene {
    /// Sets organization 2's own limits.
    async fn limit(&mut self, limits: Value) -> Value {
        self.admin.put("/api/admin/orgs/2/limits", limits).await
    }

    fn guest(&self) -> Client {
        Client::new(self.admin.router.clone())
    }

    fn mails(&self) -> usize {
        self.resend.sent.lock().unwrap().len()
    }

    /// The active people of organization `org`.
    fn people(&self, org: i64) -> i64 {
        count(&self.app, &format!("SELECT count(*) FROM org_member WHERE org_id = {org} AND active = 1"))
    }
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).expect("a count")
}

fn people_full(limit: i64) -> (StatusCode, String) {
    let message = format!(
        "This organization has reached its limit of people ({limit}), set by the administrator of this instance. Its owner can deactivate somebody who has left, or ask the administrator to raise the limit"
    );

    (StatusCode::CONFLICT, message)
}

fn projects_full(limit: i64) -> (StatusCode, String) {
    let message = format!(
        "This organization has reached its limit of projects ({limit}), archived ones included, set by the administrator of this instance. Its owner can delete a project it no longer needs, or ask the administrator to raise the limit"
    );

    (StatusCode::CONFLICT, message)
}

/// What a request that is refused is told.
async fn told(client: &mut Client, method: Method, path: &str, body: Value) -> (StatusCode, String) {
    let (status, answer) = client.send(method, path, Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

fn person(name: &str, email: &str) -> Value {
    json!({ "name": name, "email": email, "password": "long enough" })
}

fn project(key: &str) -> Value {
    json!({ "key": key, "name": format!("Project {key}") })
}

/// The token of an invitation: from the last letter, or from the link its owner was handed.
fn token(text: &str) -> String {
    text.split("https://hub.example/invite#").nth(1).unwrap_or_else(|| panic!("a link: {text}")).lines().next().unwrap().to_string()
}

fn mailed(resend: &Resend) -> String {
    token(resend.last()["text"].as_str().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_starts_without_limits_and_adds_as_before() {
    let mut s = scene(false).await;
    let open = |limit: &Value| (limit["value"] == 0, limit["default"] == 0, limit["custom"] == false);

    let (instance, own) = (s.admin.get("/api/admin/limits").await, s.admin.get("/api/admin/orgs/2/limits").await);
    for limit in [&instance["orgPeople"], &instance["orgProjects"], &own["people"], &own["projects"]] {
        assert_eq!(open(limit), (true, true, true), "{limit}");
    }

    for number in 0..5 {
        s.olga.post("/api/users", person("Somebody", &format!("somebody{number}@other.dev"))).await;
        s.olga.post("/api/projects", project(&format!("P{number}"))).await;
    }
    assert_eq!((s.people(2), count(&s.app, "SELECT count(*) FROM project WHERE org_id = 2")), (6, 5));
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_setting WHERE key LIKE 'operator:%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_holds_for_every_organization_until_it_gets_a_limit_of_its_own() {
    let mut s = scene(false).await;
    let limits = s.admin.put("/api/admin/limits", json!({ "orgPeople": 1, "orgProjects": 1 })).await;
    assert_eq!((&limits["orgPeople"]["value"], &limits["orgPeople"]["custom"], &limits["orgProjects"]["value"]), (&json!(1), &json!(true), &json!(1)));

    for client in [&mut s.admin, &mut s.olga] {
        client.post("/api/projects", project("ONE")).await;
        assert_eq!(told(client, Method::POST, "/api/users", person("Two", "two@new.dev")).await, people_full(1));
        assert_eq!(told(client, Method::POST, "/api/projects", project("TWO")).await, projects_full(1));
    }

    // Its own limit, higher than the default; the other organization keeps the default.
    let own = s.limit(json!({ "people": 2, "projects": 2 })).await;
    assert_eq!(own["people"], json!({ "value": 2, "default": 1, "custom": true, "min": 0, "max": 1_000_000 }));
    s.olga.post("/api/users", person("Two", "two@other.dev")).await;
    s.olga.post("/api/projects", project("TWO")).await;
    assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("Three", "three@other.dev")).await, people_full(2));
    assert_eq!(told(&mut s.olga, Method::POST, "/api/projects", project("THREE")).await, projects_full(2));
    assert_eq!(told(&mut s.admin, Method::POST, "/api/projects", project("TWO")).await, projects_full(1));

    // No limit at all for it alone; a field left out keeps its value.
    let own = s.limit(json!({ "people": 0 })).await;
    assert_eq!((&own["people"]["value"], &own["people"]["custom"], &own["projects"]["value"]), (&json!(0), &json!(true), &json!(2)));
    s.olga.post("/api/users", person("Three", "three@other.dev")).await;

    // The default again.
    let own = s.limit(json!({ "people": null, "projects": null })).await;
    assert_eq!((&own["people"]["value"], &own["people"]["custom"], &own["projects"]["custom"]), (&json!(1), &json!(false), &json!(false)));
    assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("Four", "four@other.dev")).await, people_full(1));
    s.admin.put("/api/admin/limits", json!({ "orgPeople": null, "orgProjects": null })).await;
    s.olga.post("/api/users", person("Four", "four@other.dev")).await;
    s.olga.post("/api/projects", project("THREE")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_a_whole_number_in_its_range_and_every_change_is_in_the_organizations_log() {
    let mut s = scene(false).await;

    for value in [json!(-1), json!(1_000_001)] {
        let refused = |name: &str| (StatusCode::BAD_REQUEST, format!("{name} is a whole number from 0 to 1000000"));
        for (path, body, name) in [
            ("/api/admin/limits", json!({ "orgPeople": value }), "The limit of people"),
            ("/api/admin/limits", json!({ "orgProjects": value }), "The limit of projects"),
            ("/api/admin/orgs/2/limits", json!({ "projects": 3, "people": value }), "The limit of people"),
            ("/api/admin/orgs/2/limits", json!({ "people": 3, "projects": value }), "The limit of projects"),
        ] {
            assert_eq!(told(&mut s.admin, Method::PUT, path, body).await, refused(name));
        }
    }
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_setting WHERE key LIKE 'operator:%'"), 0, "all of a save or nothing");
    assert_eq!(s.admin.refused(Method::PUT, "/api/admin/orgs/99/limits", Some(json!({ "people": 3 }))).await, StatusCode::NOT_FOUND);

    s.limit(json!({ "people": 3, "projects": 0 })).await;
    s.limit(json!({ "people": 3 })).await;
    s.limit(json!({ "projects": null })).await;
    let page = s.olga.get("/api/org/audit?kind=org.limits_changed").await;
    let changes: Vec<&Value> = page["entries"].as_array().unwrap().iter().rev().map(|entry| &entry["detail"]["changes"]).collect();
    let expected = [
        json!({ "operator:people": { "from": null, "to": 3 }, "operator:projects": { "from": null, "to": 0 } }),
        json!({ "operator:projects": { "from": 0, "to": null } }),
    ];
    assert_eq!(changes, expected.iter().collect::<Vec<_>>(), "{page}");
}

/// An organization over a new limit keeps everybody and everything; only adding is refused, until it
/// has room again.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_lowered_below_what_there_is_takes_nothing_away() {
    let mut s = scene(false).await;
    let (mut mia, mia_id) = s.olga.member("Mia Member", "mia@other.dev").await;
    let (_, tom_id) = s.olga.member("Tom Member", "tom@other.dev").await;
    for key in ["ONE", "TWO", "OLD"] {
        s.olga.post("/api/projects", project(key)).await;
    }
    s.olga.patch("/api/projects/OLD", json!({ "archived": true })).await;

    s.limit(json!({ "people": 1, "projects": 1 })).await;

    assert_eq!((s.people(2), count(&s.app, "SELECT count(*) FROM project WHERE org_id = 2")), (3, 3));
    s.guest().post("/api/login", json!({ "email": "tom@other.dev", "password": "long enough" })).await;
    mia.post("/api/issues", json!({ "projectKey": "ONE", "summary": "Work goes on" })).await;
    s.olga.patch("/api/projects/OLD", json!({ "archived": false })).await;
    s.olga.patch("/api/projects/TWO", json!({ "name": "Renamed" })).await;
    // Whoever is in already changes nothing in the count, whatever is saved about them.
    s.olga.patch(&format!("/api/users/{mia_id}"), json!({ "active": true, "orgRole": "owner" })).await;
    s.olga.post("/api/projects/ONE/members", json!({ "email": "mia@other.dev", "role": "admin" })).await;

    assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("New", "new@other.dev")).await, people_full(1));
    assert_eq!(told(&mut s.olga, Method::POST, "/api/projects", project("NEW")).await, projects_full(1));

    // Two leave, and one place is still none.
    s.olga.patch(&format!("/api/users/{tom_id}"), json!({ "active": false })).await;
    s.olga.delete(&format!("/api/users/{mia_id}/membership")).await;
    assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("New", "new@other.dev")).await, people_full(1));
    s.limit(json!({ "people": 2 })).await;
    s.olga.post("/api/users", person("New", "new@other.dev")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_organization_makes_no_project_empty_or_from_a_template() {
    let mut s = scene(false).await;
    s.limit(json!({ "projects": 2 })).await;
    s.olga.post("/api/projects", project("ONE")).await;
    s.olga.post("/api/projects", json!({ "key": "WEB", "name": "From a template", "template": "web" })).await;
    // An archived project keeps its place.
    s.olga.patch("/api/projects/ONE", json!({ "archived": true })).await;

    let template = json!({ "key": "NEW", "name": "From a template", "template": "web" });
    assert_eq!(told(&mut s.olga, Method::POST, "/api/projects", template.clone()).await, projects_full(2));
    assert_eq!(told(&mut s.olga, Method::POST, "/api/projects", project("NEW")).await, projects_full(2));
    assert_eq!(count(&s.app, "SELECT count(*) FROM project WHERE key = 'NEW'"), 0);

    s.olga.delete("/api/projects/ONE?confirm=ONE").await;
    s.olga.post("/api/projects", template).await;
}

/// The answer to an owner who adds or invites depends on their organization being full and on nothing
/// about the address: one nobody has, one that signs in elsewhere, one that left, a suspended one and
/// one kept from new accounts. No letter goes out and no account is made.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_organization_invites_and_adds_nobody_and_does_not_tell_who_has_an_account() {
    for mail in [false, true] {
        let mut s = scene(mail).await;
        s.admin.member("Bart Elsewhere", "bart@hub.dev").await;
        for (email, deleted) in [("sue@hub.dev", false), ("barred@hub.dev", true)] {
            s.admin.member("Somebody", email).await;
            s.admin.post("/api/admin/accounts/suspend", json!({ "email": email, "reason": "spam" })).await;
            if deleted {
                s.admin.post("/api/admin/accounts/delete", json!({ "email": email, "organizations": [] })).await;
            }
        }
        let (_, kate_id) = s.olga.member("Kate Former", "kate@other.dev").await;
        s.olga.delete(&format!("/api/users/{kate_id}/membership")).await;
        let (_, dora_id) = s.olga.member("Dora Off", "dora@other.dev").await;
        s.olga.patch(&format!("/api/users/{dora_id}"), json!({ "active": false })).await;
        s.olga.post("/api/projects", project("OTH")).await;
        s.limit(json!({ "people": 1 })).await;
        let (sent, accounts) = (s.mails(), count(&s.app, "SELECT count(*) FROM user"));

        for email in ["nina@new.dev", "bart@hub.dev", "sue@hub.dev", "barred@hub.dev", "kate@other.dev"] {
            let member = json!({ "email": email, "role": "member" });
            assert_eq!(told(&mut s.olga, Method::POST, "/api/invitations", person("Somebody", email)).await, people_full(1), "{mail} {email}");
            assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("Somebody", email)).await, people_full(1), "{mail} {email}");
            assert_eq!(told(&mut s.olga, Method::POST, "/api/projects/OTH/members", member).await, people_full(1), "{mail} {email}");
        }
        // Somebody of its own who was switched off: neither invited again nor switched on.
        if mail {
            let again = json!({ "email": "dora@other.dev", "language": "en" });
            assert_eq!(told(&mut s.olga, Method::POST, &format!("/api/users/{dora_id}/invitation"), again).await, people_full(1));
        }
        assert_eq!(told(&mut s.olga, Method::PATCH, &format!("/api/users/{dora_id}"), json!({ "active": true })).await, people_full(1));

        assert_eq!((s.mails(), count(&s.app, "SELECT count(*) FROM user"), s.people(2)), (sent, accounts, 1), "{mail}");
        assert_eq!(count(&s.app, "SELECT count(*) FROM invitation"), 0);

        s.limit(json!({ "people": 2 })).await;
        s.olga.patch(&format!("/api/users/{dora_id}"), json!({ "active": true })).await;
        assert_eq!(told(&mut s.olga, Method::POST, "/api/users", person("New", "new@other.dev")).await, people_full(2));
    }
}

/// An organization that filled up after its invitations went out lets nobody else in, whichever way
/// they answer; the invitation waits and works once there is room.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_answered_after_the_organization_filled_up_waits_for_room() {
    let mut s = scene(true).await;
    let (mut bart, _) = s.admin.member("Bart Elsewhere", "bart@hub.dev").await;
    let (mut pia, pia_id) = s.admin.member("Pia Proven", "pia@hub.dev").await;
    s.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [pia_id])?)).unwrap();
    s.limit(json!({ "people": 2 })).await;
    let mut tokens = Vec::new();
    for email in ["nina@new.dev", "bart@hub.dev", "pia@hub.dev"] {
        s.olga.post("/api/invitations", json!({ "name": "Somebody", "email": email })).await;
        tokens.push(mailed(&s.resend));
    }
    let (_, mia_id) = s.olga.member("Mia Member", "mia@other.dev").await;

    let new = json!({ "token": tokens[0], "password": "long enough" });
    let known = json!({ "token": tokens[1] });
    let mut nina = s.guest();
    assert_eq!(told(&mut nina, Method::POST, "/api/invitations/accept", new.clone()).await, people_full(2));
    assert_eq!(told(&mut bart, Method::POST, "/api/invitations/accept", known.clone()).await, people_full(2));
    assert_eq!(told(&mut pia, Method::POST, "/api/me/invitations/2/accept", json!({})).await, people_full(2));
    assert_eq!((s.people(2), count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 2")), (2, 3));
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE email = 'nina@new.dev' AND password_hash IS NULL"), 1, "nothing of the answer is kept");

    s.olga.patch(&format!("/api/users/{mia_id}"), json!({ "active": false })).await;
    nina.post("/api/invitations/accept", new).await;
    assert_eq!(told(&mut bart, Method::POST, "/api/invitations/accept", known.clone()).await, people_full(2));
    s.limit(json!({ "people": 4 })).await;
    bart.post("/api/invitations/accept", known).await;
    pia.post("/api/me/invitations/2/accept", json!({})).await;
    assert_eq!(s.people(2), 4);
}

/// Somebody who is among the active people already, without a password yet, takes no new place: they
/// are invited and answer however full the organization is.
#[tokio::test(flavor = "multi_thread")]
async fn somebody_already_counted_is_invited_to_a_full_organization_and_answers() {
    let mut s = scene(true).await;
    let zed = s.olga.post("/api/users", json!({ "name": "Zed Paperless", "email": "zed@other.dev" })).await;
    s.limit(json!({ "people": 1 })).await;
    assert_eq!(s.people(2), 2);

    s.olga.post(&format!("/api/users/{}/invitation", zed["id"]), json!({ "email": "zed@other.dev", "language": "en" })).await;
    s.guest().post("/api/invitations/accept", json!({ "token": mailed(&s.resend), "password": "zed's own one" })).await;
    s.guest().post("/api/login", json!({ "email": "zed@other.dev", "password": "zed's own one" })).await;
    assert_eq!(s.people(2), 2);
}

/// Whoever holds a link an owner handed over is told the same by a full organization whether or not
/// the address has an account.
#[tokio::test(flavor = "multi_thread")]
async fn a_handed_over_link_into_a_full_organization_does_not_tell_who_has_an_account() {
    let mut s = scene(false).await;
    s.admin.member("Bart Elsewhere", "bart@hub.dev").await;
    let mut tokens = Vec::new();
    for email in ["bart@hub.dev", "nina@new.dev"] {
        let answer = s.olga.post("/api/invitations", json!({ "name": "Somebody", "email": email })).await;
        tokens.push(token(answer["link"].as_str().unwrap()));
    }
    s.limit(json!({ "people": 1 })).await;

    for token in &tokens {
        let answer = json!({ "token": token, "password": "long enough" });
        assert_eq!(told(&mut s.guest(), Method::POST, "/api/invitations/accept", answer).await, people_full(1));
    }
    s.limit(json!({ "people": 2 })).await;
    s.guest().post("/api/invitations/accept", json!({ "token": tokens[1], "password": "long enough" })).await;
}

/// A link to set a new password is not an invitation: it works for somebody new to every organization
/// though the one that invited them has filled up, and the invitation goes on waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_set_a_password_works_though_the_inviting_organization_is_full() {
    // Without mail the link the operator prints also answers the invitation that waits.
    let terms = LegalText { english: "the terms".into(), polish: "regulamin".into() };
    let mut s = scene_with(false, LegalTexts { terms: Some(terms), ..LegalTexts::default() }).await;
    // An account of their own, in no organization yet, and one that left the only one it was in.
    let (_, nora_id) = s.admin.member("Nora New", "nora@new.dev").await;
    let (mut kate, kate_id) = s.admin.member("Kate Former", "kate@hub.dev").await;
    kate.post("/api/org/leave", json!({})).await;
    s.app
        .db
        .write(|tx| {
            tx.execute("DELETE FROM org_member WHERE user_id = ?1", [nora_id])?;
            // Terms accepted on the address before anybody showed that they read its mail.
            tx.execute("INSERT INTO terms_text (version, english, polish) VALUES ('old', x'', x'')", [])?;
            Ok(tx.execute("INSERT INTO terms_acceptance (user_id, version, accepted_at) VALUES (?1, 'old', '2026-01-01')", [kate_id])?)
        })
        .unwrap();
    let old_terms = format!("SELECT coalesce(sum(CASE version WHEN 'old' THEN 1 ELSE 10 END), 0) FROM terms_acceptance WHERE user_id = {kate_id}");
    for email in ["nora@new.dev", "kate@hub.dev"] {
        s.olga.post("/api/invitations", json!({ "name": "Somebody", "email": email })).await;
    }
    s.limit(json!({ "people": 1 })).await;
    let answer = |app: &App, email: &str| {
        let link = invitations::password_link_for_operator(app, email).unwrap();
        json!({ "token": link.rsplit_once('#').unwrap().1, "password": "a new password", "acceptTerms": true })
    };

    // Somebody in no organization yet signs in without that one, and its invitation waits.
    let body = answer(&s.app, "nora@new.dev");
    s.guest().post("/api/invitations/accept", body).await;
    s.guest().post("/api/login", json!({ "email": "nora@new.dev", "password": "a new password" })).await;
    // Somebody who left can sign in nowhere without it, and is told why.
    let kates = answer(&s.app, "kate@hub.dev");
    assert_eq!(told(&mut s.guest(), Method::POST, "/api/invitations/accept", kates.clone()).await, people_full(1));
    assert_eq!(count(&s.app, &old_terms), 1, "the record of the terms is as it was");
    assert_eq!((s.people(2), count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 2")), (1, 2));

    s.limit(json!({ "people": 3 })).await;
    let noras = answer(&s.app, "nora@new.dev");
    for body in [kates, noras] {
        s.guest().post("/api/invitations/accept", body).await;
    }
    assert_eq!((s.people(2), count(&s.app, "SELECT count(*) FROM invitation WHERE org_id = 2")), (3, 0));
    assert_eq!(count(&s.app, &old_terms), 10, "accepted anew, in the place of the old record");
}

/// Whoever asks to join is answered as always; the owner's yes is refused, and the request waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_join_request_waits_while_the_organization_is_full() {
    let mut s = scene(false).await;
    let (mut rita, _) = s.admin.member("Rita Asks", "rita@hub.dev").await;
    let asked = rita.post("/api/org/join", json!({ "code": "nothing" })).await;
    s.limit(json!({ "people": 1 })).await;
    assert_eq!(rita.post("/api/org/join", json!({ "code": "other" })).await, asked, "the same answer as to a code nobody has");
    let waiting = s.olga.get("/api/org/join-requests").await;
    let approve = format!("/api/org/join-requests/{}/approve", waiting[0]["id"]);

    assert_eq!(told(&mut s.olga, Method::POST, &approve, json!({})).await, people_full(1));
    assert_eq!((s.olga.get("/api/org/join-requests").await, s.people(2)), (waiting, 1));

    s.limit(json!({ "people": 2 })).await;
    s.olga.post(&approve, json!({})).await;
    assert_eq!((s.olga.get("/api/org/join-requests").await, s.people(2)), (json!([]), 2));
}

/// Whoever founds an organization is its first person and first owner under any limit, and makes its
/// first project.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_can_be_founded_under_any_limit() {
    let mut s = scene(false).await;
    s.admin.put("/api/admin/limits", json!({ "orgPeople": 1, "orgProjects": 1, "registration": true })).await;

    s.admin.post("/api/orgs", json!({ "name": "Marketing" })).await;
    s.admin.post("/api/projects", project("ONE")).await;
    assert_eq!(told(&mut s.admin, Method::POST, "/api/users", person("Two", "two@new.dev")).await, people_full(1));

    let mut nina = s.guest();
    nina.post("/api/register", person("Nina New", "nina@new.dev")).await;
    nina.post("/api/orgs", json!({ "name": "NewCo" })).await;
    assert_eq!(nina.get("/api/bootstrap").await["user"]["orgRole"], "owner");
}
