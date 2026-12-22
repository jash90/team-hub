//! A person links their own GitHub account through the instance's GitHub App: GitHub confirms
//! the login, which becomes theirs, and their user token is kept for work done in their name.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::github::{parameter, Hub};
use common::Client;
use hub_app::services::users::{create_user, NewUser};
use hub_app::{App, Config, Module, ModuleMeta, UserToken};
use hub_core::Role;
use hub_mod_github::GithubModule;
use serde_json::{json, Value};

/// An instance with its GitHub App registered.
async fn registered() -> Hub {
    let mut hub = Hub::start().await;
    hub.register().await;

    hub
}

/// Where the person lands when GitHub sends them back with `state`.
async fn back_with(client: &mut Client, state: &str) -> String {
    client.visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await.1.unwrap()
}

async fn started(client: &mut Client) -> String {
    let url = client.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();

    parameter(&url, "state").unwrap()
}

async fn login_of(admin: &mut Client, user_id: i64) -> Value {
    let users = admin.get("/api/users").await;

    users.as_array().unwrap().iter().find(|user| user["id"] == user_id).unwrap()["githubLogin"].clone()
}

async fn token(app: &App, user_id: i64) -> Option<UserToken> {
    app.run(move |app| app.user_token(user_id)).await.unwrap()
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// Lets the stored token have one minute left.
fn nearly_expired(app: &App, user_id: i64) {
    let soon = (chrono::Utc::now() + chrono::Duration::minutes(1)).to_rfc3339();
    app.db.write(|tx| Ok(tx.execute("UPDATE gh_user_link SET expires_at = ?1 WHERE user_id = ?2", (soon, user_id))?)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_links_their_github_account_and_github_confirms_the_login() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(mia.get("/api/m/github/me/link").await, json!({ "linked": false, "login": null, "appReady": false }));
    assert_eq!(mia.refused(Method::POST, "/api/m/github/me/link", Some(json!({}))).await, StatusCode::CONFLICT, "no app to link through");

    hub.register().await;
    assert_eq!(mia.get("/api/m/github/me/link").await["appReady"], true);
    assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");

    assert_eq!(mia.get("/api/m/github/me/link").await, json!({ "linked": true, "login": "octocat", "appReady": true }));
    assert_eq!(login_of(&mut hub.admin, mia_id).await, "octocat");
    assert_eq!(token(&hub.app, mia_id).await, Some(UserToken { token: "ghu_user".to_string(), expires_at: None, login: "octocat".to_string() }));
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%' AND sealed LIKE '%ghu_user%'"), 0, "kept encrypted");

    // An API token is not enough to put a GitHub account in somebody's name, or to take it away.
    let token = mia.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut runner = Client::new(mia.router.clone());
    runner.bearer = Some(token);
    assert_eq!(runner.refused(Method::POST, "/api/m/github/me/link", Some(json!({}))).await, StatusCode::FORBIDDEN);
    assert_eq!(runner.refused(Method::DELETE, "/api/m/github/me/link", None).await, StatusCode::FORBIDDEN);
    assert_eq!(login_of(&mut hub.admin, mia_id).await, "octocat");
}

#[tokio::test(flavor = "multi_thread")]
async fn linking_never_makes_or_claims_an_installation() {
    let mut hub = registered().await;
    // The administrator's GitHub account reaches an installation; linking still claims nothing.
    hub.github.state().user_installations.push(5);

    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    assert!(hub.installations().await.is_empty());
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_installation"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_unfinished_installation"), 0);

    // A link's state taken to the installation's setup does not stand in for one.
    let state = started(&mut hub.admin).await;
    let (_, location) = hub.admin.visit(&format!("/hooks/github/app/setup?installation_id=5&setup_action=install&state={state}")).await;
    let next = parameter(&location.unwrap(), "state").unwrap();
    assert_ne!(next, state);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_installation"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_counts_only_for_whoever_started_it_and_only_within_the_hour() {
    let mut hub = registered().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    let (mut anna, anna_id) = hub.admin.member("Anna Nowak", "anna@example.com").await;

    // A state nobody handed out is no link: it is taken for an installation, which a member cannot claim.
    assert!(back_with(&mut mia, "made-up").await.starts_with("/settings/github?error="));

    // Mia's state in Anna's browser links nobody, and does not use it up for Mia.
    let state = started(&mut mia).await;
    assert!(back_with(&mut anna, &state).await.starts_with("/settings/profile?error="));
    assert_eq!(login_of(&mut hub.admin, anna_id).await, Value::Null);
    let (_, signed_out) = Client::new(mia.router.clone()).visit(&format!("/hooks/github/app/authorized?code=user-code&state={state}")).await;
    assert!(signed_out.unwrap().starts_with("/settings/profile?error="), "a state is somebody's");
    assert_eq!(back_with(&mut mia, &state).await, "/settings/profile?github=linked");
    assert_eq!(login_of(&mut hub.admin, mia_id).await, "octocat");

    // Used once.
    assert!(back_with(&mut mia, &state).await.starts_with("/settings/github?error="));

    // Over an hour old.
    hub.github.state().account = json!({ "id": 2, "login": "anna-gh" });
    let state = started(&mut anna).await;
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE gh_oauth_state SET created_at = '2026-01-01T00:00:00.000Z' WHERE state = ?1", [&state])?)).unwrap();
    assert!(back_with(&mut anna, &state).await.starts_with("/settings/profile?error="));
    assert_eq!(login_of(&mut hub.admin, anna_id).await, Value::Null);
    assert_eq!(token(&hub.app, anna_id).await, None);

    // Declined on GitHub.
    let state = started(&mut anna).await;
    let (_, declined) = anna.visit(&format!("/hooks/github/app/authorized?error=access_denied&state={state}")).await;
    assert!(declined.unwrap().starts_with("/settings/profile?error="));
    assert_eq!(login_of(&mut hub.admin, anna_id).await, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_account_is_linked_to_one_person_on_the_instance() {
    let mut hub = registered().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    let (mut anna, anna_id) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");

    let refused = hub.link(&mut anna).await;
    assert!(refused.starts_with("/settings/profile?error=Another%20person%20on%20this%20instance%20has%20linked"), "{refused}");
    // Another account under the same login, as GitHub gives a login free again after a rename.
    hub.github.state().account = json!({ "id": 99, "login": "OctoCat" });
    assert!(hub.link(&mut anna).await.starts_with("/settings/profile?error=Another%20person"));
    assert_eq!(login_of(&mut hub.admin, anna_id).await, Value::Null);
    assert_eq!(token(&hub.app, anna_id).await, None);

    // Once Mia unlinks, the account is free.
    mia.delete("/api/m/github/me/link").await;
    assert_eq!(hub.link(&mut anna).await, "/settings/profile?github=linked");
    assert_eq!(login_of(&mut hub.admin, anna_id).await, "OctoCat");
    assert_eq!(login_of(&mut hub.admin, mia_id).await, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn unlinking_forgets_the_login_and_the_token() {
    let mut hub = registered().await;
    hub.github.state().user_token_seconds = Some(28800);
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    hub.link(&mut mia).await;
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%:github.%'"), 2, "the token and the refresh token");

    assert_eq!(mia.delete("/api/m/github/me/link").await, json!({ "linked": false, "login": null, "appReady": true }));
    assert_eq!(login_of(&mut hub.admin, mia_id).await, Value::Null);
    assert_eq!(token(&hub.app, mia_id).await, None);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%:github.%'"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_user_link"), 0);
    assert_eq!(hub.github.state().revoked_grants, ["ghu_user"], "and the grant is taken back on GitHub");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_ends_when_its_grant_is_revoked_on_github_or_the_app_is_removed() {
    let mut hub = registered().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    hub.link(&mut mia).await;

    // GitHub says a person took back what they granted the app: whoever linked that account.
    let revoked = |id: i64| json!({ "action": "revoked", "sender": { "id": id, "login": "someone" } });
    assert_eq!(hub.event("github_app_authorization", revoked(1)).await, "ignored: nobody linked this GitHub account");
    assert!(token(&hub.app, mia_id).await.is_some());
    assert!(hub.event("github_app_authorization", revoked(583231)).await.contains("the GitHub account was unlinked"));
    assert_eq!(token(&hub.app, mia_id).await, None);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_user_link"), 0);

    // Linked again, then the app goes: its tokens were the app's, so every link goes with it.
    assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");
    hub.admin.delete("/api/m/github/app").await;
    assert_eq!(token(&hub.app, mia_id).await, None);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM gh_user_link"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%:github.%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_near_its_end_is_renewed_before_it_is_handed_out() {
    let mut hub = registered().await;
    hub.github.state().user_token_seconds = Some(5 * 60);
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    hub.link(&mut mia).await;

    // Five minutes left: renewed first, and good for eight hours after that.
    hub.github.state().user_token_seconds = Some(28800);
    let renewed = token(&hub.app, mia_id).await.unwrap();
    assert_eq!((renewed.token.as_str(), renewed.login.as_str()), ("ghu_renewed_1", "octocat"));
    let expires = chrono::DateTime::parse_from_rfc3339(renewed.expires_at.as_deref().unwrap()).unwrap();
    assert!(expires > chrono::Utc::now() + chrono::Duration::hours(7), "{expires}");
    assert_eq!(token(&hub.app, mia_id).await.unwrap().token, "ghu_renewed_1", "a fresh token is handed out as it is");
    assert_eq!(hub.github.state().renewals, 1);

    // GitHub is down: the person keeps their link, and is told so.
    nearly_expired(&hub.app, mia_id);
    hub.github.state().renewals_down = true;
    assert!(hub.app.run(move |app| app.user_token(mia_id)).await.is_err());
    assert_eq!(login_of(&mut hub.admin, mia_id).await, "octocat");
    hub.github.state().renewals_down = false;

    // The app's expiring tokens were turned off since: the renewal brings neither an expiry nor a
    // refresh token, and the token is then handed out as it is.
    hub.github.state().renew_without_refresh = true;
    assert_eq!(token(&hub.app, mia_id).await, Some(UserToken { token: "ghu_renewed_2".to_string(), expires_at: None, login: "octocat".to_string() }));
    assert_eq!(token(&hub.app, mia_id).await.unwrap().token, "ghu_renewed_2");
    assert_eq!(hub.github.state().renewals, 2);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%:github.refresh_token'"), 0);
}

/// What others still finish of the work a suspended person asked for (TEAM-181), a pull request of
/// tests say, is not done on GitHub in their name: their token is handed to nobody, nor renewed.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_persons_token_is_used_for_nothing_until_they_are_restored() {
    let mut hub = registered().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    hub.link(&mut mia).await;
    assert!(token(&hub.app, mia_id).await.is_some());

    hub.admin.post("/api/admin/accounts/suspend", json!({ "email": "mia@example.com", "reason": "Spam" })).await;
    nearly_expired(&hub.app, mia_id);
    assert_eq!(token(&hub.app, mia_id).await, None);
    assert_eq!(hub.github.state().renewals, 0);

    hub.admin.post(&format!("/api/admin/accounts/{mia_id}/restore"), json!({})).await;
    assert!(token(&hub.app, mia_id).await.is_some(), "the link is as it was");
}

/// A person who deletes their account (TEAM-184) takes back what they granted the app on GitHub, once
/// the account is gone: GitHub being down does not keep it. The GitHub account can then be linked by
/// somebody else, and a trip to GitHub they had started links nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_account_gives_its_grant_back_whether_github_answers_or_not() {
    let mut hub = registered().await;
    let delete = json!({ "password": "long enough", "organizations": [] });

    for (down, email) in [(false, "mia@example.com"), (true, "mia.two@example.com")] {
        hub.github.state().revoking_down = down;
        hub.github.state().revoked_grants.clear();
        let (mut mia, mia_id) = hub.admin.member("Mia Member", email).await;
        assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");
        let state = started(&mut mia).await;

        mia.post("/api/me/deletion", delete.clone()).await;
        assert_eq!(hub.github.state().revoked_grants, ["ghu_user"]);
        assert_eq!(count(&hub.app, "SELECT (SELECT count(*) FROM gh_user_link) + (SELECT count(*) FROM gh_oauth_state)"), 0);
        assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%'"), 0);
        assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM user WHERE id = {mia_id} AND deleted_at IS NOT NULL AND github_login IS NULL")), 1);
        assert!(back_with(&mut mia, &state).await.contains("error="));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_token_github_refuses_ends_the_link() {
    let mut hub = registered().await;
    hub.github.state().user_token_seconds = Some(28800);
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    hub.link(&mut mia).await;

    // Revoked on GitHub.
    hub.github.state().refresh_token = None;
    nearly_expired(&hub.app, mia_id);
    assert_eq!(token(&hub.app, mia_id).await, None);
    assert_eq!(login_of(&mut hub.admin, mia_id).await, Value::Null);
    assert_eq!(mia.get("/api/m/github/me/link").await["linked"], false);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM secret WHERE name LIKE 'user:%:github.%'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_types_a_github_login_any_more() {
    let mut hub = registered().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    let path = format!("/api/users/{mia_id}");

    mia.patch(&path, json!({ "name": "Mia", "githubLogin": "torvalds" })).await;
    hub.admin.patch(&path, json!({ "githubLogin": "torvalds" })).await;
    assert_eq!(login_of(&mut hub.admin, mia_id).await, Value::Null);
    let created = hub.admin.post("/api/users", json!({ "name": "Olga", "email": "olga@example.com", "githubLogin": "torvalds" })).await;
    assert_eq!(created["githubLogin"], Value::Null);
}

/// The GitHub module as it was before linking accounts.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        GithubModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        let migrations = GithubModule.migrations();
        let linking = migrations.iter().position(|sql| sql.contains("CREATE TABLE gh_user_link")).unwrap();

        &migrations[..linking]
    }
}

#[test]
fn the_migration_forgets_the_logins_people_typed() {
    let directory = std::env::temp_dir().join(format!("team-hub-github-link-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).unwrap();
        for (email, login) in [("ada@example.com", "ada"), ("bob@example.com", "ADA")] {
            let new = NewUser { name: "Somebody".to_string(), email: email.to_string(), password: None, role: Some(Role::Member) };
            app.db
                .write(|tx| {
                    let id = create_user(tx, hub_app::services::orgs::FIRST_ORG, hub_app::services::orgs::OrgRole::Member, &new)?.id;
                    Ok(tx.execute("UPDATE user SET github_login = ?1 WHERE id = ?2", (login, id))?)
                })
                .unwrap();
        }
    }

    let app = App::new(Config::for_tests(directory), vec![Arc::new(GithubModule)]).unwrap();
    assert_eq!(count(&app, "SELECT count(*) FROM user WHERE github_login IS NOT NULL"), 0);
    // From now on one login belongs to one person.
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET github_login = 'ada' WHERE email = 'ada@example.com'", [])?)).unwrap();
    assert!(app.db.write(|tx| Ok(tx.execute("UPDATE user SET github_login = 'Ada' WHERE email = 'bob@example.com'", [])?)).is_err());
}
