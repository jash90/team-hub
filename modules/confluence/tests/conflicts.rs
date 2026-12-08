//! Conflicts of two-way sync (TEAM-58): a page edited here that Confluence changed too is shown
//! with both versions to whoever may see it, and an owner chooses which one stays.

mod common;

use axum::http::{Method, StatusCode};
use common::{person, person_in, test_app, Client, Fake};
use hub_app::db::{query_all, query_one};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::{App, Module};
use hub_core::Role;
use hub_mod_confluence::{running, ConfluenceModule};
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";
const EMAIL: &str = "anna@example.com";
const TOKEN: &str = "api-token-1234";

const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";
const FORMATTING: &str = "Confluence formats this page in ways the wiki cannot keep (such as underline, colour or alignment); edit it in Confluence";
const NO_CONFLICT: &str = "This page has no conflict with Confluence to resolve";
const CHANGED: &str = "The conflict changed since it was shown, as a sync read Confluence again; look at both versions again";
const UNREAD: &str = "Confluence's version of this page could not be read; sync the space again to compare both versions";
const NOT_KEPT: &str = "Confluence has elements on this page that the copy here does not keep, so these edits cannot be sent; detach the page to keep them here";
const MISSING: &str = "Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or detach the page";
const OTHER_SITE: &str = "The organization now reaches another Confluence site than the one this page came from; sync the space first";
const ONE_WAY: &str =
    "This space is not synced both ways with Confluence, so the edits made here cannot go there; switch two-way sync on first, or keep Confluence's version";
const SYNCING: &str = "The space DOC is being synced with Confluence; resolve the conflict once that is done";
const RESOLVING: &str = "Someone is resolving a conflict of a page in the space DOC with Confluence; try again once that is done";
const TOC: &str = r#"<ac:structured-macro ac:name="toc" ac:schema-version="1" />"#;

/// An application with an owner, a member, and the space DOC imported from a fake Confluence and
/// synced both ways.
async fn two_way_space(pages: &[(&str, &str, &str)]) -> (App, Client, Client, Fake) {
    let app = test_app();
    let owner = person(&app, "Ada Admin", Role::Admin);
    let member = person(&app, "Ewa Editor", Role::Member);
    let fake = Fake::start(BASIC).await;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));

    for (id, title, storage) in pages {
        fake.add(id, title, None, storage);
    }

    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    owner.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
    owner.post("/confluence/imports/DOC/sync", json!({})).await;
    fake.take_requests();

    (app, owner, member, fake)
}

async fn page(client: &Client, title: &str) -> Value {
    let nodes = client.get("/wiki/spaces/DOC/tree").await;
    let id = nodes.as_array().unwrap().iter().find(|node| node["title"] == title).unwrap_or_else(|| panic!("no page \"{title}\" in {nodes}"))["id"]
        .as_i64()
        .unwrap();

    client.get(&format!("/wiki/pages/{id}")).await
}

async fn edit(client: &Client, title: &str, body: &str) -> i64 {
    let current = page(client, title).await;

    client.patch(&format!("/wiki/pages/{}", current["id"]), json!({ "body": body, "baseVersion": current["version"] })).await["id"].as_i64().unwrap()
}

async fn sync(owner: &Client) -> Value {
    owner.post("/confluence/imports/DOC/sync", json!({})).await
}

/// Edits a page here and in Confluence, and syncs: the page is held as a conflict.
async fn conflict_on(owner: &Client, member: &Client, fake: &Fake, (id, title): (&str, &str), here: &str, there: &str) -> i64 {
    let page_id = edit(member, title, here).await;
    fake.edit(id, there);
    let report = sync(owner).await;
    assert!(report["conflicts"].as_array().unwrap().iter().any(|held| held["pageId"] == page_id && held["reason"] == CONFLICT), "{report}");

    page_id
}

fn conflict_path(page_id: i64) -> String {
    format!("/confluence/pages/{page_id}/conflict")
}

async fn resolve(owner: &Client, page_id: i64, keep: &str, remote_version: i64) -> Value {
    owner.post(&conflict_path(page_id), json!({ "keep": keep, "remoteVersion": remote_version })).await
}

/// What is recorded about a page's edits that were not sent: state, base and remote version.
fn held(app: &App, page_id: i64) -> Option<(String, i64, Option<i64>)> {
    app.read(|connection| {
        query_one(connection, "SELECT state, base_version, remote_version FROM confluence_push WHERE page_id = ?1", [page_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
    })
    .unwrap()
}

/// The audit entries of resolved conflicts, oldest first.
fn resolutions(app: &App) -> Vec<Value> {
    app.read(|connection| {
        query_all(
            connection,
            "SELECT json_object('kind', kind, 'actorId', actor_id, 'actorName', actor_name, 'target', target_label, 'detail', json(detail))
             FROM org_audit WHERE json_extract(detail, '$.conflictKept') IS NOT NULL ORDER BY id",
            [],
            |row| row.get::<_, String>(0),
        )
    })
    .unwrap()
    .into_iter()
    .map(|text| serde_json::from_str(&text).unwrap())
    .collect()
}

fn lock_of(page: &Value) -> (Option<bool>, Option<String>) {
    (page["locked"].as_bool(), page["lockedReason"].as_str().map(String::from))
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_confluences_version_stores_it_over_the_edits_which_stay_in_the_history() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;
    // Two saves here; Confluence's version adds a macro, whose storage the copy here did not have.
    edit(&member, "Home", "First edit here.").await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", &format!("{TOC}<p>Changed in Confluence.</p>")).await;

    // Everyone who may see the page compares both versions; only an owner may resolve.
    let shown = member.get(&conflict_path(home)).await;
    assert_eq!(
        (shown["baseVersion"].as_i64(), shown["remoteVersion"].as_i64(), shown["localVersion"].as_i64(), shown["localBody"].as_str()),
        (Some(1), Some(2), Some(3), Some("Edited here.")),
        "{shown}"
    );
    assert!(shown["remoteBody"].as_str().unwrap().contains("Changed in Confluence."), "{shown}");
    assert_eq!((shown["editors"].clone(), shown["foundBy"].clone(), shown["canResolve"].clone(), shown["twoWay"].clone()), (json!(["Ewa Editor"]), json!("Ada Admin"), json!(false), json!(true)));
    let lines = shown["lines"].as_array().unwrap();
    assert!(lines.iter().any(|line| line["kind"] == "added" && line["text"] == "Edited here."), "{shown}");
    assert!(lines.iter().any(|line| line["kind"] == "removed" && line["text"].as_str().unwrap().contains("Changed in Confluence.")), "{shown}");
    assert_eq!(owner.get(&conflict_path(home)).await["canResolve"], true);

    // The macro is not one the copy here keeps, so the next sync would refuse the edits on top of
    // Confluence's version: they cannot be kept, and the conflict stays for Confluence's version.
    assert_eq!(shown["editsRefused"], NOT_KEPT);
    assert_eq!(owner.refused(Method::POST, &conflict_path(home), Some(json!({ "keep": "team-hub", "remoteVersion": 2 }))).await, (StatusCode::CONFLICT, NOT_KEPT.to_string()));
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(2))));
    assert_eq!(lock_of(&page(&member, "Home").await).0, Some(true));
    assert_eq!(member.get(&conflict_path(home)).await["remoteVersion"], 2);

    let resolved = resolve(&owner, home, "confluence", 2).await;
    assert_eq!(resolved, json!({ "pageId": home, "kept": "confluence", "version": 4, "editsVersion": 3, "sourceVersion": 2 }));
    assert!(fake.take_writes().is_empty(), "nothing goes to Confluence");

    // Confluence's version is the page now, open for editing; the edits stay in its history.
    let now = page(&member, "Home").await;
    assert!(now["body"].as_str().unwrap().contains("Changed in Confluence.") && now["body"].as_str().unwrap().contains("confluence-locked:toc:"), "{now}");
    assert_eq!((now["version"].as_i64(), now["sourceVersion"].as_i64()), (Some(4), Some(2)));
    assert_eq!(lock_of(&now), (Some(false), None));
    assert_eq!(member.get(&format!("/wiki/pages/{home}/revisions/3")).await["body"], "Edited here.");
    let revision = member.get(&format!("/wiki/pages/{home}/revisions/4")).await;
    assert_eq!(revision["message"], "Version 2 from Confluence, kept by Ada Admin in place of the edits made here");
    assert_eq!(held(&app, home), None);
    assert_eq!(member.get(&conflict_path(home)).await, Value::Null);
    let synced: i64 = app.read(|connection| Ok(connection.query_row("SELECT synced_version FROM wiki_page WHERE id = ?1", [home], |row| row.get(0))?)).unwrap();
    assert_eq!(synced, 4, "Confluence's version holds no edits to send");

    // A sync sends nothing and fetches nothing new.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone(), report["refused"].clone()), (Some(0), json!([]), json!([])), "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(page(&member, "Home").await["version"], 4);

    // The macro's storage came with the version: the next edit goes back with it.
    edit(&member, "Home", &format!("{}\n\nMore here.", now["body"].as_str().unwrap())).await;
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["refused"].clone()), (Some(1), json!([])), "{report}");
    let writes = fake.take_writes();
    assert_eq!(writes[0].1["version"]["number"], 3);
    assert!(writes[0].1["body"]["storage"]["value"].as_str().unwrap().contains(TOC), "{writes:?}");

    // A version Confluence has that the wiki cannot keep leaves the page locked, as a sync does.
    let guide = conflict_on(&owner, &member, &fake, ("2", "Guide"), "Guide edited here.", "<p><u>Underlined</u> there.</p>").await;
    assert_eq!(member.get(&conflict_path(guide)).await["editsRefused"], FORMATTING);
    assert_eq!(owner.refused(Method::POST, &conflict_path(guide), Some(json!({ "keep": "team-hub", "remoteVersion": 2 }))).await, (StatusCode::CONFLICT, FORMATTING.to_string()));
    assert_eq!(held(&app, guide), Some(("conflict".to_string(), 1, Some(2))));
    resolve(&owner, guide, "confluence", 2).await;
    assert_eq!(lock_of(&page(&member, "Guide").await), (Some(true), Some(FORMATTING.to_string())));

    // Each resolution is in the organization's audit log, under the owner's name.
    let log = resolutions(&app);
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(
        log[0],
        json!({
            "kind": "settings.changed",
            "actorId": owner.user.id,
            "actorName": "Ada Admin",
            "target": "confluence",
            "detail": { "space": "DOC", "page": "Home", "conflictKept": "Confluence", "confluenceVersion": 2 },
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_team_hubs_version_sends_it_with_the_next_sync_on_top_of_the_version_shown() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;
    // Home is saved twice here.
    edit(&member, "Home", "Home first edited here.").await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Home edited here.", "<p>Home changed there.</p>").await;
    let guide = conflict_on(&owner, &member, &fake, ("2", "Guide"), "Guide edited here.", "<p>Guide changed there.</p>").await;

    for (page_id, version) in [(home, 3), (guide, 2)] {
        assert_eq!(owner.get(&conflict_path(page_id)).await["editsRefused"], Value::Null);
        let resolved = resolve(&owner, page_id, "team-hub", 2).await;
        assert_eq!(resolved, json!({ "pageId": page_id, "kept": "team-hub", "version": version, "editsVersion": version, "sourceVersion": 2 }));
        assert_eq!(held(&app, page_id), None);
    }
    assert!(fake.take_writes().is_empty(), "nothing is sent before the sync");

    // The page keeps its edits, open again, now on top of the version shown.
    let now = page(&member, "Home").await;
    assert_eq!((now["body"].as_str(), now["version"].as_i64(), now["sourceVersion"].as_i64()), (Some("Home edited here."), Some(3), Some(2)));
    assert_eq!(lock_of(&now), (Some(false), None));

    // Confluence changes Guide again before the sync.
    fake.edit("2", "<p>Guide changed there again.</p>");
    let report = sync(&owner).await;
    assert_eq!(report["pushed"], 1, "{report}");
    let conflicts: Vec<&str> = report["conflicts"].as_array().unwrap().iter().map(|held| held["title"].as_str().unwrap()).collect();
    assert_eq!(conflicts, ["Guide"], "{report}");

    // Home went on top of the version shown, with its editor's name.
    let writes = fake.take_writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].0, "1");
    assert_eq!(writes[0].1["version"]["number"], 3);
    assert_eq!(writes[0].1["version"]["message"], "Edited in team-hub by Ewa Editor");
    assert!(writes[0].1["body"]["storage"]["value"].as_str().unwrap().contains("Home edited here."));
    assert_eq!(fake.page("1").0, 3);
    assert_eq!(page(&member, "Home").await["sourceVersion"], 3);

    // Guide is held again, against the version Confluence has now, and nothing was overwritten.
    assert_eq!(held(&app, guide), Some(("conflict".to_string(), 2, Some(3))));
    assert_eq!(fake.page("2"), (3, "<p>Guide changed there again.</p>".to_string()));
    let guide_now = page(&member, "Guide").await;
    assert_eq!((guide_now["body"].as_str(), guide_now["locked"].as_bool()), (Some("Guide edited here."), Some(true)));
    assert_eq!(member.get(&conflict_path(guide)).await["remoteVersion"], 3);

    let log = resolutions(&app);
    assert_eq!(log.iter().map(|entry| entry["detail"]["conflictKept"].as_str().unwrap()).collect::<Vec<_>>(), ["team-hub", "team-hub"], "{log:#?}");
    assert_eq!(log[0]["actorId"], owner.user.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_owners_resolve_and_another_organization_or_a_frozen_one_cannot() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", "<p>Changed there.</p>").await;
    let untouched = || held(&app, home) == Some(("conflict".to_string(), 1, Some(2)));
    let body = |keep: &str, version: i64| Some(json!({ "keep": keep, "remoteVersion": version }));

    // A member compares, but does not resolve.
    assert_eq!(member.get(&conflict_path(home)).await["canResolve"], false);
    for keep in ["confluence", "team-hub"] {
        assert_eq!(member.refused(Method::POST, &conflict_path(home), body(keep, 2)).await.0, StatusCode::FORBIDDEN);
    }
    assert!(untouched());

    // Another organization's owner finds no such page.
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let other = person_in(&app, 2, "Olga Other", Role::Admin);
    other.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    assert_eq!(other.send(Method::GET, &conflict_path(home), None).await.0, StatusCode::NOT_FOUND);
    for keep in ["confluence", "team-hub"] {
        assert_eq!(other.refused(Method::POST, &conflict_path(home), body(keep, 2)).await.0, StatusCode::NOT_FOUND);
    }
    assert!(untouched());

    // Only the comparison that was shown is resolved.
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.refused(Method::POST, &conflict_path(home), body(keep, 1)).await, (StatusCode::CONFLICT, CHANGED.to_string()));
    }
    let guide = page(&member, "Guide").await["id"].as_i64().unwrap();
    assert_eq!(owner.get(&conflict_path(guide)).await, Value::Null);
    assert_eq!(owner.refused(Method::POST, &conflict_path(guide), body("team-hub", 1)).await, (StatusCode::CONFLICT, NO_CONFLICT.to_string()));

    // Confluence's version that could not be read cannot be chosen against.
    app.db.write(|tx| Ok(tx.execute("UPDATE confluence_push SET remote_version = NULL WHERE page_id = ?1", [home])?)).unwrap();
    assert_eq!(owner.refused(Method::POST, &conflict_path(home), body("confluence", 2)).await, (StatusCode::CONFLICT, UNREAD.to_string()));
    app.db.write(|tx| Ok(tx.execute("UPDATE confluence_push SET remote_version = 2 WHERE page_id = ?1", [home])?)).unwrap();

    // The edits made here go to Confluence only from a space synced both ways.
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": false })).await;
    assert_eq!(owner.get(&conflict_path(home)).await["twoWay"], false);
    assert_eq!(owner.refused(Method::POST, &conflict_path(home), body("team-hub", 2)).await, (StatusCode::CONFLICT, ONE_WAY.to_string()));
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
    assert!(untouched());

    // An organization waiting to be deleted can still be read, not changed.
    app.db.write(|tx| Ok(tx.execute("UPDATE organization SET deletion_requested_at = '2026-01-01', delete_after = '2099-01-08' WHERE id = 1", [])?)).unwrap();
    assert_eq!(owner.get(&conflict_path(home)).await["remoteVersion"], 2);
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.send(Method::POST, &conflict_path(home), body(keep, 2)).await.0, StatusCode::LOCKED);
    }
    assert!(untouched());
    assert!(fake.take_writes().is_empty());
    assert!(resolutions(&app).is_empty(), "nothing was resolved");
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_confluences_version_takes_what_it_has_then_from_its_own_site_also_in_a_one_way_space() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Home edited here.", "<p>Home changed there.</p>").await;
    let guide = conflict_on(&owner, &member, &fake, ("2", "Guide"), "Guide edited here.", "<p>Guide changed there.</p>").await;

    // Confluence changes Home again after the comparison was shown: its version then is kept.
    fake.edit("1", "<p>Home changed there again.</p>");
    let resolved = resolve(&owner, home, "confluence", 2).await;
    assert_eq!(resolved, json!({ "pageId": home, "kept": "confluence", "version": 3, "editsVersion": 2, "sourceVersion": 3 }));
    let now = page(&member, "Home").await;
    assert_eq!((now["body"].as_str(), now["sourceVersion"].as_i64()), (Some("Home changed there again."), Some(3)));

    // Synced one way, the space follows the site reached now, whose page of that id is another
    // page until a sync has stored it.
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": false })).await;
    let elsewhere = Fake::start(BASIC).await;
    owner.put("/confluence/settings", json!({ "baseUrl": elsewhere.base_url, "email": EMAIL, "token": TOKEN })).await;
    assert_eq!(owner.refused(Method::POST, &conflict_path(guide), Some(json!({ "keep": "confluence", "remoteVersion": 2 }))).await, (StatusCode::CONFLICT, OTHER_SITE.to_string()));
    assert_eq!(held(&app, guide), Some(("conflict".to_string(), 1, Some(2))));

    // Back on its own site, Confluence's version is kept, and locked as a one-way space keeps its pages.
    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    resolve(&owner, guide, "confluence", 2).await;
    let now = page(&member, "Guide").await;
    assert_eq!(now["body"], "Guide changed there.");
    assert_eq!(lock_of(&now), (Some(true), None));
    assert_eq!(held(&app, guide), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_version_of_confluences_that_could_not_be_read_is_never_shown_with_an_older_body() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", "<p>Changed there.</p>").await;
    assert_eq!(member.get(&conflict_path(home)).await["remoteBody"], "Changed there.");

    // Confluence changes the page again, and sends it without its body.
    fake.edit("1", "<p>Changed there again.</p>");
    fake.with(|upstream| upstream.without_body.push("1".to_string()));
    sync(&owner).await;
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(3))));

    let shown = member.get(&conflict_path(home)).await;
    assert_eq!((shown["remoteVersion"].as_i64(), shown["remoteBody"].clone()), (Some(3), Value::Null), "{shown}");
    // Nothing is compared line by line with a body that was not read: every line would read as
    // only here, as if Confluence's page were empty.
    assert_eq!(shown["lines"], json!([]), "{shown}");
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.refused(Method::POST, &conflict_path(home), Some(json!({ "keep": keep, "remoteVersion": 3 }))).await, (StatusCode::CONFLICT, UNREAD.to_string()));
    }
    assert!(fake.take_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_held_before_the_edits_were_checked_against_confluences_version_is_read_again_before_anyone_chooses() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", &format!("{TOC}<p>Changed there.</p>")).await;
    assert_eq!(member.get(&conflict_path(home)).await["editsRefused"], NOT_KEPT);

    // The conflict as it was held before the migration that checks the edits: nothing says they
    // could not go on top, and the body is an older version's, next to Confluence's version 2.
    let migration = ConfluenceModule.migrations().iter().find(|sql| sql.contains("ADD COLUMN edits_refused")).expect("the migration");
    app.db
        .write(|tx| {
            tx.execute_batch("ALTER TABLE confluence_push DROP COLUMN edits_refused")?;
            tx.execute("UPDATE confluence_push SET remote_body = 'Welcome to the docs.' WHERE page_id = ?1", [home])?;
            tx.execute_batch(migration)?;
            Ok(())
        })
        .unwrap();

    let shown = member.get(&conflict_path(home)).await;
    assert_eq!((shown["remoteVersion"].as_i64(), shown["remoteBody"].clone()), (Some(2), Value::Null), "{shown}");
    assert_eq!(shown["lines"], json!([]), "{shown}");
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.refused(Method::POST, &conflict_path(home), Some(json!({ "keep": keep, "remoteVersion": 2 }))).await, (StatusCode::CONFLICT, UNREAD.to_string()));
    }
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(2))));

    // The next sync reads Confluence's version again, and the edits cannot be kept on top of it.
    sync(&owner).await;
    let shown = member.get(&conflict_path(home)).await;
    let body = shown["remoteBody"].as_str().unwrap_or_else(|| panic!("no body in {shown}"));
    assert!(body.contains("Changed there.") && !body.contains("Welcome"), "{shown}");
    // Read again, the lines that differ are those of the body that was read.
    let lines = shown["lines"].as_array().unwrap();
    assert!(lines.iter().any(|line| line["kind"] == "removed" && line["text"].as_str().is_some_and(|text| text.contains("Changed there."))), "{shown}");
    assert_eq!(shown["editsRefused"], NOT_KEPT, "{shown}");
    assert_eq!(owner.refused(Method::POST, &conflict_path(home), Some(json!({ "keep": "team-hub", "remoteVersion": 2 }))).await, (StatusCode::CONFLICT, NOT_KEPT.to_string()));
    assert!(fake.take_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_switched_the_wiki_off_has_no_conflict_to_show_or_resolve() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", "<p>Changed there.</p>").await;
    app.db
        .write(|tx| {
            tx.execute("INSERT INTO project (key, name, org_id, created_at) VALUES ('WEB', 'Web', 1, '2026-01-01')", [])?;
            Ok(tx.execute("UPDATE wiki_space SET project_id = (SELECT id FROM project WHERE key = 'WEB') WHERE key = 'DOC'", [])?)
        })
        .unwrap();
    assert_eq!(owner.get(&conflict_path(home)).await["remoteVersion"], 2);

    app.db.write(|tx| Ok(tx.execute("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'wiki' FROM project WHERE key = 'WEB'", [])?)).unwrap();
    assert_eq!(owner.send(Method::GET, &conflict_path(home), None).await.0, StatusCode::NOT_FOUND);
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.refused(Method::POST, &conflict_path(home), Some(json!({ "keep": keep, "remoteVersion": 2 }))).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(2))));
}

#[tokio::test(flavor = "multi_thread")]
async fn locked_elements_removed_here_do_not_stop_the_edits_being_kept_since_they_can_be_put_back() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", &format!("{TOC}<p>Welcome to the docs.</p>"))]).await;
    // The edit here drops the macro; Confluence keeps it and changes the text.
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", &format!("{TOC}<p>Changed there.</p>")).await;
    assert_eq!(member.get(&conflict_path(home)).await["editsRefused"], Value::Null);

    resolve(&owner, home, "team-hub", 2).await;
    // The sync refuses the edits until the macro is back, on a page left open to put it back.
    let report = sync(&owner).await;
    assert!(report["refused"].as_array().unwrap().iter().any(|held| held["pageId"] == home && held["reason"] == MISSING), "{report}");
    assert_eq!(held(&app, home), Some(("refused".to_string(), 2, Some(2))));
    assert_eq!(page(&member, "Home").await["locked"], false);
    assert!(fake.take_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_the_import_finds_says_too_when_the_edits_cannot_be_kept() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let home = edit(&member, "Home", "Edited here.").await;
    fake.edit("1", &format!("{TOC}<p>Changed there.</p>"));

    // Synced one way, no push runs: the import finds the conflict.
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": false })).await;
    sync(&owner).await;
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(2))));
    let shown = member.get(&conflict_path(home)).await;
    assert_eq!((shown["editsRefused"].as_str(), shown["remoteVersion"].as_i64()), (Some(NOT_KEPT), Some(2)), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_is_not_resolved_while_its_space_is_synced_and_nothing_syncs_it_while_one_is_resolved() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let home = conflict_on(&owner, &member, &fake, ("1", "Home"), "Edited here.", "<p>Changed there.</p>").await;
    let body = |keep: &str| Some(json!({ "keep": keep, "remoteVersion": 2 }));
    fake.take_requests();

    // While a sync of the space is under way (it holds the pages it read when it began), neither
    // side is kept, and Confluence is not even read.
    let sync_under_way = running::claim(&app, FIRST_ORG, "DOC").unwrap();
    for keep in ["confluence", "team-hub"] {
        assert_eq!(owner.refused(Method::POST, &conflict_path(home), body(keep)).await, (StatusCode::CONFLICT, SYNCING.to_string()));
    }
    assert_eq!(held(&app, home), Some(("conflict".to_string(), 1, Some(2))));
    assert!(fake.take_requests().is_empty());
    assert!(fake.take_writes().is_empty());
    assert!(resolutions(&app).is_empty(), "nothing was resolved");
    drop(sync_under_way);

    // While a conflict in the space is being resolved, no import, sync or letting go of it starts;
    // another space, and another resolution, go ahead.
    let resolving = running::resolving(&app, FIRST_ORG, "doc").unwrap();
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await, (StatusCode::CONFLICT, RESOLVING.to_string()));
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/release", None).await, (StatusCode::CONFLICT, RESOLVING.to_string()));
    assert_eq!(running::claim(&app, FIRST_ORG, "DOC").err().map(|error| error.message), Some(RESOLVING.to_string()));
    drop(running::claim(&app, FIRST_ORG, "MIR").unwrap());
    drop(running::resolving(&app, FIRST_ORG, "DOC").unwrap());
    assert!(fake.take_requests().is_empty());

    // Done, the owner keeps Confluence's version, and the space syncs again.
    drop(resolving);
    let resolved = resolve(&owner, home, "confluence", 2).await;
    assert_eq!((resolved["kept"].as_str(), resolved["sourceVersion"].as_i64()), (Some("confluence"), Some(2)), "{resolved}");
    assert_eq!(held(&app, home), None);
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].as_array().map(Vec::len)), (Some(0), Some(0)), "{report}");
    assert_eq!(page(&member, "Home").await["locked"], false);
}
