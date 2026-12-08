//! Invitations belong to an organization, and an account that exists accepts one (TEAM-62). An
//! owner who invites an address learns nothing of the account it may have, here or in another
//! company; accepting adds the membership alone; links to set a new password live apart, and the
//! links that went out before the change keep working.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::resend::Resend;
use common::{join_org, other_org, Client};
use hub_app::db::Db;
use hub_app::schema::MIGRATIONS;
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
    let (resend, url) = Resend::start();
    let app = App::new(config(url, directory()), modules()).unwrap();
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
    let token = kate.post("/api/me/tokens", json!({ "name": "old" })).await["token"].as_str().unwrap().to_string();
    kate.post("/api/org/leave", json!({})).await;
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
}

/// The links that went out before invitations belonged to organizations keep working once the
/// migration has run: a link to set a new password, and an invitation, which joins organization 1.
#[tokio::test(flavor = "multi_thread")]
async fn links_sent_before_the_migration_still_work() {
    let directory = directory();
    let config = config("http://127.0.0.1:9".to_string(), directory);
    std::fs::create_dir_all(&config.data_dir).unwrap();
    {
        let old = Db::open(&config.database_path()).unwrap();
        old.migrate("core", &MIGRATIONS[..MIGRATIONS.len() - 1]).unwrap();
        old.write(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO user (id, email, name, password_hash, role, color, created_at) VALUES
                    (1, 'admin@hub.dev', 'Ada Admin', 'x', 'admin', '#fff', '2026-01-01'),
                    (2, 'anna@hub.dev', 'Anna Nowak', 'x', 'member', '#fff', '2026-01-01'),
                    (3, 'jira-3@imported.invalid', 'Zofia Maj', NULL, 'member', '#fff', '2026-01-01');
                 INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES
                    (1, 1, 'owner', 1, '2026-01-01'), (1, 2, 'member', 1, '2026-01-01'), (1, 3, 'member', 0, '2026-01-01');
                 INSERT INTO invitation (user_id, token_hash, email, invited_by, sent_at, expires_at, kind) VALUES
                    (2, '{}', 'anna@hub.dev', 1, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'password'),
                    (3, '{}', 'zofia@hub.dev', 1, '2026-12-01T00:00:00.000Z', '2999-01-01T00:00:00.000Z', 'invite');",
                hub_app::auth::digest("reset-before"),
                hub_app::auth::digest("invite-before"),
            ))?;
            Ok(())
        })
        .unwrap();
    }

    let app = App::new(config, modules()).unwrap();
    assert_eq!(count(&app, "SELECT org_id FROM password_link WHERE user_id = ?1", 2), 1, "sent by an owner of organization 1");
    assert_eq!(count(&app, "SELECT org_id FROM invitation WHERE user_id = ?1", 3), 1);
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
