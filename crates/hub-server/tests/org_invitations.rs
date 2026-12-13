//! Invitations belong to an organization, and an account that exists accepts one (TEAM-62). An
//! owner who invites an address learns nothing of the account it may have, here or in another
//! company; accepting adds the membership alone; links to set a new password live apart, and the
//! links that went out before the change keep working.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::db::Db;
use hub_app::schema::MIGRATIONS;
use hub_app::services::outbox::Postman;
use hub_app::services::{invitations, users};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn directory() -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-org-invite-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

fn config(resend_url: String, directory: std::path::PathBuf) -> Config {
    Config { resend_url, base_url: "https://hub.example/".to_string(), ..Config::for_tests(directory) }
}

/// Organization 1, owned by the instance's administrator, and organization 2 ("Other company"),
/// owned by Olga. E-mail is set up.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
    resend: Arc<Resend>,
}

async fn scene() -> Scene {
    scene_with(false).await
}

/// The same, with registration open (`TEAM_HUB_REGISTRATION`) when `registration` is set.
async fn scene_with(registration: bool) -> Scene {
    let (resend, url) = Resend::start();
    let app = App::new(Config { registration, ..config(url, directory()) }, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");
    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;

    Scene { app, admin, olga, resend }
}

fn link_token(resend: &Resend) -> String {
    let text = resend.last()["text"].as_str().unwrap().to_string();

    text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string()
}

fn count(app: &App, sql: &str, user_id: i64) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [user_id], |row| row.get(0))?)).expect("a count")
}

fn user_id(app: &App, email: &str) -> Option<i64> {
    app.read(|connection| Ok(connection.query_row("SELECT id FROM user WHERE email = ?1", [email], |row| row.get(0)).ok())).expect("a lookup")
}

fn emails(list: &Value) -> Vec<String> {
    list.as_array().expect("a list").iter().map(|item| item["email"].as_str().unwrap_or("").to_string()).collect()
}

fn ids(list: &Value) -> Vec<i64> {
    list.as_array().expect("a list").iter().filter_map(|item| item["id"].as_i64().or(item["userId"].as_i64())).collect()
}

/// A person of `owner`'s organization who signs in with "long enough"; their id and a client
/// signed in as them.
async fn person(owner: &mut Client, name: &str, email: &str) -> (Client, i64) {
    let made = owner.post("/api/users", json!({ "name": name, "email": email, "password": "long enough" })).await;
    let mut client = Client::new(owner.router.clone());
    client.post("/api/login", json!({ "email": email, "password": "long enough" })).await;

    (client, made["id"].as_i64().expect("a user id"))
}

/// A person of `owner`'s organization who came in through its invitation to `email`, so the
/// account has shown it reads that address's mail; their id and a client signed in as them.
async fn proven(owner: &mut Client, resend: &Resend, name: &str, email: &str) -> (Client, i64) {
    owner.post("/api/invitations", json!({ "name": name, "email": email })).await;
    let mut client = Client::new(owner.router.clone());
    let accepted = client.post("/api/invitations/accept", json!({ "token": link_token(resend), "password": "long enough" })).await;

    (client, accepted["user"]["id"].as_i64().expect("a user id"))
}

/// What an answer says once the parts the owner typed and the times of the link are set aside.
fn shape(answer: &Value) -> Value {
    let mut answer = answer.clone();

    for key in ["email", "name", "sentAt", "expiresAt"] {
        answer[key] = json!("…");
    }

    answer
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_somebody_has_elsewhere_is_answered_like_a_new_one() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (_, bart_id) = person(&mut olga, "Bart Other", "bart@other.dev").await;
    let (_, carol_id) = person(&mut olga, "Carol Other", "carol@other.dev").await;
    // Kate left organization 1; her account is still here.
    let (_, kate_id) = person(&mut admin, "Kate Former", "kate@hub.dev").await;
    admin.delete(&format!("/api/users/{kate_id}/membership")).await;
    let people_before = admin.get("/api/users").await;
    let access_before = admin.get("/api/admin/access").await;

    let mut answers = Vec::new();
    for (name, email) in [("Nina New", "nina@new.dev"), ("Bartek", "Bart@Other.dev"), ("Kasia", "kate@hub.dev")] {
        let (status, answer) =
            admin.send(Method::POST, "/api/invitations", Some(json!({ "name": name, "email": email, "orgRole": "member", "language": "en" }))).await;
        assert_eq!(status, StatusCode::OK, "{email}: {answer}");
        assert_eq!((&answer["name"], &answer["email"]), (&json!(name), &json!(email.to_lowercase())), "only what was typed: {answer}");
        answers.push(answer);
    }

    // The same answer for each, made of what the owner typed: nothing of the account.
    assert!(answers.iter().all(|answer| shape(answer) == shape(&answers[0])), "{answers:?}");
    for answer in &answers {
        for secret in ["Bart Other", "Kate Former", "Other company", "\"id\"", "userId"] {
            assert!(!answer.to_string().contains(secret), "{secret} in {answer}");
        }
    }
    // Nobody has joined: the people and their access are as they were, and the invitations show
    // what was typed.
    assert_eq!(admin.get("/api/users").await, people_before);
    assert_eq!(admin.get("/api/admin/access").await, access_before);
    let pending = admin.get("/api/invitations").await;
    assert_eq!(emails(&pending).len(), 3);
    for secret in ["Bart Other", "Kate Former", "Other company"] {
        assert!(!pending.to_string().contains(secret), "{secret} in {pending}");
    }
    let names: Vec<&str> = pending.as_array().unwrap().iter().map(|one| one["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Bartek") && names.contains(&"Kasia") && names.contains(&"Nina New"), "{names:?}");
    // A new address made an account without a password and outside every organization.
    let nina_id = count(&app, "SELECT id FROM user WHERE email = 'nina@new.dev' AND password_hash IS NULL AND ?1 = 1", 1);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", nina_id), 0);

    // Adding somebody with a password the owner types makes no account for a taken address, sets
    // no password on it and is no conflict either: it is an invitation, which says nothing of whose.
    let (status, added) =
        admin.send(Method::POST, "/api/users", Some(json!({ "name": "Carolina", "email": "carol@other.dev", "password": "chosen by the owner" }))).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(shape(&added), shape(&answers[0]));
    assert_eq!(added["name"], "Carolina");
    assert!(!added.to_string().contains("Carol Other") && !added.to_string().contains("Other company"), "{added}");
    for (email, password) in [("carol@other.dev", "short"), ("somebody.new@new.dev", "short")] {
        let (status, refused) = admin.send(Method::POST, "/api/users", Some(json!({ "name": "C", "email": email, "password": password }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "the same refusal for {email}: {refused}");
    }
    let login = json!({ "email": "carol@other.dev", "password": "chosen by the owner" });
    assert_eq!(Client::new(admin.router.clone()).refused(Method::POST, "/api/login", Some(login)).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", carol_id), 0);

    // Somebody who already is one of the organization's people is a conflict: that it knows.
    let (status, refused) = admin.send(Method::POST, "/api/invitations", Some(json!({ "name": "Me", "email": "admin@example.com" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no message reaches that address: {refused}");
    let (_, piotr_id) = person(&mut admin, "Piotr Member", "piotr@hub.dev").await;
    let (status, refused) = admin.send(Method::POST, "/api/invitations", Some(json!({ "name": "Piotr", "email": "piotr@hub.dev" }))).await;
    assert_eq!((status, &refused["error"]["message"]), (StatusCode::CONFLICT, &json!("This person is already in this organization")));
    assert!(ids(&admin.get("/api/users").await).contains(&piotr_id));

    // The letters say what to do: one who can sign in signs in and accepts; a new address sets a
    // password. The letter goes to its reader alone, so it may name the inviting organization.
    let letters = resend.sent.lock().unwrap().clone();
    let to = |email: &str| letters.iter().find(|(_, message)| message["to"] == json!([email])).expect("a letter").1["text"].as_str().unwrap().to_string();
    assert!(to("bart@other.dev").contains("Sign in to your account"), "{}", to("bart@other.dev"));
    assert!(to("nina@new.dev").contains("all it needs is a password"), "{}", to("nina@new.dev"));
    assert!(to("bart@other.dev").contains("team-hub"));
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", bart_id), 1, "still only organization 2's");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_person_has_a_separate_invitation_from_each_organization() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (mut member, _) = person(&mut admin, "Mia Member", "mia@hub.dev").await;

    admin.post("/api/invitations", json!({ "name": "Pat Typed In One", "email": "pat@hub.dev", "orgRole": "owner" })).await;
    let first = link_token(&resend);
    olga.post("/api/invitations", json!({ "name": "Patricia", "email": "pat@hub.dev", "orgRole": "member" })).await;
    let second = link_token(&resend);
    let pat_id = count(&app, "SELECT id FROM user WHERE email = 'pat@hub.dev' AND ?1 = 1", 1);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1", pat_id), 2, "one from each organization");

    // Each organization sees its own, as it typed it, and its owners alone see it.
    let one = admin.get("/api/invitations").await;
    let two = olga.get("/api/invitations").await;
    assert_eq!((one[0]["name"].as_str(), one[0]["orgRole"].as_str(), one.as_array().unwrap().len()), (Some("Pat Typed In One"), Some("owner"), 1));
    assert_eq!((two[0]["name"].as_str(), two[0]["orgRole"].as_str(), two.as_array().unwrap().len()), (Some("Patricia"), Some("member"), 1));
    for (method, path, body) in [
        (Method::GET, "/api/invitations", None),
        (Method::POST, "/api/invitations", Some(json!({ "name": "X", "email": "x@hub.dev" }))),
        (Method::DELETE, "/api/invitations/pending/pat@hub.dev", None),
    ] {
        assert_eq!(member.refused(method, path, body).await, StatusCode::FORBIDDEN, "{path}");
    }

    // Withdrawn in one, the other's stays and works.
    admin.delete("/api/invitations/pending/PAT@hub.dev").await;
    assert_eq!(admin.get("/api/invitations").await, json!([]));
    assert_eq!(olga.get("/api/invitations").await.as_array().unwrap().len(), 1);
    let mut guest = Client::new(admin.router.clone());
    assert_eq!(guest.refused(Method::POST, "/api/invitations/offer", Some(json!({ "token": first }))).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::DELETE, "/api/invitations/pending/pat@hub.dev", None).await, StatusCode::NOT_FOUND);
    admin.post("/api/invitations", json!({ "name": "Pat Typed In One", "email": "pat@hub.dev", "orgRole": "owner" })).await;
    let first = link_token(&resend);

    // The new account sets its password through organization 2's link and joins it alone.
    let offer = guest.post("/api/invitations/offer", json!({ "token": second })).await;
    assert_eq!((&offer["organization"], &offer["needsPassword"], &offer["yours"]), (&json!("Other company"), &json!(true), &json!(false)), "{offer}");
    let accepted = guest.post("/api/invitations/accept", json!({ "token": second, "password": "pat's own one" })).await;
    assert_eq!(accepted["user"]["id"], pat_id);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND role = 'member' AND active = 1", pat_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", pat_id), 0);
    assert!(emails(&guest.get("/api/users").await).contains(&"olga@other.dev".to_string()), "the new session acts in organization 2");
    assert_eq!(emails(&admin.get("/api/invitations").await), ["pat@hub.dev"], "organization 1's waits");

    // Organization 1's link is now answered by signing in: without the account's session it does nothing.
    let offer = Client::new(admin.router.clone()).post("/api/invitations/offer", json!({ "token": first })).await;
    assert_eq!((&offer["organization"], &offer["needsPassword"], &offer["yours"]), (&json!("team-hub"), &json!(false), &json!(false)), "{offer}");
    let (status, refused) =
        Client::new(admin.router.clone()).send(Method::POST, "/api/invitations/accept", Some(json!({ "token": first, "password": "taken over" }))).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::UNAUTHORIZED, &json!("sign_in_to_accept")));
    assert_eq!(guest.post("/api/invitations/offer", json!({ "token": first })).await["yours"], true);
    // It is waiting for her once she is signed in too, wherever the letter went.
    let mine = guest.get("/api/me/invitations").await;
    assert_eq!((mine[0]["organization"].as_str(), mine[0]["invitedBy"].as_str(), mine.as_array().unwrap().len()), (Some("team-hub"), Some("Bartek Admin"), 1));

    guest.post("/api/invitations/accept", json!({ "token": first })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND role = 'owner' AND active = 1", pat_id), 1);
    assert_eq!(guest.get("/api/me/invitations").await, json!([]));
    assert_eq!(admin.get("/api/invitations").await, json!([]));
    let mut again = Client::new(admin.router.clone());
    again.post("/api/login", json!({ "email": "pat@hub.dev", "password": "pat's own one" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_leaves_what_the_person_has_in_the_other_organization_as_it_was() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (mut bart, bart_id) = person(&mut olga, "Bart Other", "bart@other.dev").await;
    let (mut machine_session, _) = (Client::new(admin.router.clone()), ());
    machine_session.post("/api/login", json!({ "email": "bart@other.dev", "password": "long enough" })).await;
    let token = bart.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut machine = Client { bearer: Some(token), ..Client::new(admin.router.clone()) };
    let pairing = Client::new(admin.router.clone()).post("/api/desktop/pairings", json!({ "name": "Bart's desktop" })).await;
    bart.post(&format!("/api/desktop/pairings/{}/approve", pairing["code"].as_str().unwrap()), json!({})).await;

    admin.post("/api/invitations", json!({ "name": "Someone Else", "email": "bart@other.dev", "orgRole": "owner", "language": "pl" })).await;
    let invitation = link_token(&resend);
    assert!(resend.last()["text"].as_str().unwrap().contains("Zaloguj się"), "{}", resend.last());

    // Nobody else accepts it: not another account, not somebody signed out with a password.
    let mut olga_reads = olga.clone();
    assert_eq!(olga_reads.post("/api/invitations/offer", json!({ "token": invitation })).await["yours"], false);
    assert_eq!(
        olga_reads.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": invitation }))).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", bart_id), 0);

    let offer = machine_session.post("/api/invitations/offer", json!({ "token": invitation })).await;
    assert_eq!((&offer["yours"], &offer["needsPassword"], &offer["name"]), (&json!(true), &json!(false), &json!("Bart Other")), "{offer}");
    let accepted = machine_session.post("/api/invitations/accept", json!({ "token": invitation })).await;
    assert_eq!(accepted["user"]["id"], bart_id);
    assert!(accepted["csrf"].is_string(), "the session that accepted gets a new token: {accepted}");

    // He joined organization 1 as the owner it chose, and the session that accepted acts there.
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND role = 'owner' AND active = 1", bart_id), 1);
    assert!(emails(&machine_session.get("/api/users").await).contains(&"admin@example.com".to_string()));
    // Organization 2 as it was: his other session, his API token, his desktop app, his password, his name.
    assert!(emails(&bart.get("/api/users").await).contains(&"olga@other.dev".to_string()));
    assert_eq!(machine.send(Method::GET, "/api/projects", None).await.0, StatusCode::OK);
    assert_eq!(count(&app, "SELECT count(*) FROM desktop_pairing WHERE org_id = 2 AND user_id = ?1", bart_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND active = 1", bart_id), 1);
    Client::new(admin.router.clone()).post("/api/login", json!({ "email": "bart@other.dev", "password": "long enough" })).await;
    let listed = admin.get("/api/users").await;
    let him = listed.as_array().unwrap().iter().find(|user| user["id"] == bart_id).expect("one of organization 1's people now").clone();
    assert_eq!(him["name"], "Bart Other", "his own name, not the one typed");
    assert_eq!(admin.get("/api/invitations").await, json!([]));

    // The link works once.
    assert_eq!(
        machine_session.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": invitation }))).await,
        StatusCode::NOT_FOUND
    );
}

/// Somebody who left their only organization signs in nowhere, so they come back through the link:
/// it sets a new password on the account, which stays theirs, name and all.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_member_of_their_only_organization_comes_back_through_the_link() {
    let Scene { app, mut admin, resend, .. } = scene().await;
    let (mut kate, kate_id) = person(&mut admin, "Kate Former", "kate@hub.dev").await;
    kate.post("/api/org/leave", json!({})).await;
    // Leaving took her tokens of organization 1; one made since would work again once she is back,
    // unless coming back through the link drops what the account held.
    let token = app.db.write(|tx| users::create_token(tx, kate_id, 1, "made after leaving")).unwrap();
    assert_eq!(admin.get("/api/bootstrap").await["formerUsers"][0]["id"], kate_id);

    let added = admin.post("/api/users", json!({ "name": "K.", "email": "kate@hub.dev", "password": "chosen by the owner", "orgRole": "member" })).await;
    assert!(added["id"].is_null(), "an invitation, not her account: {added}");
    assert!(!ids(&admin.get("/api/users").await).contains(&kate_id), "she has not said yes");
    assert_eq!(resend.last()["to"], json!(["kate@hub.dev"]));

    let mut guest = Client::new(admin.router.clone());
    let offer = guest.post("/api/invitations/offer", json!({ "token": link_token(&resend) })).await;
    assert_eq!((&offer["needsPassword"], &offer["name"]), (&json!(true), &json!("Kate Former")), "{offer}");
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "kate's new one" })).await;

    assert!(ids(&admin.get("/api/users").await).contains(&kate_id));
    assert_eq!(admin.get("/api/bootstrap").await["formerUsers"], json!([]));
    assert_eq!(guest.get("/api/bootstrap").await["user"]["name"], "Kate Former");
    let mut old = Client { bearer: Some(token), ..Client::new(admin.router.clone()) };
    assert_eq!(old.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    let login = json!({ "email": "kate@hub.dev", "password": "chosen by the owner" });
    assert_eq!(Client::new(admin.router.clone()).refused(Method::POST, "/api/login", Some(login)).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND active = 1", kate_id), 1);
}

/// The address of an account without a password is how every organization it belongs to reaches
/// the person: one of them sends its invitation where it likes, but the link does not move the
/// address while another organization has the person too. The answer to the owner is the same
/// either way; only the link refuses.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_does_not_move_the_address_of_somebody_another_one_has_too() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (_, both_id) = person(&mut admin, "Bart Both", "bart@hub.dev").await;
    join_org(&app, 2, both_id);
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET password_hash = NULL WHERE id = ?1", [both_id])?)).unwrap();
    let invite = format!("/api/users/{both_id}/invitation");

    let sent = olga.post(&invite, json!({ "email": "taken.over@other.dev" })).await;
    assert_eq!((&sent["kind"], &sent["email"]), (&json!("invite"), &json!("taken.over@other.dev")));
    let mut guest = Client::new(admin.router.clone());
    let (status, refused) =
        guest.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": link_token(&resend), "password": "taken over" }))).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::NOT_FOUND, &json!("no_invitation")));
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND email = 'bart@hub.dev' AND password_hash IS NULL", both_id), 1);

    // To his own address it works, and leaves organization 1's invitation alone.
    admin.post(&invite, json!({ "email": "bart@hub.dev" })).await;
    olga.post(&invite, json!({ "email": "bart@hub.dev" })).await;
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "his own one" })).await;
    assert!(emails(&guest.get("/api/users").await).contains(&"olga@other.dev".to_string()));
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", both_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 2 AND user_id = ?1", both_id), 0);
}

/// An invitation follows the address it went to. Once another organization's link has moved the
/// account to another address, whoever reads that one does not answer what was sent to the old.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_is_answered_only_at_the_address_it_went_to() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let bart_id = olga.post("/api/users", json!({ "name": "Bart Paperless", "email": "bart@hub.dev" })).await["id"].as_i64().unwrap();

    admin.post("/api/invitations", json!({ "name": "Bart", "email": "bart@hub.dev", "orgRole": "owner" })).await;
    let to_old = link_token(&resend);
    olga.post(&format!("/api/users/{bart_id}/invitation"), json!({ "email": "somebody.else@other.dev" })).await;
    let mut reader = Client::new(admin.router.clone());
    reader.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "the new reader's" })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND email = 'somebody.else@other.dev'", bart_id), 1);

    assert_eq!(reader.get("/api/me/invitations").await, json!([]));
    assert_eq!(reader.refused(Method::POST, "/api/invitations/offer", Some(json!({ "token": to_old }))).await, StatusCode::NOT_FOUND);
    assert_eq!(reader.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": to_old }))).await, StatusCode::NOT_FOUND);
    assert_eq!(reader.refused(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", bart_id), 0);
}

/// An account that administers the instance and signs in nowhere comes back through a link only
/// when the instance's administrator sent it: whoever reads the mailbox gets the account. Sending
/// answers the same either way; the link refuses.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_instances_administrator_hands_a_dormant_administrators_account_back() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (_, igor_id) = person(&mut olga, "Igor Operator", "igor@other.dev").await;
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?)).unwrap();
    olga.delete(&format!("/api/users/{igor_id}/membership")).await;

    let (status, answer) = olga.send(Method::POST, "/api/invitations", Some(json!({ "name": "Igor", "email": "igor@other.dev" }))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut guest = Client::new(admin.router.clone());
    let (status, refused) =
        guest.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": link_token(&resend), "password": "taken over" }))).await;
    assert_eq!((status, &refused["error"]["code"]), (StatusCode::NOT_FOUND, &json!("no_invitation")));
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE user_id = ?1", igor_id), 0);

    admin.post("/api/invitations", json!({ "name": "Igor", "email": "igor@other.dev" })).await;
    guest.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "igor's new one" })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND active = 1", igor_id), 1);
}

/// An owner of one organization sees and withdraws the links its owners sent, not another's; a link
/// to set a new password is the account's, and one organization's withdrawal leaves another's.
#[tokio::test(flavor = "multi_thread")]
async fn each_organization_sees_and_withdraws_what_it_sent() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (_, both_id) = person(&mut admin, "Bart Both", "bart@hub.dev").await;
    join_org(&app, 2, both_id);
    let access = async |owner: &mut Client| owner.get("/api/admin/access").await.as_array().unwrap().iter().find(|one| one["userId"] == both_id).unwrap().clone();

    olga.post(&format!("/api/users/{both_id}/password-link"), json!({})).await;
    let token = link_token(&resend);
    assert_eq!(access(&mut olga).await["invitation"]["kind"], "password");
    assert!(access(&mut admin).await["invitation"].is_null(), "organization 2's link is its own");
    admin.delete(&format!("/api/users/{both_id}/invitation")).await;
    assert_eq!(count(&app, "SELECT count(*) FROM password_link WHERE user_id = ?1 AND org_id = 2", both_id), 1);
    assert_eq!(Client::new(admin.router.clone()).post("/api/invitations/offer", json!({ "token": token })).await["kind"], "password");
    olga.delete(&format!("/api/users/{both_id}/invitation")).await;
    assert_eq!(count(&app, "SELECT count(*) FROM password_link WHERE user_id = ?1", both_id), 0);

    // Switched off in organization 2, he gets no link from it, whether he signs in elsewhere or not.
    olga.patch(&format!("/api/users/{both_id}"), json!({ "active": false })).await;
    assert_eq!(olga.refused(Method::POST, &format!("/api/users/{both_id}/password-link"), Some(json!({}))).await, StatusCode::CONFLICT);

    // Invitations too: each organization sees its own, and withdrawing one leaves the other's.
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET password_hash = NULL WHERE id = ?1", [both_id])?)).unwrap();
    admin.post(&format!("/api/users/{both_id}/invitation"), json!({ "email": "bart@hub.dev" })).await;
    olga.post(&format!("/api/users/{both_id}/invitation"), json!({ "email": "bart.elsewhere@other.dev" })).await;
    let theirs = link_token(&resend);
    let rows = async |owner: &mut Client| -> Vec<Value> {
        owner.get("/api/admin/access").await.as_array().unwrap().iter().filter(|one| one["userId"] == both_id).cloned().collect()
    };
    let (one, two) = (rows(&mut admin).await, rows(&mut olga).await);
    assert_eq!((one.len(), one[0]["invitation"]["email"].as_str()), (1, Some("bart@hub.dev")), "{one:?}");
    assert_eq!((two.len(), two[0]["invitation"]["email"].as_str()), (1, Some("bart.elsewhere@other.dev")), "{two:?}");
    admin.delete(&format!("/api/users/{both_id}/invitation")).await;
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", both_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 2 AND user_id = ?1", both_id), 1);
    let offer = Client::new(admin.router.clone()).post("/api/invitations/offer", json!({ "token": theirs })).await;
    assert_eq!(offer["organization"], "Other company", "{offer}");
}

/// Addresses are not verified when typed, so an invitation goes to whoever reads the mailbox and
/// is answered without its link only by an account that has shown it reads it. Whoever made an
/// account for somebody else's address, with a password they know, or wrote the address into
/// their own profile, or moved it away and back, does not answer what an organization sends there.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_typed_for_an_account_does_not_answer_an_invitation_without_its_link() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let refused_in_app = async |client: &mut Client| {
        assert_eq!(client.get("/api/me/invitations").await, json!([]));
        // Nor turned down, which would kill the link that went to the mailbox.
        assert_eq!(client.refused(Method::DELETE, "/api/me/invitations/1", None).await, StatusCode::NOT_FOUND);
        client.refused(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await
    };

    // Organization 2's owner makes an account for the address with a password she chose.
    let (mut planted, planted_id) = person(&mut olga, "Ceo", "ceo@hub.dev").await;
    admin.post("/api/invitations", json!({ "name": "Our CEO", "email": "ceo@hub.dev", "orgRole": "owner" })).await;
    let mailed = link_token(&resend);
    assert_eq!(refused_in_app(&mut planted).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", planted_id), 0);
    // Whoever reads the mailbox and holds the account answers through the link, which proves the address.
    planted.post("/api/invitations/accept", json!({ "token": mailed })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND email_proven = 1", planted_id), 1);

    // An account that proved one address writes another into its profile.
    let (mut mover, mover_id) = proven(&mut olga, &resend, "Mover", "mover@other.dev").await;
    mover.patch(&format!("/api/users/{mover_id}"), json!({ "email": "boss@hub.dev", "currentPassword": "long enough" })).await;
    admin.post("/api/invitations", json!({ "name": "Boss", "email": "boss@hub.dev", "orgRole": "owner" })).await;
    assert_eq!(refused_in_app(&mut mover).await, StatusCode::NOT_FOUND);

    // An account somebody made without a password is sent organization 1's invitation; its other
    // organization moves it to a mailbox it reads, and its holder writes the address back.
    let paul_id = olga.post("/api/users", json!({ "name": "Paul Paperless", "email": "paul@hub.dev" })).await["id"].as_i64().unwrap();
    admin.post("/api/invitations", json!({ "name": "Paul", "email": "paul@hub.dev", "orgRole": "owner" })).await;
    olga.post(&format!("/api/users/{paul_id}/invitation"), json!({ "email": "not.paul@other.dev" })).await;
    let mut swapper = Client::new(admin.router.clone());
    swapper.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "long enough" })).await;
    swapper.patch(&format!("/api/users/{paul_id}"), json!({ "email": "paul@hub.dev", "currentPassword": "long enough" })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1", paul_id), 0, "what was sent to the address went when it changed");
    assert_eq!(refused_in_app(&mut swapper).await, StatusCode::NOT_FOUND);

    for id in [mover_id, paul_id] {
        assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", id), 0);
    }
}

/// An account that has proven its address answers an invitation from its profile: it joins with
/// the role it was invited as, and the session that accepted acts in the new organization under a
/// new CSRF token. Turning one down touches nobody else's, and an expired one is not answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_proven_account_accepts_or_declines_from_its_profile() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (mut pia, pia_id) = proven(&mut olga, &resend, "Pia Proven", "pia@other.dev").await;
    let (mut dan, _) = proven(&mut olga, &resend, "Dan Declines", "dan@other.dev").await;
    let (mut eve, _) = proven(&mut olga, &resend, "Eve Late", "eve@other.dev").await;
    for (name, email) in [("Pia", "pia@other.dev"), ("Dan", "dan@other.dev"), ("Eve", "eve@other.dev")] {
        admin.post("/api/invitations", json!({ "name": name, "email": email, "orgRole": "owner" })).await;
    }

    let mine = pia.get("/api/me/invitations").await;
    assert_eq!((mine[0]["orgId"].as_i64(), mine.as_array().unwrap().len()), (Some(1), 1), "{mine}");
    let before = pia.csrf.clone();
    let accepted = pia.post("/api/me/invitations/1/accept", json!({})).await;
    assert!(accepted["csrf"].is_string() && pia.csrf != before, "{accepted}");
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND role = 'owner' AND active = 1", pia_id), 1);
    assert!(emails(&pia.get("/api/users").await).contains(&"admin@example.com".to_string()), "the session acts in organization 1");
    assert_eq!(pia.get("/api/me/invitations").await, json!([]));

    dan.delete("/api/me/invitations/1").await;
    assert_eq!(dan.get("/api/me/invitations").await, json!([]));
    assert_eq!(emails(&admin.get("/api/invitations").await), ["eve@other.dev"], "only Dan's went");

    app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET expires_at = '2000-01-01T00:00:00.000Z' WHERE email = 'eve@other.dev'", [])?)).unwrap();
    assert_eq!(eve.get("/api/me/invitations").await, json!([]));
    assert_eq!(eve.refused(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await, StatusCode::NOT_FOUND);
}

/// An API token answers no invitation, from the profile or through the link: that takes the
/// account's browser session.
#[tokio::test(flavor = "multi_thread")]
async fn an_api_token_answers_no_invitation() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (mut tia, tia_id) = proven(&mut olga, &resend, "Tia Token", "tia@other.dev").await;
    let token = tia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    admin.post("/api/invitations", json!({ "name": "Tia", "email": "tia@other.dev" })).await;
    let mailed = link_token(&resend);
    let mut script = Client::new(admin.router.clone());
    script.bearer = Some(token);

    assert_eq!(script.refused(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(script.refused(Method::DELETE, "/api/me/invitations/1", None).await, StatusCode::FORBIDDEN);
    assert_eq!(script.refused(Method::POST, "/api/invitations/accept", Some(json!({ "token": mailed }))).await, StatusCode::FORBIDDEN);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1", tia_id), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", tia_id), 1);

    tia.post("/api/me/invitations/1/accept", json!({})).await;
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND active = 1", tia_id), 1, "in the browser it is answered");
}

/// An account an invitation made for a new address goes once its last invitation is withdrawn or
/// has expired, so the address registers; another organization's invitation keeps it. Somebody who
/// was one of an organization's people stays, though they never had a password. Nor does one
/// organization withdraw what another sent.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_only_invitations_made_goes_with_the_last_of_them() {
    let Scene { app, mut admin, mut olga, .. } = scene_with(true).await;
    admin.post("/api/invitations", json!({ "name": "New", "email": "new@hub.dev" })).await;
    olga.post("/api/invitations", json!({ "name": "New", "email": "new@hub.dev" })).await;
    let new_id = user_id(&app, "new@hub.dev").expect("the account the invitation made");

    admin.delete("/api/invitations/pending/new@hub.dev").await;
    assert_eq!(user_id(&app, "new@hub.dev"), Some(new_id), "organization 2's invitation still waits for it");
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 2 AND user_id = ?1", new_id), 1);
    olga.delete("/api/invitations/pending/new@hub.dev").await;
    assert_eq!(user_id(&app, "new@hub.dev"), None);
    let mut new = Client::new(admin.router.clone());
    new.post("/api/register", json!({ "name": "New Person", "email": "new@hub.dev", "password": "long enough" })).await;

    admin.post("/api/invitations", json!({ "name": "Late", "email": "late@hub.dev" })).await;
    let late_id = user_id(&app, "late@hub.dev").unwrap();
    assert_eq!(olga.refused(Method::DELETE, "/api/invitations/pending/late@hub.dev", None).await, StatusCode::NOT_FOUND, "organization 1's");
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", late_id), 1);
    app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET expires_at = '2000-01-01T00:00:00.000Z' WHERE user_id = ?1", [late_id])?)).unwrap();
    let mut late = Client::new(admin.router.clone());
    late.post("/api/register", json!({ "name": "Late Person", "email": "late@hub.dev", "password": "long enough" })).await;
    let registered = app.read(|connection| Ok(connection.query_row("SELECT name, password_hash IS NOT NULL FROM user WHERE email = 'late@hub.dev'", [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)))?)).unwrap();
    assert_eq!(registered, ("Late Person".to_string(), true), "the address was given up for the account that registered");
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1", late_id), 0, "the expired invitation went with the account");

    let zed_id = admin.post("/api/users", json!({ "name": "Zed Paperless", "email": "zed@hub.dev" })).await["id"].as_i64().unwrap();
    admin.delete(&format!("/api/users/{zed_id}/membership")).await;
    admin.post("/api/invitations", json!({ "name": "Zed", "email": "zed@hub.dev" })).await;
    admin.delete("/api/invitations/pending/zed@hub.dev").await;
    assert_eq!(user_id(&app, "zed@hub.dev"), Some(zed_id), "a former member is kept");
    assert_eq!(admin.get("/api/bootstrap").await["formerUsers"][0]["id"], zed_id);
}

/// Without mail, an owner adding somebody whose account is blank (they left without ever signing
/// in) is shown the link of the invitation to hand over. Through it the person sets a password and
/// comes back, though the address stays unproven: nobody mailed it. An account that is not blank,
/// because it signs in or is another organization's, comes with no link.
#[tokio::test(flavor = "multi_thread")]
async fn without_mail_the_owner_hands_over_the_link_of_a_blank_account() {
    let (app, mut admin, mut olga) = scene_without_mail().await;
    let zed_id = admin.post("/api/users", json!({ "name": "Zed Paperless", "email": "zed@hub.dev" })).await["id"].as_i64().unwrap();
    admin.delete(&format!("/api/users/{zed_id}/membership")).await;

    let added = admin.post("/api/users", json!({ "name": "Zed", "email": "zed@hub.dev", "password": "typed by the owner", "orgRole": "owner" })).await;
    let link = added["link"].as_str().expect("a link to hand over").to_string();
    assert!(link.starts_with("https://hub.example/invite#"), "{link}");
    let mut zed = Client::new(admin.router.clone());
    let accepted = zed.post("/api/invitations/accept", json!({ "token": link.split('#').nth(1).unwrap(), "password": "zed's own one" })).await;
    assert_eq!(accepted["user"]["id"], zed_id);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND role = 'owner' AND active = 1", zed_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND email_proven = 0", zed_id), 1, "a link nobody mailed proves no address");

    person(&mut olga, "Bart Other", "bart@other.dev").await;
    let pat_id = olga.post("/api/users", json!({ "name": "Pat Paperless", "email": "pat@other.dev" })).await["id"].as_i64().unwrap();
    for email in ["bart@other.dev", "pat@other.dev"] {
        let added = admin.post("/api/users", json!({ "name": "Somebody", "email": email, "password": "typed by the owner" })).await;
        assert!(added.get("link").is_none() && added["email"] == email, "{added}");
    }
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", pat_id), 1);
}

/// A link the owner was handed for a blank account, because the letter did not go out, stops
/// working once the person claims the account through another organization's letter: though they
/// later sign in nowhere, whoever kept the link does not set their password.
#[tokio::test(flavor = "multi_thread")]
async fn a_handed_over_link_stops_working_once_the_account_is_claimed_elsewhere() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let zed_id = admin.post("/api/users", json!({ "name": "Zed Paperless", "email": "zed@hub.dev" })).await["id"].as_i64().unwrap();
    admin.delete(&format!("/api/users/{zed_id}/membership")).await;
    // Refused for good: a busy server would be asked once more.
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    let added = admin.post("/api/users", json!({ "name": "Zed", "email": "zed@hub.dev", "password": "typed by the owner" })).await;
    let kept = added["link"].as_str().expect("a link to hand over").split('#').nth(1).unwrap().to_string();

    olga.post("/api/invitations", json!({ "name": "Zed", "email": "zed@hub.dev" })).await;
    let mut zed = Client::new(admin.router.clone());
    let accepted = zed.post("/api/invitations/accept", json!({ "token": link_token(&resend), "password": "zed's own one" })).await;
    assert_eq!(accepted["user"]["id"], zed_id);
    zed.post("/api/org/leave", json!({})).await;

    let mut holder = Client::new(admin.router.clone());
    assert_eq!(holder.refused(Method::POST, "/api/invitations/offer", Some(json!({ "token": kept }))).await, StatusCode::NOT_FOUND);
    let taken = json!({ "token": kept, "password": "the owner's choice" });
    assert_eq!(holder.refused(Method::POST, "/api/invitations/accept", Some(taken)).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE id = ?1 AND email_proven = 1", zed_id), 1, "the password Zed set stays");
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND active = 1", zed_id), 0);
}

/// An account another organization's invitation made, which expired unanswered, gives the address
/// up: an owner adding it with a typed password makes the account they mean, as for a new address.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_whose_invitation_expired_is_added_afresh() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    olga.post("/api/invitations", json!({ "name": "New", "email": "new@hub.dev" })).await;
    let placeholder = user_id(&app, "new@hub.dev").expect("the account the invitation made");
    // An account made after it, so the one made afresh cannot take the placeholder's id again.
    olga.post("/api/invitations", json!({ "name": "Later", "email": "later@hub.dev" })).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET expires_at = '2000-01-01T00:00:00.000Z' WHERE user_id = ?1", [placeholder])?)).unwrap();

    let added = admin.post("/api/users", json!({ "name": "New Person", "email": "new@hub.dev", "password": "typed by the owner" })).await;
    let new_id = added["id"].as_i64().unwrap_or_else(|| panic!("an account, not an invitation: {added}"));
    assert_ne!(new_id, placeholder);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1", placeholder), 0);
    let mut new = Client::new(admin.router.clone());
    new.post("/api/login", json!({ "email": "new@hub.dev", "password": "typed by the owner" })).await;
    assert_eq!(new.get("/api/bootstrap").await["user"]["id"], new_id);

    // A former member another organization's invitation waited for, until it expired, is blank
    // again: the owner is handed the link when the letter does not go out.
    let zed_id = admin.post("/api/users", json!({ "name": "Zed Paperless", "email": "zed@hub.dev" })).await["id"].as_i64().unwrap();
    admin.delete(&format!("/api/users/{zed_id}/membership")).await;
    olga.post("/api/invitations", json!({ "name": "Zed", "email": "zed@hub.dev" })).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET expires_at = '2000-01-01T00:00:00.000Z' WHERE org_id = 2 AND user_id = ?1", [zed_id])?)).unwrap();
    // Refused for good: a busy server would be asked once more.
    resend.answer(403, json!({ "message": "The hub.dev domain is not verified" }));
    let added = admin.post("/api/users", json!({ "name": "Zed", "email": "zed@hub.dev", "password": "typed by the owner" })).await;
    assert!(added["link"].is_string(), "a link to hand over: {added}");
}

/// Organization 1 and organization 2 (Olga's), on an instance that cannot send mail.
async fn scene_without_mail() -> (App, Client, Client) {
    let app = App::new(config("http://127.0.0.1:9".to_string(), directory()), modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.dev").await;

    (app, admin, olga)
}

/// Without mail, adding somebody whose address has an account is an invitation all the same; and
/// so it is with mail for an address no message reaches. The account, whose address nobody has
/// proven, does not answer it from its profile.
#[tokio::test(flavor = "multi_thread")]
async fn adding_a_taken_address_is_an_invitation_whether_a_letter_can_go_or_not() {
    let (app, mut admin, mut olga) = scene_without_mail().await;
    let (mut bart, bart_id) = person(&mut olga, "Bart Other", "bart@other.dev").await;
    let (status, refused) = admin.send(Method::POST, "/api/invitations", Some(json!({ "name": "N", "email": "n@new.dev" }))).await;
    assert_ne!(status, StatusCode::OK, "an invitation by address needs mail: {refused}");

    let (status, added) = admin.send(Method::POST, "/api/users", Some(json!({ "name": "Bartek", "email": "bart@other.dev", "password": "typed by the owner" }))).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let keys = |answer: &Value| answer.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&added), ["email", "expiresAt", "name", "orgRole", "sentAt"], "{added}");
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", bart_id), 1);
    assert_eq!(bart.get("/api/me/invitations").await, json!([]));
    assert_eq!(bart.refused(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await, StatusCode::NOT_FOUND);

    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let (_, ex_id) = person(&mut olga, "Ex Ample", "taken@example.com").await;
    let letters = resend.sent.lock().unwrap().len();
    let (status, added) = admin.send(Method::POST, "/api/users", Some(json!({ "name": "Ex", "email": "taken@example.com", "password": "typed by the owner" }))).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(keys(&added), ["email", "expiresAt", "name", "orgRole", "sentAt"], "{added}");
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE org_id = 1 AND user_id = ?1", ex_id), 1);
    assert_eq!(resend.sent.lock().unwrap().len(), letters, "no letter to an address nobody reads");
}

/// Without mail, somebody who left their only organization signs in nowhere and no letter reaches
/// them. The link the operator prints (`team-hub reset-password`) proves the address, and they
/// come back into the organization whose invitation waits there, with the role it gave.
#[tokio::test(flavor = "multi_thread")]
async fn without_mail_a_former_member_comes_back_through_the_operators_link() {
    let (app, mut admin, _) = scene_without_mail().await;
    let (mut kate, kate_id) = person(&mut admin, "Kate Former", "kate@hub.dev").await;
    kate.post("/api/org/leave", json!({})).await;
    let added = admin.post("/api/users", json!({ "name": "Kate", "email": "kate@hub.dev", "password": "chosen by the owner", "orgRole": "owner" })).await;
    assert!(added["id"].is_null(), "an invitation: {added}");
    assert!(added.get("link").is_none(), "Kate has a password, so the owner is handed no link: {added}");
    let login = json!({ "email": "kate@hub.dev", "password": "long enough" });
    assert_eq!(Client::new(admin.router.clone()).refused(Method::POST, "/api/login", Some(login)).await, StatusCode::UNAUTHORIZED);

    let link = invitations::password_link_for_operator(&app, "kate@hub.dev").unwrap();
    let token = link.split('#').nth(1).unwrap();
    let mut guest = Client::new(admin.router.clone());
    let (status, accepted) = guest.send(Method::POST, "/api/invitations/accept", Some(json!({ "token": token, "password": "kate's new one" }))).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["user"]["id"], kate_id);
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND user_id = ?1 AND role = 'owner' AND active = 1", kate_id), 1);
    assert_eq!(guest.get("/api/bootstrap").await["user"]["id"], kate_id);
    assert_eq!(admin.get("/api/invitations").await, json!([]));
}

/// The links that went out before invitations belonged to organizations keep working once the
/// migration has run: a link to set a new password, and an invitation, which joins the
/// organization the person is in, failing that the sender's.
#[tokio::test(flavor = "multi_thread")]
async fn links_sent_before_the_migration_still_work() {
    let directory = directory();
    let config = config("http://127.0.0.1:9".to_string(), directory);
    std::fs::create_dir_all(&config.data_dir).unwrap();
    {
        let old = Db::open(&config.database_path()).unwrap();
        let migration = MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE password_link")).expect("the migration");
        old.migrate("core", &MIGRATIONS[..migration]).unwrap();
        old.write(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO user (id, email, name, password_hash, role, color, created_at) VALUES
                    (1, 'admin@hub.dev', 'Ada Admin', 'x', 'admin', '#fff', '2026-01-01'),
                    (2, 'anna@hub.dev', 'Anna Nowak', 'x', 'member', '#fff', '2026-01-01'),
                    (3, 'jira-3@imported.invalid', 'Zofia Maj', NULL, 'member', '#fff', '2026-01-01'),
                    (4, 'olga@other.dev', 'Olga Other', 'x', 'member', '#fff', '2026-01-01'),
                    (5, 'oskar@other.dev', 'Oskar Other', 'x', 'member', '#fff', '2026-01-01'),
                    (6, 'pola@other.dev', 'Pola Paperless', NULL, 'member', '#fff', '2026-01-01'),
                    (7, 'nina@other.dev', 'Nina Nowhere', NULL, 'member', '#fff', '2026-01-01');
                 INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other-code', '2026-01-01');
                 INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES
                    (1, 1, 'owner', 1, '2026-01-01'), (1, 2, 'member', 1, '2026-01-01'), (1, 3, 'member', 0, '2026-01-01'),
                    (2, 4, 'owner', 1, '2026-01-01'), (2, 5, 'member', 1, '2026-01-01'), (2, 6, 'owner', 0, '2026-01-01');
                 INSERT INTO invitation (user_id, token_hash, email, invited_by, sent_at, expires_at, kind) VALUES
                    (2, '{}', 'anna@hub.dev', 1, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'password'),
                    (3, '{}', 'zofia@hub.dev', 1, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'invite'),
                    (5, '{}', 'oskar@other.dev', 4, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'password'),
                    (6, '{}', 'pola@other.dev', 1, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'invite'),
                    (7, '{}', 'nina@other.dev', 4, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'invite');",
                hub_app::auth::digest("reset-before"),
                hub_app::auth::digest("invite-before"),
                hub_app::auth::digest("reset-other"),
                hub_app::auth::digest("invite-other"),
                hub_app::auth::digest("invite-nowhere"),
            ))?;
            Ok(())
        })
        .unwrap();
    }

    let app = App::new(config, modules()).unwrap();
    assert_eq!(count(&app, "SELECT org_id FROM password_link WHERE user_id = ?1", 2), 1, "sent by an owner of organization 1");
    assert_eq!(count(&app, "SELECT org_id FROM invitation WHERE user_id = ?1", 3), 1);
    // Organization 2's: a link its owner sent, an invitation to one of its people (whoever sent
    // it, the person's organization wins), and one to somebody in none, which the sender's gets.
    assert_eq!(count(&app, "SELECT org_id FROM password_link WHERE user_id = ?1", 5), 2);
    assert_eq!(count(&app, "SELECT org_id FROM invitation WHERE user_id = ?1", 6), 2);
    assert_eq!(count(&app, "SELECT count(*) FROM invitation WHERE user_id = ?1 AND role = 'owner'", 6), 1, "the role they have there");
    assert_eq!(count(&app, "SELECT org_id FROM invitation WHERE user_id = ?1", 7), 2);
    let router = build_router(app.clone());

    let mut anna = Client::new(router.clone());
    assert_eq!(anna.post("/api/invitations/offer", json!({ "token": "reset-before" })).await["kind"], "password");
    let accepted = anna.post("/api/invitations/accept", json!({ "token": "reset-before", "password": "anna's new one" })).await;
    assert_eq!(accepted["user"]["id"], 2);

    let mut zofia = Client::new(router.clone());
    let offer = zofia.post("/api/invitations/offer", json!({ "token": "invite-before" })).await;
    assert_eq!((&offer["kind"], &offer["organization"], &offer["needsPassword"]), (&json!("invite"), &json!("team-hub"), &json!(true)), "{offer}");
    let accepted = zofia.post("/api/invitations/accept", json!({ "token": "invite-before", "password": "zofia's own one" })).await;
    assert_eq!((&accepted["user"]["id"], &accepted["user"]["email"]), (&json!(3), &json!("zofia@hub.dev")));
    assert_eq!(count(&app, "SELECT active FROM org_member WHERE org_id = 1 AND user_id = ?1", 3), 1);
    assert_eq!(zofia.get("/api/bootstrap").await["user"]["id"], 3);
}

// ---------- the owners hear who joined through an invitation ----------

/// The mails `resend` took from the `from`th on: to whom, and what each says.
fn mails_since(resend: &Resend, from: usize) -> Vec<(String, Value)> {
    resend.sent.lock().unwrap()[from..].iter().map(|(_, mail)| (mail["to"][0].as_str().unwrap().to_string(), mail.clone())).collect()
}

fn set(app: &App, sql: &str, user_id: i64) {
    app.db.write(|tx| Ok(tx.execute(sql, [user_id])?)).unwrap();
}

/// Every active owner of the organization is mailed who joined, with what role, and where to see the
/// organization's people; a member, an owner switched off and the person who joined are not. The mail
/// goes in the reader's language and nobody chooses it off.
#[tokio::test(flavor = "multi_thread")]
async fn accepting_an_invitation_mails_the_active_owners_who_joined_and_with_what_role() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let postman = Postman::new(&app, Utc::now);
    let (_, otto_id) = person(&mut olga, "Otto Owner", "otto@other.dev").await;
    olga.patch(&format!("/api/users/{otto_id}"), json!({ "orgRole": "owner" })).await;
    set(&app, "UPDATE user SET language = 'pl' WHERE id = ?1", otto_id);
    person(&mut olga, "Mia Member", "mia@other.dev").await;
    let (_, ivy_id) = person(&mut olga, "Ivy Idle", "ivy@other.dev").await;
    olga.patch(&format!("/api/users/{ivy_id}"), json!({ "orgRole": "owner" })).await;
    set(&app, "UPDATE org_member SET active = 0 WHERE org_id = 2 AND user_id = ?1", ivy_id);
    let (mut bart, _) = person(&mut admin, "Bart Hub", "bart@hub.dev").await;

    olga.post("/api/invitations", json!({ "name": "Bart", "email": "bart@hub.dev", "orgRole": "member", "language": "en" })).await;
    let token = link_token(&resend);
    let before = resend.count();
    bart.post("/api/invitations/accept", json!({ "token": token })).await;
    assert_eq!(resend.count(), before, "nothing goes out while the membership is saved");
    postman.round().unwrap();

    let mut mails = mails_since(&resend, before);
    mails.sort_by(|a, b| a.0.cmp(&b.0));
    let to: Vec<&str> = mails.iter().map(|(to, _)| to.as_str()).collect();
    assert_eq!(to, ["olga@other.dev", "otto@other.dev"], "the active owners alone");

    let olgas = &mails[0].1;
    assert_eq!(olgas["subject"], "Bart Hub joined \u{201c}Other company\u{201d}");
    let text = olgas["text"].as_str().unwrap();
    assert!(text.contains("Bart Hub (bart@hub.dev) accepted an invitation and joined the organization \u{201c}Other company\u{201d} on TeamHub."), "{text}");
    assert!(text.contains("Role: member."), "{text}");
    assert!(text.contains("https://hub.example/settings/organization?org=2\n"), "the organization's page, in that organization: {text}");
    assert!(olgas["headers"]["List-Unsubscribe"].is_null(), "nobody chooses this mail off");

    let ottos = mails[1].1["text"].as_str().unwrap();
    assert!(ottos.contains("Bart Hub (bart@hub.dev) przyjmuje zaproszenie i dołącza do organizacji „Other company”"), "{ottos}");
    assert!(ottos.contains("Rola: członek."), "{ottos}");
}

/// Somebody invited as an owner is an active owner by the time the owners are mailed, and is not
/// mailed about themselves, also when they answer the link signed out, setting their password.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_who_joins_is_not_mailed_about_themselves() {
    let Scene { app, mut olga, resend, .. } = scene().await;
    let postman = Postman::new(&app, Utc::now);

    olga.post("/api/invitations", json!({ "name": "Nina New", "email": "nina@new.dev", "orgRole": "owner", "language": "en" })).await;
    let token = link_token(&resend);
    let before = resend.count();
    let mut guest = Client::new(olga.router.clone());
    guest.post("/api/invitations/accept", json!({ "token": token, "password": "long enough" })).await;
    let nina_id = user_id(&app, "nina@new.dev").unwrap();
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND role = 'owner' AND active = 1", nina_id), 1);
    postman.round().unwrap();

    let mails = mails_since(&resend, before);
    assert_eq!(mails.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["olga@other.dev"]);
    let text = mails[0].1["text"].as_str().unwrap();
    assert!(text.contains("Nina New (nina@new.dev) accepted an invitation"), "{text}");
    assert!(text.contains("Role: owner."), "{text}");
}

/// Accepting from the profile, without the link, mails the owners as well.
#[tokio::test(flavor = "multi_thread")]
async fn accepting_from_the_profile_mails_the_owners_too() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let postman = Postman::new(&app, Utc::now);
    let (mut paula, _) = proven(&mut admin, &resend, "Paula Proven", "paula@hub.dev").await;
    // She came into organization 1 through its invitation, which its owner hears of first.
    postman.round().unwrap();
    assert_eq!(resend.last()["to"], json!(["admin@example.com"]));
    olga.post("/api/invitations", json!({ "name": "Paula", "email": "paula@hub.dev", "orgRole": "owner", "language": "en" })).await;
    let before = resend.count();

    paula.post("/api/me/invitations/2/accept", json!({})).await;
    postman.round().unwrap();

    let mails = mails_since(&resend, before);
    assert_eq!(mails.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["olga@other.dev"]);
    assert!(mails[0].1["text"].as_str().unwrap().contains("Role: owner."), "{:?}", mails[0].1);
}

/// The mail names the role the person has, which is the invitation's only when they were none of
/// the organization's people: a membership that was switched off comes back with its own role.
/// Somebody who left has no membership left and comes back with the invitation's.
#[tokio::test(flavor = "multi_thread")]
async fn the_mail_names_the_role_the_person_has_once_they_joined() {
    let Scene { app, mut olga, resend, .. } = scene().await;
    let postman = Postman::new(&app, Utc::now);
    let (_, kate_id) = person(&mut olga, "Kate Former", "kate@other.dev").await;
    olga.patch(&format!("/api/users/{kate_id}"), json!({ "orgRole": "owner" })).await;
    olga.delete(&format!("/api/users/{kate_id}/membership")).await;

    olga.post("/api/invitations", json!({ "name": "Kate", "email": "kate@other.dev", "orgRole": "member", "language": "en" })).await;
    let token = link_token(&resend);
    // Before she answers, her old membership is back, switched off, with the role she had.
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (2, ?1, 'owner', 0, '2026-01-01')", [kate_id])?))
        .unwrap();
    let before = resend.count();
    let mut guest = Client::new(olga.router.clone());
    guest.post("/api/invitations/accept", json!({ "token": token, "password": "kate's new one" })).await;
    postman.round().unwrap();

    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND role = 'owner' AND active = 1", kate_id), 1);
    let mails = mails_since(&resend, before);
    assert_eq!(mails.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["olga@other.dev"], "not Kate, an owner again");
    assert!(mails[0].1["text"].as_str().unwrap().contains("Role: owner."), "the role she has, not the invitation's: {:?}", mails[0].1);

    // She leaves; the next invitation, as a member, is what she comes back as.
    guest.post("/api/org/leave", json!({})).await;
    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1", kate_id), 0);
    olga.post("/api/invitations", json!({ "name": "Kate", "email": "kate@other.dev", "orgRole": "member", "language": "en" })).await;
    let token = link_token(&resend);
    let before = resend.count();
    Client::new(olga.router.clone()).post("/api/invitations/accept", json!({ "token": token, "password": "kate's third one" })).await;
    postman.round().unwrap();

    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND role = 'member' AND active = 1", kate_id), 1);
    let mails = mails_since(&resend, before);
    assert_eq!(mails.len(), 1);
    assert!(mails[0].1["text"].as_str().unwrap().contains("Role: member."), "{:?}", mails[0].1);
}

/// The mail goes only to whoever still owns the organization when it goes out, and only while the
/// person who joined is still one of its people.
#[tokio::test(flavor = "multi_thread")]
async fn the_mail_about_who_joined_goes_only_while_it_still_holds() {
    let Scene { app, mut admin, mut olga, resend } = scene().await;
    let postman = Postman::new(&app, Utc::now);
    let (_, otto_id) = person(&mut olga, "Otto Owner", "otto@other.dev").await;
    olga.patch(&format!("/api/users/{otto_id}"), json!({ "orgRole": "owner" })).await;
    let (mut bart, bart_id) = person(&mut admin, "Bart Hub", "bart@hub.dev").await;
    olga.post("/api/invitations", json!({ "name": "Bart", "email": "bart@hub.dev", "language": "en" })).await;
    let token = link_token(&resend);
    let before = resend.count();

    bart.post("/api/invitations/accept", json!({ "token": token })).await;
    // Otto is no longer an owner by the time the mail goes out.
    olga.patch(&format!("/api/users/{otto_id}"), json!({ "orgRole": "member" })).await;
    postman.round().unwrap();
    assert_eq!(mails_since(&resend, before).iter().map(|(to, _)| to.clone()).collect::<Vec<_>>(), ["olga@other.dev"]);

    // Ann joins and is removed before the mail goes out: it does not go.
    let (mut ann, _) = person(&mut admin, "Ann Hub", "ann@hub.dev").await;
    olga.post("/api/invitations", json!({ "name": "Ann", "email": "ann@hub.dev", "language": "en" })).await;
    let token = link_token(&resend);
    let ann_id = user_id(&app, "ann@hub.dev").unwrap();
    ann.post("/api/invitations/accept", json!({ "token": token })).await;
    olga.delete(&format!("/api/users/{ann_id}/membership")).await;
    let before = resend.count();
    postman.round().unwrap();
    assert_eq!(resend.count(), before);
    assert_eq!(count(&app, "SELECT count(*) FROM mail_outbox WHERE actor_id = ?1 AND error = 'The person who joined is no longer one of the organization''s people'", ann_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM mail_outbox WHERE actor_id = ?1 AND kind = 'member_joined'", bart_id), 2);
}

/// Without mail set up, accepting an invitation queues nothing.
#[tokio::test(flavor = "multi_thread")]
async fn without_mail_nothing_is_queued_about_who_joined() {
    let (app, mut admin, mut olga) = scene_without_mail().await;
    let (mut bart, bart_id) = person(&mut admin, "Bart Hub", "bart@hub.dev").await;
    olga.post("/api/users", json!({ "name": "Bart", "email": "bart@hub.dev", "password": "typed by the owner" })).await;
    set(&app, "UPDATE user SET email_proven = 1 WHERE id = ?1", bart_id);

    bart.post("/api/me/invitations/2/accept", json!({})).await;

    assert_eq!(count(&app, "SELECT count(*) FROM org_member WHERE org_id = 2 AND user_id = ?1 AND active = 1", bart_id), 1);
    assert_eq!(count(&app, "SELECT count(*) FROM mail_outbox WHERE actor_id = ?1", bart_id), 0);
}
