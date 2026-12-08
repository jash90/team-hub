//! Jira Cloud through the organization's Atlassian connection (TEAM-56): the API at
//! `/ex/jira/<cloud id>` with the connection's token, renewed once when Jira rejects it, links to
//! the site, the API token only until an owner connects, and never another organization's access.
mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{connected, other_company, small, Setup, BASIC, CLOUD_ID, SITE};
use hub_app::db::query_one;
use hub_app::secrets::get_org_secret;
use hub_app::services::atlassian::{ACCESS_TOKEN, REFRESH_TOKEN, SCOPES};
use hub_app::services::issues::{create_issue, update_issue};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::{ApiResult, App};
use hub_core::{Id, IssuePatch, NewIssue};
use hub_mod_jira::push;
use serde_json::{json, Value};

const BROKEN: &str = "The connection to Atlassian has stopped working; an owner of the organization connects it again";
const CHOOSING: &str = "An owner still has to choose the Atlassian site of this organization";
const NOT_SET_UP: &str = "Connect the organization to Atlassian Cloud, or set the Jira address and token first";

fn text(app: &App, sql: &str) -> Option<String> {
    app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
}

fn secret(setup: &Setup, name: &str) -> Option<String> {
    setup.app.read(|connection| get_org_secret(connection, &setup.app.config.secret_key, FIRST_ORG, name)).unwrap()
}

/// The requests the fake Jira got since the last call, as `METHOD path`, each with the
/// `Authorization` header it came with.
fn calls(setup: &Setup) -> Vec<(String, String)> {
    setup.fake.with(|upstream| {
        let requests = std::mem::take(&mut upstream.requests);
        let signed = std::mem::take(&mut upstream.signed);

        requests.into_iter().zip(signed).collect()
    })
}

fn path(call: &(String, String)) -> &str {
    call.0.split(' ').nth(1).unwrap_or("")
}

fn writes(setup: &Setup) -> Vec<String> {
    setup.fake.with(|upstream| std::mem::take(&mut upstream.writes)).into_iter().map(|(call, _)| call).filter(|call| !call.starts_with("GET")).collect()
}

fn change<T>(setup: &Setup, work: impl FnOnce(&hub_app::Tx) -> ApiResult<T>) -> T {
    setup.app.write(setup.admin.user.actor(), work).unwrap()
}

fn retitle(setup: &Setup, key: &str, summary: &str) {
    let id: Id = setup.app.read(|connection| Ok(connection.query_row("SELECT id FROM issue WHERE key = ?1", [key], |row| row.get(0))?)).unwrap();

    change(setup, |tx| update_issue(tx, id, &IssuePatch { summary: Some(summary.to_string()), ..Default::default() }));
}

/// An issue made here in project WEB, as a person makes one.
async fn create_here(setup: &Setup, summary: &str) -> ApiResult<Id> {
    let actor = setup.admin.user.actor();
    let app = setup.app.clone();
    let summary = summary.to_string();

    tokio::task::spawn_blocking(move || {
        app.write_creating(actor, |tx| {
            create_issue(tx, FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields: IssuePatch { summary: Some(summary.clone()), ..Default::default() } })
        })
    })
    .await
    .unwrap()
}

/// Whether any of the requests is one a session makes when it opens: what Jira is, who the token
/// is, the fields.
fn opens_a_session(calls: &[(String, String)]) -> bool {
    calls.iter().any(|call| ["/serverInfo", "/myself", "/rest/api/2/field"].iter().any(|end| path(call).ends_with(end)))
}

/// What Atlassian granted organization 1's connection.
fn grant(setup: &Setup, scopes: &str) {
    setup.app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET scopes = ?1 WHERE org_id = ?2", (scopes, FIRST_ORG))?)).unwrap();
}

/// A round of the worker with sessions made anew; `pulling` also brings Jira's changes. What it
/// says went wrong with the project.
async fn round(app: &App, pulling: bool) -> Option<String> {
    let app = app.clone();

    tokio::task::spawn_blocking(move || {
        push::round(&app, &mut HashMap::new(), &|_| pulling).unwrap();
        text(&app, "SELECT write_back_error FROM jira_project")
    })
    .await
    .unwrap()
}

type Sessions = Arc<Mutex<HashMap<Id, Option<push::Session>>>>;

/// A round of the worker with the sessions it kept from the rounds before, as the worker does.
async fn kept_round(app: &App, sessions: &Sessions) -> Option<String> {
    let (app, sessions) = (app.clone(), sessions.clone());

    tokio::task::spawn_blocking(move || {
        push::round(&app, &mut sessions.lock().unwrap(), &|_| false).unwrap();
        text(&app, "SELECT write_back_error FROM jira_project")
    })
    .await
    .unwrap()
}

async fn switch_on(setup: &Setup) {
    setup.admin.put("/jira/write-back/WEB", json!({ "on": true })).await;

    let jobs = setup.admin.get("/jira/jobs").await;
    let job = setup.admin.finished(&jobs[0]).await;

    assert_eq!(job["state"], "done", "{job}");
}

/// Starts an import and waits for it to end, however it ends.
async fn import_ending(client: &common::Client) -> Value {
    let job = client.post("/jira/import", json!({ "projectKey": "WEB" })).await;

    client.finished(&job).await
}

/// The small project's Jira, with organization 1 connected to Atlassian (its API token is still
/// stored from before), and nothing asked of Jira yet.
async fn through_atlassian() -> Setup {
    let setup = connected(small(true)).await;

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, SITE, "at-1");
    calls(&setup);

    setup
}

/// Organization 2, another company, connected to its own site with its own tokens; the fake Jira
/// is not told of it.
fn connect_other(setup: &Setup, org: i64) {
    let key = setup.app.config.secret_key;

    setup
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, site_name, expires_at, connected_at)
                 VALUES (?1, 'connected', 'cloud-other', 'https://other.atlassian.net', 'Other', ?2, ?3)",
                (org, (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339(), hub_app::db::now_iso()),
            )?;
            hub_app::secrets::set_org_secret(tx, &key, org, ACCESS_TOKEN, "at-71")?;
            hub_app::secrets::set_org_secret(tx, &key, org, REFRESH_TOKEN, "rt-71")
        })
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_organization_imports_through_atlassian_and_links_to_its_site() {
    let setup = through_atlassian().await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let calls = calls(&setup);

    assert!(calls.len() > 10, "{calls:?}");
    // Every request went to the site's API through Atlassian, with the connection's token: none to
    // the address of the settings, none with the API token still stored there.
    assert_eq!(calls.iter().filter(|call| !path(call).starts_with(&format!("/ex/jira/{CLOUD_ID}/"))).collect::<Vec<_>>(), Vec::<&(String, String)>::new());
    assert_eq!(calls.iter().filter(|(_, signed)| signed != "Bearer at-1").collect::<Vec<_>>(), Vec::<&(String, String)>::new());
    assert_eq!(setup.renewals(), 0);
    assert_eq!(text(&setup.app, "SELECT count(*) || '' FROM issue").as_deref(), Some("7"));

    // What people open is the site, not where the API is.
    assert_eq!(text(&setup.app, "SELECT base_url FROM jira_project").as_deref(), Some(SITE));
    assert_eq!(text(&setup.app, "SELECT browse_url FROM jira_issue WHERE remote_key = 'WEB-2'"), Some(format!("{SITE}/browse/WEB-2")));

    let settings = setup.admin.get("/jira/settings").await;

    assert_eq!((settings["source"].as_str(), settings["atlassianState"].as_str()), (Some("atlassian"), Some("connected")));
    assert_eq!((settings["siteUrl"].as_str(), settings["configured"].as_bool()), (Some(SITE), Some(true)));

    let tested = setup.admin.post("/jira/test", json!({})).await;

    assert_eq!((tested["ok"].as_bool(), tested["deployment"].as_str()), (Some(true), Some("cloud")));
    assert_eq!(tested["message"], format!("Connected to Jira at {SITE}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_access_token_that_runs_out_mid_import_is_renewed_once_and_the_import_goes_on() {
    let setup = through_atlassian().await;
    let stand_in = setup.atlassian.clone();

    // The token runs out while the project's fields are being read.
    setup.fake.with(|upstream| {
        upstream.meanwhile = Some((
            format!("GET /ex/jira/{CLOUD_ID}/rest/api/2/field"),
            Box::new(move |_| stand_in.state().access_tokens.push("ran-out".to_string())),
        ));
    });
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert_eq!(setup.renewals(), 1);
    assert_eq!(text(&setup.app, "SELECT count(*) || '' FROM issue").as_deref(), Some("7"));
    // The renewed pair is the organization's now: Atlassian disabled the old refresh token.
    assert_eq!((secret(&setup, ACCESS_TOKEN).as_deref(), secret(&setup, REFRESH_TOKEN).as_deref()), (Some("at-2"), Some("rt-2")));

    let signed: Vec<String> = calls(&setup).into_iter().map(|(_, signed)| signed).collect();
    let first_renewed = signed.iter().position(|signed| signed == "Bearer at-2").expect("requests with the renewed token");

    // The rejected request was made again with the renewed token, and so was everything after it.
    assert!(signed[..first_renewed].iter().all(|signed| signed == "Bearer at-1"), "{signed:?}");
    assert!(signed[first_renewed..].iter().all(|signed| signed == "Bearer at-2"), "{signed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_jira_rejects_again_is_renewed_only_once() {
    let setup = through_atlassian().await;

    // Jira rejects every token, and answers the request made again with the renewed one with a
    // 503: the attempt after it is rejected once more, and is not renewed again.
    let myself = format!("GET /ex/jira/{CLOUD_ID}/rest/api/3/myself");

    setup.fake.with(|upstream| {
        upstream.bearers = Some(Arc::new(|_: &str| false));
        upstream.meanwhile = Some((
            myself.clone(),
            Box::new(move |upstream: &mut common::fake::Upstream| {
                upstream.meanwhile = Some((myself, Box::new(|upstream: &mut common::fake::Upstream| upstream.failures.push((503, Some(0))))));
            }),
        ));
    });

    let job = import_ending(&setup.admin).await;
    let signed: Vec<String> = calls(&setup).into_iter().map(|(_, signed)| signed).collect();

    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"], "Jira rejected the token");
    assert_eq!(setup.renewals(), 1);
    assert_eq!(signed.iter().filter(|signed| *signed == "Bearer at-2").count(), 2, "{signed:?}");
    assert!(!signed.iter().any(|signed| signed == "Bearer at-3"), "{signed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_go_to_jira_through_atlassian_and_survive_the_token_running_out() {
    let setup = through_atlassian().await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    calls(&setup);
    writes(&setup);

    retitle(&setup, "WEB-7", "Refunds, at last");
    setup.expire_access();

    assert_eq!(round(&setup.app, false).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);
    assert_eq!(setup.fake.with(|upstream| upstream.issue("WEB-7").summary.clone()), "Refunds, at last");
    assert_eq!(setup.renewals(), 1);

    let calls = calls(&setup);

    assert!(calls.iter().any(|call| call.0 == format!("PUT /ex/jira/{CLOUD_ID}/rest/api/3/issue/WEB-7")), "{calls:?}");
    assert!(calls.iter().all(|(_, signed)| signed.starts_with("Bearer at-")), "{calls:?}");

    // An issue made here is made in Jira through Atlassian, and links to the site.
    let id = create_here(&setup, "Made here").await.unwrap();
    let browse = text(&setup.app, &format!("SELECT browse_url FROM jira_issue WHERE issue_id = {id}")).unwrap_or_default();

    assert!(browse.starts_with(&format!("{SITE}/browse/WEB-")), "{browse}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_connection_stops_jira_with_its_reason_and_the_api_token_does_not_stand_in() {
    // Imported, and sending on, with the API token.
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-1");
    setup.atlassian_state(FIRST_ORG, "broken");
    calls(&setup);

    assert_eq!(setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB" }))).await, (StatusCode::CONFLICT, BROKEN.to_string()));

    retitle(&setup, "WEB-7", "Not sent");

    assert_eq!(round(&setup.app, false).await.as_deref(), Some(BROKEN));
    assert_eq!(round(&setup.app, true).await.as_deref(), Some(BROKEN));
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());

    let settings = setup.admin.get("/jira/settings").await;

    assert_eq!((settings["source"].as_str(), settings["atlassianState"].as_str()), (Some("atlassian"), Some("broken")));
    assert_eq!(setup.admin.refused(Method::POST, "/jira/test", None).await, (StatusCode::CONFLICT, BROKEN.to_string()));

    // Neither does it while an owner has yet to pick the site of a new connection.
    setup.atlassian_state(FIRST_ORG, "choosing");

    assert_eq!(setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB" }))).await, (StatusCode::CONFLICT, CHOOSING.to_string()));
    assert_eq!(round(&setup.app, false).await.as_deref(), Some(CHOOSING));
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());

    // Disconnected, the organization is back on its API token.
    setup.app.db.write(|tx| hub_app::services::atlassian::disconnect(tx, &hub_app::Actor::system("tests"), FIRST_ORG)).unwrap();
    setup.fake.with(|upstream| {
        upstream.prefix = None;
        upstream.bearers = None;
    });

    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(setup.fake.with(|upstream| upstream.issue("WEB-7").summary.clone()), "Not sent");
    assert!(calls(&setup).iter().all(|(_, signed)| signed == BASIC));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_not_connected_keeps_its_api_token_while_another_is_connected() {
    let setup = connected(small(true)).await;
    let other = other_company(&setup.app, "Olga Other");

    connect_other(&setup, 2);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let ours = calls(&setup);

    assert!(!ours.is_empty());
    assert!(ours.iter().all(|call| !path(call).starts_with("/ex/") && call.1 == BASIC), "{ours:?}");
    assert_eq!(text(&setup.app, "SELECT base_url FROM jira_project"), Some(setup.fake.base_url.clone()));
    assert_eq!(setup.admin.get("/jira/settings").await["source"], "token");

    // The other organization goes through its own connection only: its site, its token.
    let job = import_ending(&other).await;
    let theirs = calls(&setup);

    assert_eq!(job["state"], "failed", "{job}");
    assert!(!theirs.is_empty());
    assert!(theirs.iter().all(|call| path(call).starts_with("/ex/jira/cloud-other/") && call.1 == "Bearer at-71"), "{theirs:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organizations_connection_is_never_used() {
    let setup = through_atlassian().await;
    let other = other_company(&setup.app, "Olga Other");

    // Organization 2 has nothing set up: it does not borrow organization 1's connection.
    assert_eq!(other.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB" }))).await, (StatusCode::CONFLICT, NOT_SET_UP.to_string()));
    assert_eq!(other.get("/jira/settings").await["source"], "none");
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());

    // Connected to its own site, it goes there with its own token, and Jira of organization 1's
    // site has nothing for it.
    connect_other(&setup, 2);

    let job = import_ending(&other).await;
    let theirs = calls(&setup);

    assert_eq!(job["state"], "failed", "{job}");
    assert!(!theirs.is_empty());
    assert!(theirs.iter().all(|call| path(call).starts_with("/ex/jira/cloud-other/") && call.1 == "Bearer at-71"), "{theirs:?}");

    // Organization 1 is still on its own.
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    assert!(calls(&setup).iter().all(|call| path(call).starts_with(&format!("/ex/jira/{CLOUD_ID}/")) && call.1 == "Bearer at-1"));
    assert_eq!((secret(&setup, ACCESS_TOKEN).as_deref(), setup.renewals()), (Some("at-1"), 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_go_only_to_the_site_the_project_came_from() {
    // Imported, and sending on, with the API token, from the fake's address.
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    writes(&setup);

    // Connected to another site, the organization's changes would land in the wrong Jira.
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, "https://other.atlassian.net", "at-1");
    retitle(&setup, "WEB-7", "Where to?");

    let refused = round(&setup.app, false).await.unwrap_or_default();

    assert_eq!(
        refused,
        format!(
            "This project came from {}, and the organization's Jira is now https://other.atlassian.net; its changes are not sent to another site. Connect the organization to {} again, or switch sending off",
            setup.fake.base_url, setup.fake.base_url
        )
    );
    assert_eq!(round(&setup.app, true).await.as_deref(), Some(refused.as_str()));
    assert_eq!(writes(&setup), Vec::<String>::new());
    assert_eq!(text(&setup.app, "SELECT base_url FROM jira_project"), Some(setup.fake.base_url.clone()));

    // Connected to the site it came from, they go, through Atlassian.
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-5");
    calls(&setup);

    assert_eq!(round(&setup.app, true).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);
    assert!(calls(&setup).iter().all(|(_, signed)| signed == "Bearer at-5"));
}

#[tokio::test(flavor = "multi_thread")]
async fn issues_are_made_and_sending_switched_on_only_toward_the_site_the_project_came_from() {
    // Imported, and sending on, with the API token, from the fake's address; then connected to
    // another site. The fake still serves the connection's cloud id: whatever is asked of it lands.
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, "https://other.atlassian.net", "at-1");
    calls(&setup);

    let refused = format!(
        "This project came from {}, and the organization's Jira is now https://other.atlassian.net; its changes are not sent to another site. Connect the organization to {} again, or switch sending off",
        setup.fake.base_url, setup.fake.base_url
    );
    let issues = text(&setup.app, "SELECT count(*) || '' FROM issue");

    assert_eq!(create_here(&setup, "Where to?").await.map_err(|error| error.message), Err(refused.clone()));
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());
    assert_eq!(text(&setup.app, "SELECT count(*) || '' FROM issue"), issues);
    assert_eq!(text(&setup.app, "SELECT count(*) || '' FROM jira_creation").as_deref(), Some("0"));

    // Switched off, sending is not switched on again toward the other site.
    setup.admin.put("/jira/write-back/WEB", json!({ "on": false })).await;

    assert_eq!(setup.admin.refused(Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": true }))).await, (StatusCode::CONFLICT, refused));
    assert_eq!(text(&setup.app, "SELECT write_back || '' FROM jira_project").as_deref(), Some("0"));
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_granted_less_of_jira_than_the_app_asks_for_leaves_the_organization_on_its_api_token() {
    let setup = connected(small(true)).await;

    // Connected before write-back asked for more of Jira: Atlassian granted the scopes asked then.
    let earlier: Vec<&str> = SCOPES
        .iter()
        .copied()
        .filter(|scope| !["manage:jira-project", "read:board-scope.admin:jira-software", "write:issue:jira-software"].contains(scope))
        .collect();

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-1");
    grant(&setup, &earlier.join(" "));
    setup.fake.with(|upstream| {
        upstream.prefix = None;
        upstream.bearers = None;
    });
    calls(&setup);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let ours = calls(&setup);

    assert!(!ours.is_empty());
    assert!(ours.iter().all(|call| !path(call).starts_with("/ex/") && call.1 == BASIC), "{ours:?}");
    assert_eq!(setup.renewals(), 0);

    // The settings say what an owner connects again for.
    let settings = setup.admin.get("/jira/settings").await;

    assert_eq!(settings["source"], "token");
    assert_eq!(settings["missingScopes"], json!(["manage:jira-project", "read:board-scope.admin:jira-software", "write:issue:jira-software"]));

    // Connected again, with everything granted, Jira goes through the connection.
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-2");
    grant(&setup, &SCOPES.join(" "));

    let tested = setup.admin.post("/jira/test", json!({})).await;
    let theirs = calls(&setup);

    assert_eq!(tested["ok"].as_bool(), Some(true), "{tested}");
    assert!(!theirs.is_empty());
    assert!(theirs.iter().all(|call| path(call).starts_with(&format!("/ex/jira/{CLOUD_ID}/")) && call.1 == "Bearer at-2"), "{theirs:?}");
    assert_eq!(setup.admin.get("/jira/settings").await["source"], "atlassian");
    assert_eq!(setup.admin.get("/jira/settings").await["missingScopes"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_granted_less_of_jira_without_an_api_token_says_what_to_reconnect_for() {
    const RECONNECT: &str = "Reconnect to Atlassian to grant what Jira needs now: manage:jira-project";

    // Imported, and sending on, with the API token; then connected before write-back asked for
    // versions and components, and the token removed.
    let setup = connected(small(true)).await;

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-1");
    grant(&setup, &SCOPES.iter().copied().filter(|scope| *scope != "manage:jira-project").collect::<Vec<_>>().join(" "));

    let cleared = setup.admin.put("/jira/settings", json!({ "baseUrl": setup.fake.base_url, "email": common::EMAIL, "clearToken": true })).await;

    assert_eq!((cleared["source"].as_str(), cleared["configured"].as_bool()), (Some("none"), Some(false)));
    assert_eq!(cleared["missingScopes"], json!(["manage:jira-project"]));
    calls(&setup);

    // Every way to Jira says what to connect again for, instead of "set the address and token".
    assert_eq!(setup.admin.refused(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB" }))).await, (StatusCode::CONFLICT, RECONNECT.to_string()));
    assert_eq!(setup.admin.refused(Method::POST, "/jira/test", None).await, (StatusCode::CONFLICT, RECONNECT.to_string()));

    retitle(&setup, "WEB-7", "Not sent");

    assert_eq!(round(&setup.app, false).await.as_deref(), Some(RECONNECT));
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());
    assert_eq!(setup.renewals(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_the_worker_kept_from_the_api_token_is_not_used_once_the_organization_is_connected() {
    let setup = connected(small(true)).await;
    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));

    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    switch_on(&setup).await;
    retitle(&setup, "WEB-7", "With the token");

    assert_eq!(kept_round(&setup.app, &sessions).await, None);
    assert!(calls(&setup).iter().all(|(_, signed)| signed == BASIC));
    assert!(sessions.lock().unwrap().values().any(Option::is_some), "the worker keeps its session");

    // Nothing changed in how Jira is reached: the next round goes on with the session it kept.
    writes(&setup);
    retitle(&setup, "WEB-7", "Still with the token");

    assert_eq!(kept_round(&setup.app, &sessions).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);

    let kept = calls(&setup);

    assert!(!opens_a_session(&kept), "{kept:?}");
    assert!(kept.iter().all(|(_, signed)| signed == BASIC), "{kept:?}");

    // Given another token, which is all Jira takes from now on, the session signed with the old
    // one is not used.
    const RENEWED_BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tNTY3OA==";

    setup.admin.put("/jira/settings", json!({ "baseUrl": setup.fake.base_url, "email": common::EMAIL, "token": "api-token-5678" })).await;
    setup.fake.with(|upstream| upstream.accepts = RENEWED_BASIC.to_string());
    retitle(&setup, "WEB-7", "With the new token");

    assert_eq!(kept_round(&setup.app, &sessions).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);

    let renewed = calls(&setup);

    assert!(!renewed.is_empty());
    assert!(renewed.iter().all(|(_, signed)| signed == RENEWED_BASIC), "{renewed:?}");

    setup.connect_atlassian(FIRST_ORG, CLOUD_ID, &setup.fake.base_url, "at-1");
    writes(&setup);
    retitle(&setup, "WEB-7", "Through Atlassian");

    assert_eq!(kept_round(&setup.app, &sessions).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);

    let calls_through = calls(&setup);

    assert!(calls_through.iter().all(|call| path(call).starts_with(&format!("/ex/jira/{CLOUD_ID}/")) && call.1 == "Bearer at-1"), "{calls_through:?}");

    // Still connected the same way, the session through Atlassian is kept too.
    retitle(&setup, "WEB-7", "Through Atlassian, again");

    assert_eq!(kept_round(&setup.app, &sessions).await, None);
    assert_eq!(writes(&setup), vec!["PUT /rest/api/3/issue/WEB-7".to_string()]);

    let kept = calls(&setup);

    assert!(!opens_a_session(&kept), "{kept:?}");
    assert!(kept.iter().all(|call| call.1 == "Bearer at-1"), "{kept:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn jira_data_center_keeps_its_address_and_token_whatever_the_atlassian_connection() {
    // An address and a personal access token, without an e-mail: Jira Data Center.
    let setup = connected(small(false)).await;

    // Connected to Atlassian Cloud (for Confluence, say), the organization's Jira stays where it is.
    connect_other(&setup, FIRST_ORG);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;

    let calls = calls(&setup);

    assert!(!calls.is_empty());
    assert!(calls.iter().all(|call| !path(call).starts_with("/ex/") && call.1 == common::BEARER), "{calls:?}");
    assert_eq!(text(&setup.app, "SELECT base_url FROM jira_project"), Some(setup.fake.base_url.clone()));
    assert_eq!(setup.admin.get("/jira/settings").await["source"], "server");
    assert_eq!(setup.renewals(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_stops_when_the_connection_moves_to_another_site_meanwhile() {
    let setup = through_atlassian().await;
    let app = setup.app.clone();

    // An owner connects the organization to another site while the project's fields are read.
    setup.fake.with(|upstream| {
        upstream.meanwhile = Some((
            format!("GET /ex/jira/{CLOUD_ID}/rest/api/2/field"),
            Box::new(move |_| {
                app.db
                    .write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET cloud_id = 'cloud-beta', site_url = 'https://beta.atlassian.net'", [])?))
                    .unwrap();
            }),
        ));
    });

    let job = import_ending(&setup.admin).await;

    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"], "The organization's Atlassian connection now reaches another site; start again");

    let calls = calls(&setup);

    // Nothing more went to the old site, and nothing at all to the new one with the old client.
    assert!(calls.last().is_some_and(|call| call.0.ends_with("/rest/api/2/field")), "{calls:?}");
    assert!(calls.iter().all(|call| path(call).starts_with(&format!("/ex/jira/{CLOUD_ID}/"))), "{calls:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_csv_export_imported_under_a_connection_links_to_the_site() {
    let setup = through_atlassian().await;
    let file = "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-10,From the file,Story,Open,2024-03-25 09:00,25/Mar/24 10:00 AM\n";
    let (status, upload) = setup.admin.upload("/jira/csv", "WEB.csv", file).await;

    assert_eq!(status, StatusCode::OK, "{upload}");

    let job = setup.admin.post(&format!("/jira/csv/{}/import", upload["uploadId"].as_i64().unwrap()), json!({ "projectKey": "WEB" })).await;
    let job = setup.admin.finished(&job).await;

    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(text(&setup.app, "SELECT browse_url FROM jira_issue WHERE remote_key = 'WEB-10'"), Some(format!("{SITE}/browse/WEB-10")));
    assert_eq!(text(&setup.app, "SELECT base_url FROM jira_project").as_deref(), Some(SITE));
    // A file asks nothing of Jira.
    assert_eq!(calls(&setup), Vec::<(String, String)>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_site_without_jira_says_so_and_names_the_site_instead_of_asking_for_an_address() {
    let setup = through_atlassian().await;

    // The site has Confluence only: Atlassian finds nothing of Jira under its cloud id.
    setup.fake.with(|upstream| upstream.prefix = Some("/ex/jira/cloud-of-another-site".to_string()));

    let no_jira = format!("The connected Atlassian site {SITE} has no Jira; add Jira to that site, or connect a site that has it");
    let tested = setup.admin.post("/jira/test", json!({})).await;

    assert_eq!((tested["ok"].as_bool(), tested["message"].as_str()), (Some(false), Some(no_jira.as_str())), "{tested}");
    assert_eq!(setup.admin.refused(Method::GET, "/jira/projects", None).await, (StatusCode::BAD_GATEWAY, no_jira));
    let calls = calls(&setup);

    assert!(!calls.is_empty() && calls.iter().all(|(request, _)| request.contains(&format!(" /ex/jira/{CLOUD_ID}/rest/api/2/serverInfo"))), "{calls:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_the_connected_site_does_not_have_is_said_without_an_address_to_check() {
    let setup = through_atlassian().await;

    assert_eq!(
        setup.admin.refused(Method::GET, "/jira/projects/NOPE/preview", None).await,
        (
            StatusCode::BAD_GATEWAY,
            "Jira on the connected Atlassian site does not have that project or issue, or does not show it to the account that connected".to_string()
        )
    );

    // With the address and API token of the settings, the same project still asks to check them.
    let setup = connected(small(true)).await;

    assert_eq!(
        setup.admin.refused(Method::GET, "/jira/projects/NOPE/preview", None).await,
        (StatusCode::BAD_GATEWAY, "Jira has nothing at that address; check the address and the project key".to_string())
    );
}
