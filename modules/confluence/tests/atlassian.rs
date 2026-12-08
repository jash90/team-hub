//! Confluence Cloud through the organization's Atlassian connection (TEAM-56): the API at
//! `/ex/confluence/<cloud id>/wiki` with the connection's token, renewed once when Confluence
//! rejects it, links to the site, the API token only until an owner connects (or while the
//! connection lacks what Confluence needs), and never another organization's access.
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::atlassian::{self, FakeAtlassian};
use common::{app_reaching, person, person_in, Bearers, Client, Fake};
use hub_app::db::{now_iso, query_one};
use hub_app::services::atlassian::{ACCESS_TOKEN, CLIENT_ID_SETTING, CLIENT_SECRET, REFRESH_TOKEN, SCOPES};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::App;
use hub_core::{Id, Role};
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";
const EMAIL: &str = "anna@example.com";
const TOKEN: &str = "api-token-1234";
const CLOUD_ID: &str = "cloud-acme";
const SITE: &str = "https://acme.atlassian.net";
const BROKEN: &str = "The connection to Atlassian has stopped working; an owner of the organization connects it again";
const CHOOSING: &str = "An owner still has to choose the Atlassian site of this organization";
const NOT_SET_UP: &str = "Connect the organization to Atlassian Cloud, or set the Confluence address and token first";
const OTHER_SITE_NOW: &str = "The organization's Atlassian connection now reaches another site; start again";

/// The fake Confluence (Cloud, with its API token stored in the settings, as before the
/// connection) and Atlassian's stand-in, whose API is the fake Confluence.
struct Setup {
    app: App,
    admin: Client,
    fake: Fake,
    atlassian: FakeAtlassian,
}

async fn setup() -> Setup {
    let fake = Fake::start(BASIC).await;
    let atlassian = FakeAtlassian::start().await;
    let app = app_reaching(&atlassian.url, fake.base_url.trim_end_matches("/wiki"));
    let admin = person(&app, "Ada Admin", Role::Admin);

    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    fake.add("1", "Home", None, "<p>Welcome to the docs.</p>");
    fake.add("2", "Guide", Some("1"), "<p>Read me.</p>");
    fake.add("3", "Install", Some("2"), "<p>Run it.</p>");
    fake.add("4", "Notes", Some("1"), "<p>Notes.</p>");
    fake.add("5", "Archive", Some("1"), "<p>Old things.</p>");
    admin.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;

    Setup { app, admin, fake, atlassian }
}

impl Setup {
    /// Organization `org` connected to Atlassian as an owner's consent leaves it: the access token
    /// `access` (good for an hour) and its refresh token `rt-…` sealed, the site `cloud_id` at
    /// `site`, granted `scopes` (empty: Atlassian named none).
    fn connect(&self, org: Id, cloud_id: &str, site: &str, access: &str, scopes: &str) {
        let refresh = format!("rt-{}", access.trim_start_matches("at-"));
        let key = self.app.config.secret_key;

        self.app
            .db
            .write(|tx| {
                hub_app::app::set_setting(tx, CLIENT_ID_SETTING, &atlassian::CLIENT_ID)?;
                hub_app::secrets::set_secret(tx, &key, CLIENT_SECRET, atlassian::CLIENT_SECRET)?;
                tx.execute(
                    "INSERT INTO atlassian_connection (org_id, state, cloud_id, site_url, site_name, scopes, expires_at, connected_at)
                     VALUES (?1, 'connected', ?2, ?3, 'Acme', ?4, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '+1 hour'), ?5)
                     ON CONFLICT (org_id) DO UPDATE SET state = 'connected', cloud_id = ?2, site_url = ?3, scopes = ?4,
                         expires_at = excluded.expires_at, problem = NULL",
                    (org, cloud_id, site, scopes, now_iso()),
                )?;
                hub_app::secrets::set_org_secret(tx, &key, org, ACCESS_TOKEN, access)?;
                hub_app::secrets::set_org_secret(tx, &key, org, REFRESH_TOKEN, &refresh)?;

                Ok(())
            })
            .expect("a connection to Atlassian");
    }

    /// Organization 1 connected to the site the fake Confluence serves through Atlassian: the fake
    /// answers only under `/ex/confluence/cloud-acme` and takes only the latest access token the
    /// stand-in knows of. Nothing asked of it yet.
    fn through_atlassian(&self) {
        self.through_atlassian_to(SITE);
    }

    /// The same, with the site at `site`.
    fn through_atlassian_to(&self, site: &str) {
        self.connect(FIRST_ORG, CLOUD_ID, site, "at-1", "");

        {
            let mut state = self.atlassian.state();

            state.access_tokens.push("at-1".to_string());
            state.valid_refresh = Some("rt-1".to_string());
            state.issued = state.issued.max(1);
        }

        let stand_in = self.atlassian.clone();

        self.take_bearers(Arc::new(move |token: &str| stand_in.state().access_tokens.last().is_some_and(|latest| latest == token)));
    }

    fn take_bearers(&self, bearers: Bearers) {
        self.serve(CLOUD_ID, bearers);
    }

    /// The fake serves only the site `cloud_id` through Atlassian, taking the bearer tokens
    /// `bearers` takes.
    fn serve(&self, cloud_id: &str, bearers: Bearers) {
        self.fake.with(|upstream| {
            upstream.prefix = Some(format!("/ex/confluence/{cloud_id}"));
            upstream.bearers = Some(bearers);
        });
        self.calls();
    }

    /// The requests the fake got since the last call: the path each arrived at, and the
    /// `Authorization` header of those it answered.
    fn calls(&self) -> (Vec<String>, Vec<String>) {
        self.fake.with(|upstream| {
            let addresses = std::mem::take(&mut upstream.addresses);
            let signed = std::mem::take(&mut upstream.requests).into_iter().map(|request| request.3).collect();

            (addresses, signed)
        })
    }

    fn renewals(&self) -> u32 {
        self.atlassian.state().refresh_requests
    }

    fn state(&self, org: Id, state: &str) {
        self.app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET state = ?2 WHERE org_id = ?1", (org, state))?)).unwrap();
    }

    fn text(&self, sql: &str) -> Option<String> {
        self.app.read(|connection| query_one(connection, sql, [], |row| row.get(0))).unwrap().flatten()
    }
}

/// Every scope the app asks for but `left_out`, as Atlassian would name a grant made before they
/// were added.
fn all_but(left_out: &[&str]) -> String {
    SCOPES.iter().filter(|scope| !left_out.contains(scope)).copied().collect::<Vec<_>>().join(" ")
}

/// Edits the page `title` of the space DOC here, as `client`.
async fn edit_page(client: &Client, title: &str, body: &str) -> Value {
    let nodes = client.get("/wiki/spaces/DOC/tree").await;
    let id = nodes.as_array().unwrap().iter().find(|node| node["title"] == title).unwrap_or_else(|| panic!("no page \"{title}\" in {nodes}"))["id"].clone();
    let current = client.get(&format!("/wiki/pages/{id}")).await;

    client.patch(&format!("/wiki/pages/{id}"), json!({ "body": body, "baseVersion": current["version"] })).await
}

fn import() -> Option<Value> {
    Some(json!({ "spaceKey": "DOC" }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_organization_imports_through_atlassian_page_by_page_and_links_to_its_site() {
    let setup = setup().await;

    setup.through_atlassian();

    let report = setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
    let (addresses, signed) = setup.calls();

    assert_eq!(report["created"], 5, "{report}");
    // Five pages two at a time, followed through `_links.next`: every request went to the site's
    // API through Atlassian with the connection's token, none to the address of the settings and
    // none with the API token still stored there.
    assert_eq!(addresses.iter().filter(|path| path.ends_with("/rest/api/content")).count(), 3, "{addresses:?}");
    assert!(addresses.iter().all(|path| path.starts_with(&format!("/ex/confluence/{CLOUD_ID}/wiki/rest/api/"))), "{addresses:?}");
    assert!(signed.iter().all(|header| header == "Bearer at-1"), "{signed:?}");
    assert_eq!(setup.renewals(), 0);

    // What people open is the site, not where the API is: the same address the API token stored.
    assert_eq!(setup.text("SELECT source_url FROM wiki_page WHERE title = 'Guide'"), Some(format!("{SITE}/wiki/spaces/DOC/pages/2")));
    assert_eq!(setup.admin.get("/confluence/imports").await[0]["baseUrl"], format!("{SITE}/wiki"));

    let settings = setup.admin.get("/confluence/settings").await;

    assert_eq!((settings["source"].as_str(), settings["atlassianState"].as_str()), (Some("atlassian"), Some("connected")));
    assert_eq!((settings["siteUrl"].as_str(), settings["configured"].as_bool()), (Some(SITE), Some(true)));
    assert_eq!(settings["missingScopes"], json!([]));
    assert_eq!(setup.admin.post("/confluence/test", json!({})).await, json!({ "ok": true, "message": format!("Connected to {SITE}/wiki") }));
    assert_eq!(setup.admin.get("/confluence/spaces").await, json!([{ "key": "DOC", "name": "Documentation" }]));

    // A sync goes the same way.
    setup.calls();
    setup.fake.edit("4", "<p>More notes.</p>");

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["updated"], 1);

    let (addresses, signed) = setup.calls();

    assert!(!addresses.is_empty() && addresses.iter().all(|path| path.starts_with(&format!("/ex/confluence/{CLOUD_ID}/wiki/"))), "{addresses:?}");
    assert!(signed.iter().all(|header| header == "Bearer at-1"), "{signed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_access_token_that_runs_out_mid_import_is_renewed_once_and_the_import_goes_on() {
    let setup = setup().await;

    setup.through_atlassian();

    // The token runs out after the second page of results: from then on only a renewed one is taken.
    let stand_in = setup.atlassian.clone();
    let seen = Arc::new(AtomicUsize::new(0));

    setup.take_bearers(Arc::new(move |token: &str| {
        if seen.fetch_add(1, Ordering::SeqCst) == 2 {
            stand_in.state().access_tokens.push("ran-out".to_string());
        }

        stand_in.state().access_tokens.last().is_some_and(|latest| latest == token)
    }));

    let report = setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
    let (_, signed) = setup.calls();

    assert_eq!(report["created"], 5, "{report}");
    assert_eq!(setup.renewals(), 1);
    // The rejected request (the third page of results) was made again with the renewed token, and
    // what came after it (the space's name) went with that one too.
    assert_eq!(signed, ["Bearer at-1", "Bearer at-1", "Bearer at-1", "Bearer at-2", "Bearer at-2"], "{signed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_confluence_rejects_again_is_renewed_only_once() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.take_bearers(Arc::new(|_: &str| false));

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/import", import()).await;
    let (_, signed) = setup.calls();

    assert_eq!((status, message.as_str()), (StatusCode::BAD_GATEWAY, "Confluence rejected the token"));
    assert_eq!(setup.renewals(), 1);
    assert_eq!(signed, ["Bearer at-1", "Bearer at-2"]);
    assert_eq!(setup.admin.get("/wiki/spaces").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_rejected_again_after_a_pause_for_a_busy_confluence_is_not_renewed_a_second_time() {
    let setup = setup().await;

    setup.through_atlassian();
    // Rejected, renewed, then Confluence is busy; tried again after the pause, rejected once more.
    setup.fake.with(|upstream| upstream.failures = vec![401, 503, 401]);

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/import", import()).await;
    let (_, signed) = setup.calls();

    assert_eq!((status, message.as_str()), (StatusCode::BAD_GATEWAY, "Confluence rejected the token"));
    assert_eq!(setup.renewals(), 1);
    assert_eq!(signed, ["Bearer at-1", "Bearer at-2", "Bearer at-2"]);
    assert_eq!(setup.admin.get("/wiki/spaces").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_connection_or_one_waiting_for_its_site_stops_confluence_and_the_api_token_does_not_stand_in() {
    let setup = setup().await;

    setup.through_atlassian();

    for (state, reason) in [("broken", BROKEN), ("choosing", CHOOSING)] {
        setup.state(FIRST_ORG, state);

        for (method, path, body) in [
            (Method::POST, "/confluence/import", import()),
            (Method::POST, "/confluence/test", None),
            (Method::GET, "/confluence/spaces", None),
        ] {
            let (status, message) = setup.admin.refused(method.clone(), path, body).await;

            assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, reason), "{state}: {method} {path}");
        }

        // Nothing was asked of Confluence, through Atlassian or with the API token.
        assert_eq!(setup.calls().0, Vec::<String>::new(), "{state}");

        let settings = setup.admin.get("/confluence/settings").await;

        assert_eq!((settings["source"].as_str(), settings["atlassianState"].as_str()), (Some("atlassian"), Some(state)));
    }

    assert_eq!(setup.renewals(), 0);
    assert_eq!(setup.admin.get("/wiki/spaces").await, json!([]));

    // Disconnected, the organization is back on its API token.
    setup.app.db.write(|tx| hub_app::services::atlassian::disconnect(tx, &hub_app::Actor::system("tests"), FIRST_ORG)).unwrap();
    setup.fake.with(|upstream| {
        upstream.prefix = None;
        upstream.bearers = None;
    });

    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
    assert!(setup.calls().1.iter().all(|header| header == BASIC));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_stops_when_the_connection_moves_to_another_site_meanwhile() {
    let setup = setup().await;

    setup.through_atlassian();

    // After the first page of results an owner connects the organization to another site.
    let app = setup.app.clone();
    let seen = Arc::new(AtomicUsize::new(0));

    setup.take_bearers(Arc::new(move |token: &str| {
        if seen.fetch_add(1, Ordering::SeqCst) == 0 {
            app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET cloud_id = 'cloud-elsewhere' WHERE org_id = 1", [])?)).unwrap();
        }

        token == "at-1"
    }));

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/import", import()).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, OTHER_SITE_NOW));
    // The first page came from the old site; nothing was asked of the new one with this client.
    assert_eq!(setup.calls().0.len(), 1);
    assert_eq!(setup.admin.get("/wiki/spaces").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_renewed_after_the_connection_moved_to_another_site_is_not_sent_to_the_old_one() {
    let setup = setup().await;

    setup.through_atlassian();

    // While the first request is on its way an owner connects the organization to another site,
    // and the old site rejects the token: the renewal is for the new site.
    let app = setup.app.clone();

    setup.take_bearers(Arc::new(move |_: &str| {
        app.db.write(|tx| Ok(tx.execute("UPDATE atlassian_connection SET cloud_id = 'cloud-elsewhere' WHERE org_id = 1", [])?)).unwrap();

        false
    }));

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/import", import()).await;
    let (addresses, signed) = setup.calls();

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, OTHER_SITE_NOW));
    // Nothing was tried again at the old site with the renewed token.
    assert_eq!(signed, ["Bearer at-1"]);
    assert_eq!(addresses.len(), 1, "{addresses:?}");
    assert_eq!(setup.admin.get("/wiki/spaces").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organizations_connection_is_never_used() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();

    let other = person_in(&setup.app, 2, "Olga Other", Role::Admin);

    // Not connected and without a token of its own: organization 1's connection does not stand in.
    let (status, message) = other.refused(Method::POST, "/confluence/import", import()).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, NOT_SET_UP));
    assert_eq!(setup.calls().0, Vec::<String>::new());
    assert_eq!(other.get("/confluence/settings").await["source"], "none");

    // Connected to a site of its own, it goes there with its own token: the fake now serves only
    // that site and takes only that token.
    setup.connect(2, "cloud-other", "https://other.atlassian.net", "at-71", "");
    setup.serve("cloud-other", Arc::new(|token: &str| token == "at-71"));

    assert_eq!(other.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);

    let (addresses, signed) = setup.calls();

    assert!(!addresses.is_empty() && addresses.iter().all(|path| path.starts_with("/ex/confluence/cloud-other/")), "{addresses:?}");
    assert!(!signed.is_empty() && signed.iter().all(|header| header == "Bearer at-71"), "{signed:?}");

    // Organization 1 still goes through its own connection, with its own token.
    setup.serve(CLOUD_ID, Arc::new(|token: &str| token == "at-1"));

    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);

    let signed = setup.calls().1;

    assert!(!signed.is_empty() && signed.iter().all(|header| header == "Bearer at-1"), "{signed:?}");

    // Both connected to the same site, each organization signs with its own token.
    setup.connect(2, CLOUD_ID, SITE, "at-72", "");
    setup.serve(CLOUD_ID, Arc::new(|token: &str| token == "at-1" || token == "at-72"));

    assert_eq!(other.post("/confluence/import", json!({ "spaceKey": "DOC", "targetSpaceKey": "ACME" })).await["created"], 5);

    let signed = setup.calls().1;

    assert!(!signed.is_empty() && signed.iter().all(|header| header == "Bearer at-72"), "{signed:?}");

    setup.fake.edit("4", "<p>More notes.</p>");

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["updated"], 1);

    let signed = setup.calls().1;

    assert!(!signed.is_empty() && signed.iter().all(|header| header == "Bearer at-1"), "{signed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_way_mirror_of_one_site_is_not_synced_with_another_site_the_organization_connected_to() {
    let setup = setup().await;

    // Imported with the API token from the address in the settings, and synced both ways.
    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
    setup.admin.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
    setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    let came_from = setup.fake.base_url.clone();
    let guide = setup.text("SELECT source_url FROM wiki_page WHERE title = 'Guide'");

    // Then an owner connects the organization to another site, on the Atlassian page, and a page
    // is edited here.
    setup.through_atlassian();
    setup.fake.edit("4", "<p>More notes.</p>");
    edit_page(&setup.admin, "Home", "Edited here.").await;

    let refusal = format!(
        "The space DOC was imported from {came_from}, and the organization's Confluence is now {SITE}/wiki, so it cannot be synced both ways; reach {came_from} again, or switch two-way sync off"
    );

    for (path, body) in [("/confluence/imports/DOC/sync", None), ("/confluence/import", import())] {
        let (status, message) = setup.admin.refused(Method::POST, path, body).await;

        assert_eq!((status, message), (StatusCode::CONFLICT, refusal.clone()), "{path}");
    }

    // Nothing was asked of the other site, let alone written there, and the mirror keeps its
    // pages and its address.
    assert_eq!(setup.calls().0, Vec::<String>::new());
    assert!(setup.fake.take_writes().is_empty());
    assert_eq!(setup.text("SELECT source_url FROM wiki_page WHERE title = 'Guide'"), guide);
    assert_eq!(setup.admin.get("/confluence/imports").await[0]["baseUrl"], json!(came_from));

    // Into another space the other site's pages are imported.
    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC", "targetSpaceKey": "ACME" })).await["created"], 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_imported_with_the_api_token_syncs_through_a_connection_to_the_same_site() {
    let setup = setup().await;

    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);

    // The organization connects to the very site its API token reached.
    setup.through_atlassian_to(setup.fake.base_url.trim_end_matches("/wiki"));
    setup.fake.edit("4", "<p>More notes.</p>");

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["updated"], 1);

    let signed = setup.calls().1;

    assert!(!signed.is_empty() && signed.iter().all(|header| header == "Bearer at-1"), "{signed:?}");
    assert_eq!(setup.admin.get("/confluence/imports").await[0]["baseUrl"], json!(setup.fake.base_url));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_not_connected_keeps_its_api_token() {
    let setup = setup().await;

    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);

    let (addresses, signed) = setup.calls();

    assert!(addresses.iter().all(|path| path.starts_with("/wiki/rest/api/")), "{addresses:?}");
    assert!(signed.iter().all(|header| header == BASIC));
    assert_eq!(setup.text("SELECT source_url FROM wiki_page WHERE title = 'Guide'"), Some(format!("{}/spaces/DOC/pages/2", setup.fake.base_url)));
    assert_eq!(setup.admin.get("/confluence/settings").await["source"], "token");
}

#[tokio::test(flavor = "multi_thread")]
async fn confluence_data_center_keeps_its_address_and_token_whatever_the_atlassian_connection() {
    let setup = setup().await;

    setup.fake.with(|upstream| upstream.accepts = "Bearer pat-abcdef".to_string());
    setup.admin.put("/confluence/settings", json!({ "baseUrl": setup.fake.base_url, "email": "", "token": "pat-abcdef" })).await;
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", "");

    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);

    let (addresses, signed) = setup.calls();

    assert!(addresses.iter().all(|path| path.starts_with("/wiki/rest/api/")), "{addresses:?}");
    assert!(signed.iter().all(|header| header == "Bearer pat-abcdef"));
    assert_eq!(setup.renewals(), 0);
    assert_eq!(setup.admin.get("/confluence/settings").await["source"], "server");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_granted_less_of_confluence_keeps_the_api_token_and_says_what_to_reconnect_for() {
    let setup = setup().await;

    // Connected before the app asked to read whole pages: Atlassian granted the scopes asked then.
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &all_but(&["read:confluence-content.all"]));

    let settings = setup.admin.get("/confluence/settings").await;

    assert_eq!((settings["source"].as_str(), settings["configured"].as_bool()), (Some("token"), Some(true)));
    assert_eq!(settings["missingScopes"], json!(["read:confluence-content.all"]));

    // With its API token Confluence still works, the way it did before the connection.
    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
    assert!(setup.calls().1.iter().all(|header| header == BASIC));
    assert_eq!(setup.renewals(), 0);

    // Without one, every call says what an owner connects again for, not "set the token".
    let cleared = setup.admin.put("/confluence/settings", json!({ "baseUrl": setup.fake.base_url, "email": EMAIL, "clearToken": true })).await;

    assert_eq!((cleared["source"].as_str(), cleared["configured"].as_bool()), (Some("none"), Some(false)));
    assert_eq!(cleared["missingScopes"], json!(["read:confluence-content.all"]));

    for (method, path, body) in [
        (Method::POST, "/confluence/test", None),
        (Method::GET, "/confluence/spaces", None),
        (Method::POST, "/confluence/import", import()),
        (Method::POST, "/confluence/imports/DOC/sync", None),
    ] {
        let (status, message) = setup.admin.refused(method.clone(), path, body).await;

        assert_eq!(
            (status, message.as_str()),
            (StatusCode::CONFLICT, "Reconnect to Atlassian to grant what Confluence needs now: read:confluence-content.all"),
            "{method} {path}"
        );
    }

    assert_eq!(setup.calls().0, Vec::<String>::new());

    // Connected again with everything granted, Confluence goes through the connection.
    setup.through_atlassian();
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &SCOPES.join(" "));

    assert_eq!(setup.admin.post("/confluence/test", json!({})).await["ok"], true);
    assert_eq!(setup.admin.get("/confluence/settings").await["missingScopes"], json!([]));
    assert!(setup.calls().1.iter().all(|header| header == "Bearer at-1"));
}

const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";
const NO_WRITE_SCOPE: &str = "Reconnect to Atlassian to grant what Confluence needs now: write:confluence-content";

impl Setup {
    /// The space DOC imported however Confluence is reached now, switched to two-way sync, synced
    /// so its pages open for editing, and its page Home edited here. Nothing asked of Confluence
    /// since, no token renewed.
    async fn two_way_with_an_edit(&self) {
        assert_eq!(self.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
        self.admin.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
        self.admin.post("/confluence/imports/DOC/sync", json!({})).await;
        edit_page(&self.admin, "Home", "Edited **here**.").await;
        self.calls();
        self.fake.take_writes();
        self.atlassian.state().refresh_requests = 0;
    }

    /// The changes of a page the fake was sent since the last call, as (path, Authorization).
    fn puts(&self) -> Vec<(String, String)> {
        self.fake.with(|upstream| upstream.requests.iter().filter(|request| request.0.starts_with("PUT ")).map(|request| (request.0.clone(), request.3.clone())).collect())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_goes_back_through_atlassian_to_the_sites_api_with_the_connections_token_renewed_once() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_an_edit().await;

    // The token runs out between the read of the page and its change: the change is rejected once,
    // the token renewed, and the change sent again with the renewed one.
    let stand_in = setup.atlassian.clone();
    let seen = Arc::new(AtomicUsize::new(0));

    setup.take_bearers(Arc::new(move |token: &str| {
        if seen.fetch_add(1, Ordering::SeqCst) == 1 {
            stand_in.state().access_tokens.push("ran-out".to_string());
        }

        stand_in.state().access_tokens.last().is_some_and(|latest| latest == token)
    }));

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone(), report["failed"].clone()), (Some(1), json!([]), json!([])), "{report}");
    assert_eq!(setup.puts(), [("PUT /rest/api/content/1".to_string(), "Bearer at-1".to_string()), ("PUT /rest/api/content/1".to_string(), "Bearer at-2".to_string())]);
    assert_eq!(setup.renewals(), 1);

    let (addresses, signed) = setup.calls();

    assert!(addresses.iter().all(|path| path.starts_with("/ex/confluence/cloud-acme/wiki/rest/api/")), "{addresses:?}");
    assert!(addresses.contains(&"/ex/confluence/cloud-acme/wiki/rest/api/content/1".to_string()), "{addresses:?}");
    assert!(signed.iter().all(|header| header.starts_with("Bearer at-")), "{signed:?}");

    let writes = setup.fake.take_writes();

    assert_eq!(writes.len(), 1, "taken once, after the renewal");
    assert_eq!((writes[0].0.as_str(), writes[0].1["version"]["number"].as_i64()), ("1", Some(2)));
    assert_eq!(setup.fake.page("1").0, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_change_through_atlassian_is_a_conflict_and_never_renews_the_token() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_an_edit().await;
    setup.fake.with(|upstream| upstream.edited_after_read.push(("1".to_string(), "<p>Changed meanwhile.</p>".to_string())));

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;
    let conflicts: Vec<(String, String)> = report["conflicts"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|entry| (entry["title"].as_str().unwrap().to_string(), entry["reason"].as_str().unwrap().to_string()))
        .collect();

    assert_eq!((report["pushed"].as_i64(), conflicts), (Some(0), vec![("Home".to_string(), CONFLICT.to_string())]), "{report}");
    // Sent once, refused as stale, and not taken for a rejected token.
    assert_eq!(setup.puts(), [("PUT /rest/api/content/1".to_string(), "Bearer at-1".to_string())]);
    assert_eq!(setup.renewals(), 0);
    assert!(setup.fake.take_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_not_granted_to_write_to_confluence_sends_nothing_and_says_to_reconnect() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_an_edit().await;

    // The organization is connected again by a grant made before the app wrote pages back, and
    // the API token is gone from the settings.
    setup.admin.put("/confluence/settings", json!({ "baseUrl": setup.fake.base_url, "email": EMAIL, "clearToken": true })).await;
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &all_but(&["write:confluence-content"]));
    setup.calls();

    assert_eq!(setup.admin.get("/confluence/settings").await["missingScopes"], json!(["write:confluence-content"]));

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/imports/DOC/sync", None).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, NO_WRITE_SCOPE));
    assert_eq!(setup.calls().0, Vec::<String>::new(), "nothing is read from Confluence, let alone written");
    assert!(setup.fake.take_writes().is_empty());
    assert_eq!(setup.renewals(), 0);
    assert_eq!(setup.fake.page("1"), (1, "<p>Welcome to the docs.</p>".to_string()));

    // Granted again, the edit goes.
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &SCOPES.join(" "));

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["pushed"], 1);
    assert_eq!(setup.fake.take_writes().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_way_mirror_imported_with_the_api_token_is_pushed_through_a_connection_to_the_same_site() {
    let setup = setup().await;

    setup.two_way_with_an_edit().await;

    // The organization connects to the very site its API token reached.
    setup.through_atlassian_to(setup.fake.base_url.trim_end_matches("/wiki"));

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["pushed"], 1);
    assert_eq!(setup.puts(), [("PUT /rest/api/content/1".to_string(), "Bearer at-1".to_string())]);
    assert!(setup.calls().0.iter().all(|path| path.starts_with("/ex/confluence/cloud-acme/wiki/rest/api/")));
    assert_eq!(setup.fake.take_writes().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_way_mirror_imported_through_the_connection_is_not_pushed_with_the_api_token_to_another_address() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_an_edit().await;

    // The organization's connection goes, leaving the API token for the address in the settings,
    // which is another site than the one the space was imported from.
    setup.app.db.write(|tx| hub_app::services::atlassian::disconnect(tx, &hub_app::Actor::system("tests"), FIRST_ORG)).unwrap();

    let refusal = format!(
        "The space DOC was imported from {SITE}/wiki, and the organization's Confluence is now {}, so it cannot be synced both ways; reach {SITE}/wiki again, or switch two-way sync off",
        setup.fake.base_url
    );
    let (status, message) = setup.admin.refused(Method::POST, "/confluence/imports/DOC/sync", None).await;

    assert_eq!((status, message), (StatusCode::CONFLICT, refusal));
    assert_eq!(setup.calls().0, Vec::<String>::new());
    assert!(setup.fake.take_writes().is_empty());
}

// ---- Pages created and moved to the trash through the connection (TEAM-58) ----

const TITLE_TAKEN: &str = "Confluence already has another page with this title in the space; rename this page to create it there";

/// The id here of the page `title` of the space DOC.
async fn page_id(client: &Client, title: &str) -> Value {
    let nodes = client.get("/wiki/spaces/DOC/tree").await;

    nodes.as_array().unwrap().iter().find(|node| node["title"] == title).unwrap_or_else(|| panic!("no page \"{title}\" in {nodes}"))["id"].clone()
}

fn entries(list: &Value) -> Vec<(String, String)> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|entry| (entry["title"].as_str().unwrap().to_string(), entry["reason"].as_str().unwrap().to_string()))
        .collect()
}

impl Setup {
    /// The space DOC imported however Confluence is reached now and switched to two-way sync, a
    /// page Setup made here under Home, and the page Archive deleted here with "also move it to
    /// the Confluence trash". Nothing asked of Confluence since, no token renewed.
    async fn two_way_with_a_create_and_a_trash(&self) {
        assert_eq!(self.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
        self.admin.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
        self.admin.post("/confluence/imports/DOC/sync", json!({})).await;

        let home = page_id(&self.admin, "Home").await;
        self.admin.post("/wiki/spaces/DOC/pages", json!({ "title": "Setup", "body": "Install **it**.", "parentId": home })).await;

        let archive = page_id(&self.admin, "Archive").await;
        let (status, answer) = self.admin.send(Method::DELETE, &format!("/wiki/pages/{archive}?recursive=true&trash=true"), None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        self.calls();
        self.fake.take_creates();
        self.fake.take_deletes();
        self.atlassian.state().refresh_requests = 0;
    }

    /// The pages the fake was sent to create or move to the trash since requests were last
    /// drained, as (request, Authorization).
    fn creates_and_trashes(&self) -> Vec<(String, String)> {
        self.fake.with(|upstream| {
            upstream
                .requests
                .iter()
                .filter(|request| request.0.starts_with("POST ") || request.0.starts_with("DELETE "))
                .map(|request| (request.0.clone(), request.3.clone()))
                .collect()
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_made_here_and_one_deleted_go_through_atlassian_to_the_sites_api_each_renewing_the_token_once() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_a_create_and_a_trash().await;

    // The token runs out just before the move to the trash, and again just before the create:
    // each is rejected once, the token renewed, and the request sent again with the renewed one.
    // The sync sends the move to the trash first, then looks for the title, then creates.
    let stand_in = setup.atlassian.clone();
    let seen = Arc::new(AtomicUsize::new(0));

    setup.take_bearers(Arc::new(move |token: &str| {
        match seen.fetch_add(1, Ordering::SeqCst) {
            0 => stand_in.state().access_tokens.push("ran-out".to_string()),
            3 => stand_in.state().access_tokens.push("ran-out-again".to_string()),
            _ => {}
        }

        stand_in.state().access_tokens.last().is_some_and(|latest| latest == token)
    }));

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    assert_eq!(
        (report["trashed"].as_i64(), report["createdRemote"].as_i64(), report["refused"].clone(), report["failed"].clone()),
        (Some(1), Some(1), json!([]), json!([])),
        "{report}"
    );
    assert_eq!(
        setup.creates_and_trashes(),
        [
            ("DELETE /rest/api/content/5".to_string(), "Bearer at-1".to_string()),
            ("DELETE /rest/api/content/5".to_string(), "Bearer at-2".to_string()),
            ("POST /rest/api/content".to_string(), "Bearer at-2".to_string()),
            ("POST /rest/api/content".to_string(), "Bearer at-3".to_string()),
        ]
    );
    assert_eq!(setup.renewals(), 2, "once for each request rejected");

    let (addresses, signed) = setup.calls();

    assert!(addresses.iter().all(|path| path.starts_with("/ex/confluence/cloud-acme/wiki/rest/api/")), "{addresses:?}");
    assert!(addresses.contains(&"/ex/confluence/cloud-acme/wiki/rest/api/content/5".to_string()), "{addresses:?}");
    assert!(addresses.contains(&"/ex/confluence/cloud-acme/wiki/rest/api/content".to_string()), "{addresses:?}");
    assert!(signed.iter().all(|header| header.starts_with("Bearer at-")), "{signed:?}");

    // Moved to the trash once, never purged; created once, under Home's Confluence page.
    assert_eq!(setup.fake.take_deletes(), [("5".to_string(), String::new())]);
    assert!(setup.fake.in_trash("5"));

    let creates = setup.fake.take_creates();

    assert_eq!(creates.len(), 1, "taken once, after the renewal");
    assert_eq!((creates[0].1["title"].as_str(), creates[0].1["ancestors"].clone()), (Some("Setup"), json!([{ "id": "1" }])));

    // The page here mirrors it now, with a link to the site, not to the API.
    let made = setup.admin.get(&format!("/wiki/pages/{}", page_id(&setup.admin, "Setup").await)).await;

    assert_eq!(made["sourceId"].as_str(), Some(creates[0].0.as_str()));
    assert!(made["sourceUrl"].as_str().unwrap().starts_with(&format!("{SITE}/wiki/")), "{made}");
    assert_eq!(setup.text("SELECT source_id FROM wiki_deleted"), None, "gone once in the trash");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_create_or_a_move_to_the_trash_confluence_refuses_as_a_conflict_through_atlassian_is_refused_and_never_renews_the_token() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_a_create_and_a_trash().await;
    setup.fake.with(|upstream| {
        upstream.post_failures.push((409, false));
        upstream.delete_failures.push(409);
    });

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64()), (Some(0), Some(0)), "{report}");
    assert_eq!(entries(&report["refused"]), [("Setup".to_string(), TITLE_TAKEN.to_string())]);
    assert_eq!(entries(&report["failed"]), [("Archive".to_string(), "Confluence answered with status 409".to_string())]);
    // Each sent once, refused, and not taken for a rejected token.
    assert_eq!(
        setup.creates_and_trashes(),
        [("DELETE /rest/api/content/5".to_string(), "Bearer at-1".to_string()), ("POST /rest/api/content".to_string(), "Bearer at-1".to_string())]
    );
    assert_eq!(setup.renewals(), 0);
    assert!(setup.fake.take_creates().is_empty());
    assert_eq!(setup.fake.titled("Setup"), None);
    assert!(!setup.fake.in_trash("5"));

    // Both wait for the next sync, which takes them.
    assert_eq!(setup.text("SELECT source_id FROM wiki_deleted WHERE trash = 1").as_deref(), Some("5"));
    assert_eq!(setup.text("SELECT CAST(COUNT(*) AS TEXT) FROM confluence_create").as_deref(), Some("1"));
    setup.calls();

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64(), report["failed"].clone()), (Some(1), Some(1), json!([])), "{report}");
    assert!(setup.fake.in_trash("5"));
    assert!(setup.fake.titled("Setup").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_not_granted_to_write_to_confluence_creates_and_trashes_nothing_and_says_to_reconnect() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_a_create_and_a_trash().await;
    setup.admin.put("/confluence/settings", json!({ "baseUrl": setup.fake.base_url, "email": EMAIL, "clearToken": true })).await;
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &all_but(&["write:confluence-content"]));
    setup.calls();

    let (status, message) = setup.admin.refused(Method::POST, "/confluence/imports/DOC/sync", None).await;

    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, NO_WRITE_SCOPE));
    assert_eq!(setup.calls().0, Vec::<String>::new(), "nothing is sent to Confluence");
    assert!(setup.fake.take_creates().is_empty());
    assert!(setup.fake.take_deletes().is_empty());
    assert_eq!(setup.renewals(), 0);
    assert!(!setup.fake.in_trash("5"));
    assert_eq!(setup.fake.titled("Setup"), None);

    // Granted again, both go.
    setup.connect(FIRST_ORG, CLOUD_ID, SITE, "at-1", &SCOPES.join(" "));

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64()), (Some(1), Some(1)), "{report}");
}

const NOT_FOUND: &str = "Confluence has nothing at that address; check the address and the space key";
const NO_DELETE: &str = "Confluence refused to move the page to the trash; the token's account may not be allowed to delete it";

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_site_without_confluence_says_so_and_names_the_site_instead_of_asking_for_an_address() {
    let setup = setup().await;

    setup.through_atlassian();
    // The site has Jira only: Atlassian finds nothing of Confluence under its cloud id.
    setup.serve("cloud-of-another-site", Arc::new(|_: &str| true));

    let no_confluence = format!("The connected Atlassian site {SITE} has no Confluence; add Confluence to that site, or connect a site that has it");

    assert_eq!(setup.admin.post("/confluence/test", json!({})).await, json!({ "ok": false, "message": no_confluence }));
    assert_eq!(setup.admin.refused(Method::GET, "/confluence/spaces", None).await, (StatusCode::BAD_GATEWAY, no_confluence));
    assert_eq!(
        setup.admin.refused(Method::POST, "/confluence/import", import()).await,
        (StatusCode::BAD_GATEWAY, format!("The connected Atlassian site {SITE} has no Confluence space DOC"))
    );

    let (addresses, _) = setup.calls();

    assert!(!addresses.is_empty() && addresses.iter().all(|path| path.starts_with(&format!("/ex/confluence/{CLOUD_ID}/wiki/rest/api/"))), "{addresses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_the_connected_site_does_not_have_is_named_with_the_site_not_an_address_to_check() {
    let setup = setup().await;

    setup.through_atlassian();

    assert_eq!(
        setup.admin.refused(Method::POST, "/confluence/import", Some(json!({ "spaceKey": "NOPE" }))).await,
        (StatusCode::BAD_GATEWAY, format!("The connected Atlassian site {SITE} has no Confluence space NOPE"))
    );
    // The site itself has Confluence: the check and the spaces say so.
    assert_eq!(setup.admin.post("/confluence/test", json!({})).await["ok"], true);
    assert_eq!(setup.admin.get("/confluence/spaces").await, json!([{ "key": "DOC", "name": "Documentation" }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_where_no_confluence_lives_still_asks_to_check_the_address_and_the_space_key() {
    let setup = setup().await;

    // Not connected: the address and API token of the settings, pointing where nothing answers.
    setup.admin.put("/confluence/settings", json!({ "baseUrl": format!("{}/nothing-here", setup.fake.base_url), "email": EMAIL, "token": TOKEN })).await;

    assert_eq!(setup.admin.post("/confluence/test", json!({})).await, json!({ "ok": false, "message": NOT_FOUND }));
    assert_eq!(setup.admin.refused(Method::GET, "/confluence/spaces", None).await, (StatusCode::BAD_GATEWAY, NOT_FOUND.to_string()));

    // At the right address, a space Confluence does not have is that same message.
    setup.admin.put("/confluence/settings", json!({ "baseUrl": setup.fake.base_url, "email": EMAIL, "token": TOKEN })).await;

    assert_eq!(
        setup.admin.refused(Method::POST, "/confluence/import", Some(json!({ "spaceKey": "NOPE" }))).await,
        (StatusCode::BAD_GATEWAY, NOT_FOUND.to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_gone_from_the_connected_site_is_said_without_an_address_and_one_already_in_the_trash_is_done() {
    let setup = setup().await;

    setup.through_atlassian();
    assert_eq!(setup.admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await["created"], 5);
    setup.admin.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
    setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

    // Notes edited here and Archive deleted here, while someone moved both to the trash in Confluence.
    edit_page(&setup.admin, "Notes", "Edited **here**.").await;

    let archive = page_id(&setup.admin, "Archive").await;
    let (status, answer) = setup.admin.send(Method::DELETE, &format!("/wiki/pages/{archive}?recursive=true&trash=true"), None).await;

    assert_eq!(status, StatusCode::OK, "{answer}");
    setup.fake.with(|upstream| {
        for id in ["4", "5"] {
            let index = upstream.pages.iter().position(|page| page.id == id).unwrap();
            let page = upstream.pages.remove(index);

            upstream.trashed.push(page);
        }
    });

    let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;
    let failed: Vec<(String, String)> = report["failed"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|entry| (entry["title"].as_str().unwrap_or("").to_string(), entry["reason"].as_str().unwrap_or("").to_string()))
        .collect();

    assert_eq!(report["trashed"], 1, "{report}");
    assert_eq!(
        failed,
        [(
            "Notes".to_string(),
            "Confluence on the connected Atlassian site does not have that page or space, or does not show it to the account that connected".to_string()
        )],
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_the_trash_refused_as_not_found_through_atlassian_while_the_page_is_still_there_says_it_may_not_be_deleted() {
    let setup = setup().await;

    setup.through_atlassian();
    setup.two_way_with_a_create_and_a_trash().await;

    // Confluence Cloud answers 404 to a delete the connected account may not make, as it does 403.
    for status in [403, 404] {
        setup.fake.with(|upstream| upstream.delete_failures.push(status));

        let report = setup.admin.post("/confluence/imports/DOC/sync", json!({})).await;

        assert_eq!((report["trashed"].as_i64(), entries(&report["failed"])), (Some(0), vec![("Archive".to_string(), NO_DELETE.to_string())]), "{status}: {report}");
        assert_eq!(setup.fake.take_deletes().len(), 1, "{status}");
        assert!(!setup.fake.in_trash("5"), "{status}");
    }

    assert_eq!(setup.admin.post("/confluence/imports/DOC/sync", json!({})).await["trashed"], 1);
    assert!(setup.fake.in_trash("5"));
}
