//! A person's own keys and their GitHub account are theirs in every organization they are in, so what a
//! session let in by one organization's identity provider (TEAM-220, `AuthUser::confined`) saved of them
//! goes when the person joins another one, whichever way they come in. Nothing makes such a session
//! yet, so the tests put it in the database.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::github::{parameter, Hub};
use common::identity::let_in;
use common::{join_org, other_org, Client};
use hub_app::db::{query_all, Db};
use hub_app::schema::MIGRATIONS;
use hub_app::services::limits::answer_registration;
use hub_app::services::orgs::{add_member, OrgRole};
use hub_app::{Actor, App, Config};
use hub_server::modules;
use serde_json::{json, Value};

const KEY: &str = "/api/me/keys/anthropic_api_key";
const KEYS_GONE: &str =
    "The keys you saved while signed in through another organization were removed when you joined this one; save them again in Settings → My keys";
const LINK_GONE: &str =
    "The GitHub account you linked while signed in through another organization was unlinked when you joined this one; link it again in Settings → Profile";

/// Somebody in organization 1 alone: `own` came in with their password, `inside` is them too, let in by
/// the organization's identity provider.
struct Person {
    id: i64,
    own: Client,
    inside: Client,
}

async fn person(hub: &mut Hub, name: &str) -> Person {
    let (own, id) = hub.admin.member(name, &format!("{name}@one.example")).await;
    let inside = let_in(&hub.app, &own.router, 1, id).await;

    Person { id, own, inside }
}

/// Saves a model key and links a GitHub account in `session`, which is `id`'s.
async fn save(hub: &Hub, session: &mut Client, id: i64) {
    session.put(KEY, json!({ "value": format!("sk-ant-{id}") })).await;
    let account = json!({ "id": 1000 + id, "login": format!("person-{id}") });
    assert_eq!(Hub::link_with(&hub.github, session, account).await, "/settings/profile?github=linked");
}

/// Organization 2 beside organization 1, with Olga as its owner.
async fn two_organizations() -> (Hub, Client) {
    let mut hub = Hub::start().await;
    hub.register().await;
    let (olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;

    (hub, olga)
}

fn exec(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

/// How many of the person's own secrets, links and logins there are: a model key, the token of the linked
/// account, the link, and the login their profile shows.
fn saved(app: &App, id: i64) -> [i64; 4] {
    app.read(|connection| {
        let count = |sql: &str| Ok::<i64, hub_app::ApiError>(connection.query_row(sql, [id], |row| row.get(0))?);

        Ok([
            count("SELECT count(*) FROM secret WHERE name = 'user:' || ?1 || ':anthropic_api_key'")?,
            count("SELECT count(*) FROM secret WHERE name = 'user:' || ?1 || ':github.user_token'")?,
            count("SELECT count(*) FROM gh_user_link WHERE user_id = ?1")?,
            count("SELECT count(*) FROM user WHERE id = ?1 AND github_login IS NOT NULL")?,
        ])
    })
    .unwrap()
}

/// What the person was told about their keys and their link, and in which organization.
fn told(app: &App, id: i64) -> Vec<(i64, String)> {
    let sql = "SELECT org_id, text FROM notification WHERE user_id = ?1 AND kind IN ('personal_key', 'github_link') ORDER BY id";

    app.read(|connection| query_all(connection, sql, [id], |row| Ok((row.get(0)?, row.get(1)?)))).unwrap()
}

/// `id` joins organization `org_id` through what every way in passes.
fn join(app: &App, org_id: i64, id: i64) {
    app.write(Actor::default(), |tx| add_member(tx, org_id, id, OrgRole::Member)).expect("a membership");
}

fn invite(app: &App, id: i64, email: &str) {
    let sql = "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, sent_at, expires_at, mailed)
               VALUES (2, ?1, ?2, ?3, 'Somebody', 'member', '2026-01-01', '2999-01-01', 1)";

    exec(app, sql, (id, hub_app::auth::digest(&format!("link-{id}")), email));
}

#[tokio::test(flavor = "multi_thread")]
async fn whichever_way_the_person_joins_what_a_confined_session_saved_is_gone() {
    let (mut hub, mut olga) = two_organizations().await;
    let mut people = Vec::new();

    for name in ["ida", "lea", "rita", "fay"] {
        let mut person = person(&mut hub, name).await;
        save(&hub, &mut person.inside, person.id).await;
        assert_eq!(saved(&hub.app, person.id), [1, 1, 1, 1], "{name}");
        exec(&hub.app, "UPDATE user SET email_proven = 1 WHERE id = ?1", [person.id]);
        people.push(person);
    }

    let app = hub.app.clone();
    let [ida, lea, rita, fay] = &mut people[..] else { panic!("four people") };

    invite(&app, ida.id, "ida@one.example");
    ida.own.post("/api/me/invitations/2/accept", json!({})).await;

    invite(&app, lea.id, "lea@one.example");
    lea.own.post("/api/invitations/accept", json!({ "token": format!("link-{}", lea.id) })).await;

    rita.own.post("/api/org/join", json!({ "code": "other" })).await;
    let request = olga.get("/api/org/join-requests").await[0]["id"].clone();
    assert_eq!(saved(&app, rita.id), [1, 1, 1, 1], "asking is not joining");
    olga.post(&format!("/api/org/join-requests/{request}/approve"), json!({})).await;

    app.db.write(|tx| answer_registration(tx, &app.config, true)).unwrap();
    let founded = fay.own.post("/api/orgs", json!({ "name": "Fay's" })).await["organization"]["id"].as_i64().expect("a new organization");

    for (person, org_id, way) in [(ida, 2, "an invitation"), (lea, 2, "an invitation's link"), (rita, 2, "a request"), (fay, founded, "founding one")] {
        assert_eq!(saved(&app, person.id), [0, 0, 0, 0], "{way}");
        assert_eq!(told(&app, person.id), [(org_id, KEYS_GONE.to_string()), (org_id, LINK_GONE.to_string())], "{way}");

        // They read it there, and save it again for good.
        person.own.post("/api/session/org", json!({ "orgId": org_id })).await;
        let listed = person.own.get("/api/notifications").await;
        assert!(listed.as_array().unwrap().iter().any(|item| item["text"] == KEYS_GONE), "{way}: {listed}");
        save(&hub, &mut person.own, person.id).await;
        assert_eq!(saved(&app, person.id), [1, 1, 1, 1], "{way}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_person_saved_after_signing_in_with_a_password_goes_with_them() {
    let (mut hub, _olga) = two_organizations().await;
    let app = hub.app.clone();

    // Never touched by the provider's session, and saved again after it had been.
    let mut own = person(&mut hub, "own").await;
    save(&hub, &mut own.own, own.id).await;
    let mut again = person(&mut hub, "again").await;
    save(&hub, &mut again.inside, again.id).await;
    save(&hub, &mut again.own, again.id).await;

    for person in [&own, &again] {
        join(&app, 2, person.id);
        assert_eq!(saved(&app, person.id), [1, 1, 1, 1]);
        assert_eq!(told(&app, person.id), []);
    }

    // The other way round, the provider's session had the last word.
    let mut over = person(&mut hub, "over").await;
    save(&hub, &mut over.own, over.id).await;
    save(&hub, &mut over.inside, over.id).await;
    join(&app, 2, over.id);
    assert_eq!(saved(&app, over.id), [0, 0, 0, 0]);

    // One of the two alone: only of that one is there word.
    let mut half = person(&mut hub, "half").await;
    save(&hub, &mut half.own, half.id).await;
    half.inside.put(KEY, json!({ "value": "sk-ant-planted" })).await;
    join(&app, 2, half.id);
    assert_eq!(saved(&app, half.id), [0, 1, 1, 1]);
    assert_eq!(told(&app, half.id), [(2, KEYS_GONE.to_string())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_the_organization_whose_provider_let_them_in_it_stays() {
    let (mut hub, _olga) = two_organizations().await;
    let app = hub.app.clone();
    let mut mia = person(&mut hub, "mia").await;
    save(&hub, &mut mia.inside, mia.id).await;

    // Removed from it, and back again.
    hub.admin.delete(&format!("/api/users/{}/membership", mia.id)).await;
    assert_eq!(app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM org_member WHERE user_id = ?1", [mia.id], |row| row.get::<_, i64>(0))?)).unwrap(), 0);
    join(&app, 1, mia.id);
    assert_eq!(saved(&app, mia.id), [1, 1, 1, 1]);
    assert_eq!(told(&app, mia.id), []);
}

/// Renewing the token of a linked account is nobody's doing: the link is still the one the provider's
/// session made.
#[tokio::test(flavor = "multi_thread")]
async fn a_renewed_token_does_not_make_the_link_the_persons_own() {
    let (mut hub, _olga) = two_organizations().await;
    let app = hub.app.clone();
    let mut mia = person(&mut hub, "mia").await;
    hub.github.state().user_token_seconds = Some(5 * 60);
    save(&hub, &mut mia.inside, mia.id).await;

    let (id, renewing) = (mia.id, app.clone());
    let renewed = renewing.run(move |app| app.user_token(id)).await.unwrap().expect("a token");
    assert_eq!(renewed.token, "ghu_renewed_1");
    join(&app, 2, mia.id);
    assert_eq!(saved(&app, mia.id), [0, 0, 0, 0]);
}

/// The person joins another organization while GitHub is asked who they are: the link that comes back would be
/// made past the removal.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_under_way_while_the_person_joins_is_not_made() {
    let (mut hub, _olga) = two_organizations().await;
    let app = hub.app.clone();
    let mia = person(&mut hub, "mia").await;
    let mut inside = mia.inside;
    let url = inside.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
    let back = format!("/hooks/github/app/authorized?code=user-code&state={}", parameter(&url, "state").unwrap());

    // GitHub answers nothing while its state is held.
    let github = hub.github.clone();
    let held = github.state();
    let returning = tokio::spawn(async move { inside.visit(&back).await });
    let trips = || app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM gh_oauth_state", [], |row| row.get::<_, i64>(0))?)).unwrap();

    for _ in 0..500 {
        if trips() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(trips(), 0, "the way back was let through before the person joined");
    join_org(&app, 2, mia.id);
    drop(held);

    let landed = returning.await.unwrap().1.expect("a redirect");
    assert!(landed.starts_with("/settings/profile?error=You%20signed%20in%20through%20your%20organization"), "{landed}");
    assert_eq!(saved(&app, mia.id), [0, 0, 0, 0]);
}

/// Keys and links from before the mark are the person's own, whoever saved them.
#[test]
fn a_database_from_before_the_mark_keeps_its_keys_and_links() {
    let directory = std::env::temp_dir().join(format!("team-hub-sso-joining-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let config = Config::for_tests(directory);
    std::fs::create_dir_all(&config.data_dir).unwrap();
    {
        let old = Db::open(&config.database_path()).unwrap();
        let before = |migrations: &'static [&'static str]| {
            let marked = migrations.iter().position(|sql| sql.contains("ADD COLUMN confined_to")).expect("the mark");

            &migrations[..marked]
        };
        let github = modules().into_iter().find(|module| module.meta().id == "github").expect("the github module");
        old.migrate("core", before(MIGRATIONS)).unwrap();
        old.migrate("github", before(github.migrations())).unwrap();
        old.write(|tx| {
            tx.execute_batch(
                "INSERT INTO user (id, email, name, password_hash, role, color, created_at, github_login) VALUES (1, 'mia@one.example', 'Mia', 'x', 'admin', '#fff', '2026-01-01', 'mia');
                 INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other', '2026-01-01');
                 INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (1, 1, 'owner', 1, '2026-01-01');
                 INSERT INTO secret (name, nonce, sealed, hint, updated_at) VALUES
                     ('user:1:anthropic_api_key', x'00', x'00', '0001', '2026-01-01'), ('user:1:github.user_token', x'00', x'00', '0001', '2026-01-01');
                 INSERT INTO gh_user_link (user_id, github_user_id, login, linked_at) VALUES (1, 7, 'mia', '2026-01-01');",
            )?;
            Ok(())
        })
        .unwrap();
    }

    let app = App::new(config, modules()).expect("the new version starts on the old database");
    join(&app, 2, 1);
    assert_eq!(saved(&app, 1), [1, 1, 1, 1]);
    assert_eq!(told(&app, 1), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_joining_that_is_refused_removes_nothing() {
    let (mut hub, _olga) = two_organizations().await;
    let mut mia = person(&mut hub, "mia").await;
    save(&hub, &mut mia.inside, mia.id).await;
    exec(&hub.app, "INSERT INTO org_setting (org_id, key, value) VALUES (2, 'operator:people', '1')", []);
    invite(&hub.app, mia.id, "mia@one.example");
    exec(&hub.app, "UPDATE user SET email_proven = 1 WHERE id = ?1", [mia.id]);

    let (status, answer): (StatusCode, Value) = mia.own.send(Method::POST, "/api/me/invitations/2/accept", Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(saved(&hub.app, mia.id), [1, 1, 1, 1]);
}
