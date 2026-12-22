//! More than one organization on an instance (TEAM-186). Its administrator founds one for somebody
//! else to run, also while nobody may register: they become its owner, invite the real one as any
//! owner does, and leave. An ordinary member founds one of their own while the instance is open.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::resend::Resend;
use common::Client;
use hub_app::config::DEFAULT_ORG_QUOTA_BYTES;
use hub_app::services::org_deletion;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An instance set up by its administrator, whose address nobody has confirmed, in the browser at
/// 203.0.113.86; with registration as given and e-mail set up when `mail`.
struct Scene {
    app: App,
    admin: Client,
    resend: Arc<Resend>,
}

async fn scene(registration: bool, mail: bool) -> Scene {
    let directory = std::env::temp_dir().join(format!("team-hub-another-org-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let (resend, url) = Resend::start();
    let config = Config {
        resend_url: url,
        base_url: "https://hub.example/".to_string(),
        client_ip_header: Some("x-real-ip".to_string()),
        registration,
        ..Config::for_tests(directory)
    };
    let app = App::new(config, modules()).unwrap();
    let mut admin = Client::new(build_router(app.clone()));
    admin.headers.push(("x-real-ip".to_string(), "203.0.113.86".to_string()));
    admin.setup(false).await;

    if mail {
        admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    }

    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE email_proven = 0"), 1);

    Scene { app, admin, resend }
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).expect("a count")
}

async fn found(client: &mut Client, name: &str) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/orgs", Some(json!({ "name": name }))).await
}

/// The kinds of the entries in the audit log the caller reads, the oldest first, with who acted.
async fn log(client: &mut Client) -> Vec<(String, String)> {
    let page = client.get("/api/org/audit").await;
    let entries = page["entries"].as_array().expect("entries").iter().rev();

    entries.map(|entry| (entry["kind"].as_str().unwrap().to_string(), entry["actorName"].as_str().unwrap_or("").to_string())).collect()
}

fn token_of(link: &str) -> String {
    link.split("/invite#").nth(1).unwrap_or_else(|| panic!("a link: {link}")).lines().next().unwrap().to_string()
}

/// Whatever the instance is set to, the administrator founds as many as they need, though their own
/// address is not confirmed, and none of them is the one their account may found.
#[tokio::test(flavor = "multi_thread")]
async fn the_administrator_founds_organizations_whether_registration_is_open_or_closed() {
    for (registration, mail) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut s = scene(registration, mail).await;
        assert_eq!(s.admin.get("/api/bootstrap").await["newOrgQuotaBytes"], DEFAULT_ORG_QUOTA_BYTES);
        let logged = count(&s.app, "SELECT count(*) FROM org_audit WHERE org_id = 1");

        // One more than a stranger founds from one address in a day.
        for (number, name) in (2..).zip(["Marketing", "Sales", "Support", "Research"]) {
            let (status, founded) = found(&mut s.admin, name).await;
            assert_eq!((status, founded["organization"]["id"].as_i64()), (StatusCode::OK, Some(number)), "{registration} {mail}: {founded}");

            // The session acts in it, as its owner; it is empty, and named as the first entry of its log.
            let boot = s.admin.get("/api/bootstrap").await;
            assert_eq!((&boot["org"]["name"], &boot["user"]["orgRole"], &boot["projects"]), (&json!(name), &json!("owner"), &json!([])), "{boot}");
            assert_eq!(boot["newOrgQuotaBytes"], DEFAULT_ORG_QUOTA_BYTES, "and they may found another");
            assert_eq!(log(&mut s.admin).await, [("org.founded".to_string(), "Bartek Admin".to_string())]);
            let storage = s.admin.get("/api/org/storage").await;
            assert_eq!((&storage["quotaBytes"], &storage["customQuota"]), (&json!(DEFAULT_ORG_QUOTA_BYTES), &json!(false)));
        }

        assert_eq!(count(&s.app, "SELECT count(*) FROM organization WHERE founded_by IS NOT NULL"), 0);
        assert_eq!(count(&s.app, "SELECT count(*) FROM org_audit WHERE org_id = 1"), logged, "nothing is written to another organization's log");

        // With registration closed the instance is still closed to everybody else.
        let stranger = json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough" });
        let status = Client::new(s.admin.router.clone()).refused(Method::POST, "/api/register", Some(stranger)).await;
        assert_eq!(status, if registration { StatusCode::OK } else { StatusCode::FORBIDDEN });
    }
}

/// What the administrator founds is counted neither against strangers from the same address nor as
/// the one organization of their account, once it is an ordinary one.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_administrator_founds_uses_up_nothing_of_anybodys() {
    let mut s = scene(true, false).await;
    let (_, second_id) = s.admin.member("Second Admin", "second@example.com").await;
    s.admin.patch(&format!("/api/users/{second_id}"), json!({ "role": "admin" })).await;
    for name in ["One", "Two", "Three", "Four"] {
        assert_eq!(found(&mut s.admin, name).await.0, StatusCode::OK);
    }

    let mut nina = Client::new(s.admin.router.clone());
    nina.headers.push(("x-real-ip".to_string(), "203.0.113.86".to_string()));
    nina.post("/api/register", json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough" })).await;
    assert_eq!(found(&mut nina, "NewCo").await.0, StatusCode::OK);

    let admin_id = s.admin.get("/api/bootstrap").await["user"]["id"].clone();
    s.admin.patch(&format!("/api/users/{admin_id}"), json!({ "role": "member" })).await;
    assert_eq!(found(&mut s.admin, "My own").await.0, StatusCode::OK, "an ordinary member now, who has founded none");
    assert_eq!(found(&mut s.admin, "My second").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn an_api_token_of_the_administrator_founds_nothing() {
    for registration in [false, true] {
        let mut s = scene(registration, false).await;
        let mut script = Client::new(s.admin.router.clone());
        script.bearer = Some(s.admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string());

        let (status, answer) = found(&mut script, "Scripted").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert!(answer["error"]["message"].as_str().unwrap().contains("not with an API token"), "{answer}");
        assert_eq!(count(&s.app, "SELECT count(*) FROM organization"), 1);
    }
}

/// With e-mail the real owner is mailed an invitation. Until they are in, the administrator is the
/// last owner and stays; then they leave, and nothing of the organization is theirs any more.
#[tokio::test(flavor = "multi_thread")]
async fn the_administrator_hands_an_organization_to_an_owner_they_mail_and_leaves() {
    let mut s = scene(false, true).await;
    assert_eq!(found(&mut s.admin, "Marketing").await.0, StatusCode::OK);
    let invitation = s.admin.post("/api/invitations", json!({ "name": "Olga Owner", "email": "olga@company.dev", "orgRole": "owner", "language": "en" })).await;
    assert!(invitation.get("link").is_none(), "the letter carries it: {invitation}");
    let (status, answer) = s.admin.send(Method::POST, "/api/org/leave", Some(json!({}))).await;
    assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("This is the last owner of the organization")));

    let mail = s.resend.last();
    assert_eq!(mail["to"], json!(["olga@company.dev"]));
    let mut olga = Client::new(s.admin.router.clone());
    olga.post("/api/invitations/accept", json!({ "token": token_of(mail["text"].as_str().unwrap()), "password": "long enough" })).await;
    s.admin.post("/api/org/leave", json!({})).await;

    let boot = s.admin.get("/api/bootstrap").await;
    assert_eq!((&boot["org"]["id"], boot["orgs"].as_array().unwrap().len()), (&json!(1), 1), "{boot}");
    assert_eq!(s.admin.refused(Method::POST, "/api/session/org", Some(json!({ "orgId": 2 }))).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 2"), 1);
    let boot = olga.get("/api/bootstrap").await;
    assert_eq!((&boot["org"]["name"], &boot["user"]["orgRole"]), (&json!("Marketing"), &json!("owner")));
    assert!(boot.get("newOrgQuotaBytes").is_none(), "registration is closed, so she founds none: {boot}");
    let entry = |kind: &str, actor: &str| (kind.to_string(), actor.to_string());
    assert_eq!(
        log(&mut olga).await,
        [
            entry("org.founded", "Bartek Admin"),
            entry("invitation.sent", "Bartek Admin"),
            entry("invitation.accepted", "Olga Owner"),
            entry("member.left", "Bartek Admin"),
        ]
    );
}

/// Without e-mail the administrator is handed the link, for a colleague of the first organization as
/// for anybody. She answers it with her own session, and keeps her place in the first one.
#[tokio::test(flavor = "multi_thread")]
async fn without_mail_a_colleague_takes_an_organization_over_through_a_link() {
    let mut s = scene(false, false).await;
    let (mut anna, _) = s.admin.member("Anna Colleague", "anna@company.dev").await;
    assert_eq!(found(&mut s.admin, "Marketing").await.0, StatusCode::OK);
    let invitation = s.admin.post("/api/invitations", json!({ "name": "Anna", "email": "anna@company.dev", "orgRole": "owner" })).await;
    assert_eq!(s.admin.refused(Method::POST, "/api/org/leave", Some(json!({}))).await, StatusCode::CONFLICT);

    anna.post("/api/invitations/accept", json!({ "token": token_of(invitation["link"].as_str().unwrap()) })).await;
    s.admin.post("/api/org/leave", json!({})).await;

    let boot = anna.get("/api/bootstrap").await;
    assert_eq!((&boot["org"]["name"], &boot["user"]["orgRole"], boot["orgs"].as_array().unwrap().len()), (&json!("Marketing"), &json!("owner"), 2), "{boot}");
    assert_eq!(s.admin.get("/api/bootstrap").await["org"]["id"], 1);
    assert_eq!(log(&mut anna).await.last().unwrap().0, "member.left");
}

/// Whether the link of an invitation still opens.
async fn opens(router: &axum::Router, link: &Value) -> bool {
    let body = json!({ "token": token_of(link.as_str().expect("a link to hand over")) });

    Client::new(router.clone()).send(Method::POST, "/api/invitations/offer", Some(body)).await.0 == StatusCode::OK
}

/// The links the administrator was handed do not let them back in: those nobody has used go when they
/// leave, whoever the address belongs to, and the owners read it. What a letter carried stays, and so
/// do another owner's links and those into the administrator's other organization.
#[tokio::test(flavor = "multi_thread")]
async fn the_links_the_administrator_kept_stop_working_when_they_leave() {
    let mut s = scene(false, false).await;
    let router = s.admin.router.clone();
    let (mut anna, _) = s.admin.member("Anna Colleague", "anna@company.dev").await;
    let (_, bob_id) = s.admin.member("Bob Colleague", "bob@company.dev").await;
    let invite = |name: &str, email: &str| json!({ "name": name, "email": email, "orgRole": "owner" });
    let elsewhere = s.admin.post("/api/invitations", invite("Eve", "eve@company.dev")).await["link"].clone();

    assert_eq!(found(&mut s.admin, "Marketing").await.0, StatusCode::OK);
    let taken = s.admin.post("/api/invitations", invite("Anna", "anna@company.dev")).await["link"].clone();
    let spare = s.admin.post("/api/invitations", invite("Spare", "spare@company.dev")).await["link"].clone();
    let known = s.admin.post("/api/invitations", invite("Bob", "bob@company.dev")).await["link"].clone();
    let mailed = s.admin.post("/api/invitations", invite("Mailed", "mailed@company.dev")).await["link"].clone();
    s.app.db.write(|tx| Ok(tx.execute("UPDATE invitation SET mailed = 1 WHERE email = 'mailed@company.dev'", [])?)).unwrap();
    anna.post("/api/invitations/accept", json!({ "token": token_of(taken.as_str().unwrap()) })).await;
    let annas = anna.post("/api/invitations", invite("Carl", "carl@company.dev")).await["link"].clone();
    assert!(opens(&router, &spare).await && opens(&router, &known).await);

    s.admin.post("/api/org/leave", json!({})).await;

    for link in [&spare, &known] {
        assert!(!opens(&router, link).await);
        let body = json!({ "token": token_of(link.as_str().unwrap()), "password": "back again" });
        assert_eq!(Client::new(router.clone()).refused(Method::POST, "/api/invitations/accept", Some(body)).await, StatusCode::NOT_FOUND);
    }
    for link in [&mailed, &annas, &elsewhere] {
        assert!(opens(&router, link).await);
    }
    assert_eq!(count(&s.app, "SELECT count(*) FROM user WHERE email = 'spare@company.dev'"), 0, "the address is free again");
    assert_eq!(count(&s.app, &format!("SELECT count(*) FROM org_member WHERE user_id = {bob_id}")), 1, "Bob keeps what he has");
    assert_eq!(anna.get("/api/invitations").await.as_array().unwrap().len(), 2, "the letter's and Anna's own");
    let entry = |kind: &str| (kind.to_string(), "Bartek Admin".to_string());
    let log = log(&mut anna).await;
    assert_eq!(log[log.len() - 3..], [entry("invitation.withdrawn"), entry("invitation.withdrawn"), entry("member.left")]);
}

/// The same for an owner another one removes, deactivates or makes a member.
#[tokio::test(flavor = "multi_thread")]
async fn the_links_of_somebody_who_owns_the_organization_no_longer_stop_working() {
    let mut s = scene(false, false).await;
    let router = s.admin.router.clone();
    let ways = [
        ("olga@company.dev", Method::DELETE, "/membership", None),
        ("otto@company.dev", Method::PATCH, "", Some(json!({ "active": false }))),
        ("ola@company.dev", Method::PATCH, "", Some(json!({ "orgRole": "member" }))),
    ];

    for (withdrawn, (email, method, path, body)) in (1..).zip(ways) {
        let (mut owner, id) = s.admin.member("Former Owner", email).await;
        s.admin.patch(&format!("/api/users/{id}"), json!({ "orgRole": "owner" })).await;
        let kept = owner.post("/api/invitations", json!({ "name": "Spare", "email": "spare@company.dev", "orgRole": "owner" })).await["link"].clone();
        // Saved as it is, they own it still.
        s.admin.patch(&format!("/api/users/{id}"), json!({ "orgRole": "owner", "active": true })).await;
        assert!(opens(&router, &kept).await, "{email}");

        let (status, answer) = s.admin.send(method, &format!("/api/users/{id}{path}"), body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(!opens(&router, &kept).await, "{email}");
        assert_eq!(s.admin.get("/api/invitations").await, json!([]), "{email}");
        assert_eq!(count(&s.app, "SELECT count(*) FROM org_audit WHERE kind = 'invitation.withdrawn'"), withdrawn, "{email}");
    }
}

/// An owner whose account the administrator suspends does not come back through a link they kept, under a
/// new account or under another they have. Restored, they own the organization still, and the link works.
#[tokio::test(flavor = "multi_thread")]
async fn the_links_of_a_suspended_owner_let_nobody_in_until_they_are_restored() {
    let mut s = scene(false, false).await;
    let router = s.admin.router.clone();
    let (mut olga, olga_id) = s.admin.member("Olga", "olga@company.dev").await;
    s.admin.patch(&format!("/api/users/{olga_id}"), json!({ "orgRole": "owner" })).await;
    // Another account of hers, in an organization of its own, with an address it has proven.
    assert_eq!(found(&mut s.admin, "Marketing").await.0, StatusCode::OK);
    let (mut other, other_id) = s.admin.member("Other Olga", "other@company.dev").await;
    s.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [other_id])?)).unwrap();
    let kept = olga.post("/api/invitations", json!({ "name": "Spare", "email": "spare@company.dev", "orgRole": "owner" })).await["link"].clone();
    let to_other = olga.post("/api/invitations", json!({ "name": "Other", "email": "other@company.dev", "orgRole": "owner" })).await["link"].clone();
    assert!(opens(&router, &kept).await && opens(&router, &to_other).await);
    assert_eq!(other.get("/api/me/invitations").await.as_array().unwrap().len(), 1);

    s.admin.post("/api/admin/accounts/suspend", json!({ "email": "olga@company.dev", "reason": "Spam" })).await;
    assert!(!opens(&router, &kept).await && !opens(&router, &to_other).await);
    let answer = json!({ "token": token_of(kept.as_str().unwrap()), "password": "long enough" });
    let accept = "/api/invitations/accept";
    assert_eq!(Client::new(router.clone()).send(Method::POST, accept, Some(answer.clone())).await.0, StatusCode::NOT_FOUND);
    assert_eq!(other.send(Method::POST, accept, Some(json!({ "token": token_of(to_other.as_str().unwrap()) }))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(other.get("/api/me/invitations").await, json!([]));
    assert_eq!(other.send(Method::POST, "/api/me/invitations/1/accept", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(count(&s.app, "SELECT count(*) FROM org_member WHERE org_id = 1 AND role = 'owner'"), 2, "the administrator and Olga");

    s.admin.post(&format!("/api/admin/accounts/{olga_id}/restore"), json!({})).await;
    assert_eq!(other.get("/api/me/invitations").await.as_array().unwrap().len(), 1);
    assert_eq!(Client::new(router).send(Method::POST, accept, Some(answer)).await.0, StatusCode::OK);
}

/// While the instance is open a member of somebody's organization founds one of their own, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_founds_one_of_their_own_while_registration_is_open() {
    let mut s = scene(true, true).await;
    s.admin.put("/api/admin/limits", json!({ "orgQuotaBytes": 2_147_483_648_i64 })).await;
    let (mut anna, anna_id) = s.admin.member("Anna", "anna@company.dev").await;
    assert_eq!(anna.get("/api/bootstrap").await["newOrgQuotaBytes"], 2_147_483_648_i64, "the instance's default, as it is now");

    // Her address was typed by an owner: she confirms it first, as a newcomer does.
    let (status, answer) = found(&mut anna, "AnnaCo").await;
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("address_unconfirmed")), "{answer}");
    s.app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [anna_id])?)).unwrap();
    let (status, founded) = found(&mut anna, "AnnaCo").await;
    assert_eq!(status, StatusCode::OK, "{founded}");
    assert_eq!(count(&s.app, "SELECT founded_by FROM organization WHERE id = 2"), anna_id);

    let boot = anna.get("/api/bootstrap").await;
    assert_eq!((&boot["org"]["name"], boot["orgs"].as_array().unwrap().len()), (&json!("AnnaCo"), 2));
    assert!(boot.get("newOrgQuotaBytes").is_none(), "an account founds one: {boot}");
    assert_eq!(found(&mut anna, "Second").await.0, StatusCode::CONFLICT);
    assert_eq!(log(&mut anna).await, [("org.founded".to_string(), "Anna".to_string())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_the_administrator_founds_never_gets_the_number_of_a_deleted_one() {
    let mut s = scene(false, false).await;
    assert_eq!(found(&mut s.admin, "Marketing").await.1["organization"]["id"], 2);
    s.admin.post("/api/org/deletion", json!({ "confirm": "Marketing" })).await;
    org_deletion::run_due(&s.app, Utc::now() + Duration::days(8)).unwrap();
    assert_eq!(count(&s.app, "SELECT count(*) FROM organization"), 1);

    s.admin.get("/api/bootstrap").await;
    assert_eq!(found(&mut s.admin, "Marketing").await.1["organization"]["id"], 3);
}
