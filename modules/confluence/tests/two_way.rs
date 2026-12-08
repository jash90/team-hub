//! Two-way sync (TEAM-58): edits made in the wiki to the pages of a space an owner switched to
//! two-way sync go back to Confluence on "Sync with Confluence", only on top of the version they
//! started from, and never when writing the page back would lose something.

mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{person, person_in, test_app, Client, Fake};
use hub_app::db::{query_all, query_one};
use hub_app::App;
use hub_core::Role;
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";
const EMAIL: &str = "anna@example.com";
const TOKEN: &str = "api-token-1234";

const FORMATTING: &str = "Confluence formats this page in ways the wiki cannot keep (such as underline, colour or alignment); edit it in Confluence";
const ATTACHMENTS: &str = "Pages with attachments can be edited only in Confluence for now";
const MISSING: &str = "Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or detach the page";
const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";
const NO_WRITE: &str = "Confluence refused the change; the token's account may not be allowed to edit this page";
const TOC: &str = r#"<ac:structured-macro ac:name="toc" ac:schema-version="1" />"#;

/// An application with an owner, a member, and the space DOC imported from a fake Confluence.
async fn imported(pages: &[(&str, &str, &str)]) -> (App, Client, Client, Fake) {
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

async fn edit(client: &Client, title: &str, body: &str) -> Value {
    let current = page(client, title).await;

    client.patch(&format!("/wiki/pages/{}", current["id"]), json!({ "body": body, "baseVersion": current["version"] })).await
}

async fn two_way(owner: &Client, on: bool) -> Value {
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": on })).await
}

async fn sync(owner: &Client) -> Value {
    owner.post("/confluence/imports/DOC/sync", json!({})).await
}

fn titles(held: &Value) -> Vec<(String, String)> {
    held.as_array()
        .expect("a list")
        .iter()
        .map(|entry| (entry["title"].as_str().unwrap().to_string(), entry["reason"].as_str().unwrap().to_string()))
        .collect()
}

/// What is recorded about a page's edits that were not sent: state, base, remote version, local and remote body.
fn held(app: &App, page_id: i64) -> Option<(String, i64, Option<i64>, String, Option<String>)> {
    app.read(|connection| {
        query_one(
            connection,
            "SELECT state, base_version, remote_version, local_body, remote_body FROM confluence_push WHERE page_id = ?1",
            [page_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
    })
    .unwrap()
}

/// The refusal to sync the two-way space DOC, imported from `came_from`, with `site`.
fn moved(came_from: &str, site: &str) -> String {
    format!("The space DOC was imported from {came_from}, and the organization's Confluence is now {site}, so it cannot be synced both ways; reach {came_from} again, or switch two-way sync off")
}

/// What a held page says on it.
fn on_the_page(reason: &str) -> String {
    format!("These edits were not sent to Confluence. {reason}. Until they are, changes made in Confluence do not arrive here; detaching the page keeps the edits here as an ordinary page")
}

/// Whether a page is locked, and what it says about it.
fn lock_of(page: &Value) -> (Option<bool>, Option<String>) {
    (page["locked"].as_bool(), page["lockedReason"].as_str().map(String::from))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_page_goes_back_once_on_top_of_its_version_with_the_editors_name() {
    let (_app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;

    // A one-way mirror is read-only, and a sync sends nothing.
    assert_eq!(page(&member, "Home").await["locked"], true);
    assert_eq!(member.refused(Method::PATCH, &format!("/wiki/pages/{}", page(&member, "Home").await["id"]), Some(json!({ "body": "x", "baseVersion": 1 }))).await.0, StatusCode::CONFLICT);

    // Switched on, the pages open for editing at the next sync, which sends nothing yet.
    assert_eq!(two_way(&owner, true).await["twoWay"], true);
    assert_eq!(page(&member, "Home").await["locked"], true, "not before the sync has checked the pages");
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["unchanged"].as_i64()), (Some(0), Some(2)), "{report}");
    assert_eq!(page(&member, "Home").await["locked"], false);
    assert!(fake.take_writes().is_empty());

    let edited = edit(&member, "Home", "Welcome to **our** docs.").await;
    assert_eq!(edited["version"], 2);

    let report = sync(&owner).await;
    assert_eq!(report["pushed"], 1, "{report}");
    assert_eq!((report["conflicts"].clone(), report["refused"].clone(), report["failed"].clone()), (json!([]), json!([]), json!([])));

    let writes = fake.take_writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    let (id, body) = &writes[0];
    assert_eq!(id, "1");
    assert_eq!(body["version"]["number"], 2, "on top of the version imported");
    assert_eq!(body["version"]["message"], "Edited in team-hub by Ewa Editor");
    assert!(!body.to_string().contains("@example.com"), "no e-mail address goes to Confluence");
    assert_eq!(body["title"], "Home");
    assert!(body["body"]["storage"]["value"].as_str().unwrap().contains("<strong>our</strong>"), "{body}");
    assert_eq!(fake.page("1").0, 2);

    // The page here is that version now: the pull leaves it alone, and it stays editable.
    let home = page(&member, "Home").await;
    assert_eq!((home["version"].as_i64(), home["sourceVersion"].as_i64(), home["locked"].as_bool()), (Some(2), Some(2), Some(false)));
    assert_eq!(home["body"], "Welcome to **our** docs.");

    // Once: nothing more is sent until the page is edited again.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["unchanged"].as_i64()), (Some(0), Some(2)), "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(page(&member, "Home").await["version"], 2);

    // A rename or a move is not sent: it is refused here.
    let home = page(&member, "Home").await;
    let (status, _) = member.refused(Method::PATCH, &format!("/wiki/pages/{}", home["id"]), Some(json!({ "title": "Start", "baseVersion": 2 }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = member.refused(Method::POST, &format!("/wiki/pages/{}/move", home["id"]), Some(json!({ "parentId": null, "position": 1 }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_changed_in_confluence_since_is_a_conflict_and_neither_side_is_overwritten() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "Edited here.").await["id"].as_i64().unwrap();
    fake.edit("1", "<p>Changed in Confluence.</p>");

    for _ in 0..2 {
        let report = sync(&owner).await;
        assert_eq!(report["pushed"], 0, "{report}");
        assert_eq!(titles(&report["conflicts"]), [("Home".to_string(), CONFLICT.to_string())], "{report}");
        assert!(fake.take_writes().is_empty(), "nothing is overwritten in Confluence");
        assert_eq!(fake.page("1"), (2, "<p>Changed in Confluence.</p>".to_string()));

        let home = page(&member, "Home").await;
        assert_eq!((home["body"].as_str(), home["version"].as_i64(), home["sourceVersion"].as_i64()), (Some("Edited here."), Some(2), Some(1)), "nor here");
        assert_eq!(
            held(&app, id),
            Some(("conflict".to_string(), 1, Some(2), "Edited here.".to_string(), Some("Changed in Confluence.".to_string())))
        );

        // The page says so, and takes no more edits that would pile up unsent on top.
        assert_eq!(lock_of(&home), (Some(true), Some(on_the_page(CONFLICT))));
        let refused = member.refused(Method::PATCH, &format!("/wiki/pages/{id}"), Some(json!({ "body": "More.", "baseVersion": 2 }))).await;
        assert_eq!(refused, (StatusCode::CONFLICT, on_the_page(CONFLICT)));
    }

    // Switched to one-way sync, which locks every page, it goes on saying why.
    two_way(&owner, false).await;
    assert_eq!(lock_of(&page(&member, "Home").await), (Some(true), Some(on_the_page(CONFLICT))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_would_lose_something_is_read_only_or_refused_with_its_reason() {
    let image = r#"<ac:image><ri:attachment ri:filename="flow.png" /></ac:image>"#;
    let (app, owner, member, fake) = imported(&[
        ("1", "Styled", "<p><u>Underlined</u> text.</p>"),
        ("2", "Pictures", &format!("<p>See {image}</p>")),
        ("3", "Contents", &format!("{TOC}<p>Text.</p>")),
    ])
    .await;
    two_way(&owner, true).await;
    sync(&owner).await;

    // What Confluence has that the wiki cannot keep keeps a page read-only, and says why.
    let styled = page(&member, "Styled").await;
    assert_eq!((styled["locked"].as_bool(), styled["lockedReason"].as_str()), (Some(true), Some(FORMATTING)));
    let pictures = page(&member, "Pictures").await;
    assert_eq!((pictures["locked"].as_bool(), pictures["lockedReason"].as_str()), (Some(true), Some(ATTACHMENTS)));
    let refused = member.refused(Method::PATCH, &format!("/wiki/pages/{}", styled["id"]), Some(json!({ "body": "x", "baseVersion": 1 }))).await;
    assert_eq!(refused, (StatusCode::CONFLICT, FORMATTING.to_string()));

    // A page with a locked element is editable; removing the element is refused at the push.
    let contents = page(&member, "Contents").await;
    assert_eq!(contents["locked"], false);
    assert!(contents["body"].as_str().unwrap().contains("confluence-locked:toc:"), "{contents}");
    let id = edit(&member, "Contents", "Text, without the table of contents.").await["id"].as_i64().unwrap();

    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), titles(&report["refused"])), (Some(0), vec![("Contents".to_string(), MISSING.to_string())]), "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(page(&member, "Contents").await["body"], "Text, without the table of contents.", "kept here, for its editor to fix");
    assert_eq!(held(&app, id).map(|held| held.0), Some("refused".to_string()));
    // The page says why, and stays open: putting the elements back here is how it gets out.
    assert_eq!(lock_of(&page(&member, "Contents").await), (Some(false), Some(on_the_page(MISSING))));

    // Put back, it goes.
    edit(&member, "Contents", contents["body"].as_str().unwrap()).await;
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["refused"].clone()), (Some(1), json!([])), "{report}");
    let writes = fake.take_writes();
    assert!(writes[0].1["body"]["storage"]["value"].as_str().unwrap().contains(TOC), "the macro goes back byte for byte: {writes:?}");
    assert_eq!(held(&app, id), None);
    assert_eq!(lock_of(&page(&member, "Contents").await), (Some(false), None));

    // The losses are checked again on the page as Confluence has it when it is pushed.
    let styled_id = styled["id"].as_i64().unwrap();
    app.db.write(|tx| Ok(tx.execute("UPDATE wiki_page SET locked = 0, locked_reason = NULL WHERE id = ?1", [styled_id])?)).unwrap();
    edit(&member, "Styled", "Plain text.").await;
    let report = sync(&owner).await;
    assert_eq!(titles(&report["refused"]), [("Styled".to_string(), FORMATTING.to_string())], "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(fake.page("1"), (1, "<p><u>Underlined</u> text.</p>".to_string()));

    // Refused at the push, the page is locked with the reason, and its edit is kept.
    let styled = page(&member, "Styled").await;
    assert_eq!(lock_of(&styled), (Some(true), Some(on_the_page(FORMATTING))));
    assert_eq!(styled["body"], "Plain text.");
    let refused = member.refused(Method::PATCH, &format!("/wiki/pages/{styled_id}"), Some(json!({ "body": "More.", "baseVersion": styled["version"] }))).await;
    assert_eq!(refused, (StatusCode::CONFLICT, on_the_page(FORMATTING)));
}

#[tokio::test(flavor = "multi_thread")]
async fn detaching_a_held_page_keeps_its_edits_here_and_holds_nothing_any_longer() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "Edited here.").await["id"].as_i64().unwrap();
    fake.edit("1", "<p>Changed in Confluence.</p>");
    sync(&owner).await;
    assert_eq!(lock_of(&page(&member, "Home").await), (Some(true), Some(on_the_page(CONFLICT))));

    // Anybody who can edit the space detaches it: the edit stays, as an ordinary page's.
    let detached = member.post(&format!("/wiki/pages/{id}/detach"), json!({})).await;
    assert_eq!(lock_of(&detached), (Some(false), None));
    assert_eq!((detached["body"].as_str(), detached["sourceId"].clone()), (Some("Edited here."), Value::Null));
    assert_eq!(held(&app, id), None, "nothing is held any longer");

    // A sync leaves it alone on both sides, and reports nothing held.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["skipped"].as_i64(), report["conflicts"].clone(), report["refused"].clone()), (Some(0), Some(1), json!([]), json!([])), "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(fake.page("1"), (2, "<p>Changed in Confluence.</p>".to_string()));
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");
    assert_eq!(held(&app, id), None);
    assert_eq!(edit(&member, "Home", "Ours now.").await["version"], 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_page_opens_again_once_confluence_takes_its_edits() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "First save.").await["id"].as_i64().unwrap();
    edit(&member, "Home", "Second save.").await;
    fake.edit("1", "<p>Changed in Confluence.</p>");
    assert_eq!(titles(&sync(&owner).await["conflicts"]), [("Home".to_string(), CONFLICT.to_string())]);
    assert_eq!(lock_of(&page(&member, "Home").await), (Some(true), Some(on_the_page(CONFLICT))));

    // Confluence is made to read as the first save: that one counts as sent, and the page opens
    // again, with the second save still to go on top.
    fake.edit("1", "<p>First save.</p>");
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone(), report["refused"].clone()), (Some(1), json!([]), json!([])), "{report}");
    assert!(fake.take_writes().is_empty());
    let home = page(&member, "Home").await;
    assert_eq!(lock_of(&home), (Some(false), None));
    assert_eq!((home["body"].as_str(), home["sourceVersion"].as_i64()), (Some("Second save."), Some(3)));
    assert_eq!(held(&app, id), None);

    let report = sync(&owner).await;
    assert_eq!(report["pushed"], 1, "{report}");
    let writes = fake.take_writes();
    assert_eq!((writes.len(), writes[0].1["version"]["number"].as_i64()), (1, Some(4)));
    assert_eq!(lock_of(&page(&member, "Home").await), (Some(false), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn with_two_way_sync_off_nothing_is_pushed_and_edits_not_sent_are_kept() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "Edited here.").await["id"].as_i64().unwrap();

    // Switched off, the pages are locked again at once.
    assert_eq!(two_way(&owner, false).await["twoWay"], false);
    assert_eq!(page(&member, "Home").await["locked"], true);

    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["unchanged"].as_i64()), (Some(0), Some(1)), "{report}");
    assert!(fake.take_writes().is_empty());
    assert!(fake.take_requests().iter().all(|(path, ..)| !path.starts_with("/rest/api/content/")), "not even read one by one");
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");

    // Changed in Confluence meanwhile, the page here is still not overwritten.
    fake.edit("1", "<p>Changed in Confluence.</p>");
    let report = sync(&owner).await;
    assert_eq!(titles(&report["conflicts"]), [("Home".to_string(), CONFLICT.to_string())], "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");
    assert_eq!(held(&app, id).map(|held| (held.0, held.2)), Some(("conflict".to_string(), Some(2))));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_switches_two_way_sync_and_another_organization_cannot_push() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;

    assert_eq!(member.refused(Method::PUT, "/confluence/imports/DOC/two-way", Some(json!({ "twoWay": true }))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(member.get("/confluence/imports").await[0]["twoWay"], false);
    assert_eq!(owner.refused(Method::PUT, "/confluence/imports/NONE/two-way", Some(json!({ "twoWay": true }))).await.0, StatusCode::NOT_FOUND);

    two_way(&owner, true).await;
    sync(&owner).await;
    edit(&member, "Home", "Edited here.").await;

    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let other = person_in(&app, 2, "Olga Other", Role::Admin);
    other.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;

    // The space is as missing to the other organization as one that never was.
    for (method, path, body) in [
        (Method::PUT, "/confluence/imports/DOC/two-way", Some(json!({ "twoWay": false }))),
        (Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))),
    ] {
        assert_eq!(other.refused(method.clone(), path, body).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }

    assert!(fake.take_writes().is_empty());
    assert_eq!(owner.get("/confluence/imports").await[0]["twoWay"], true);
    assert_eq!(page(&member, "Home").await["locked"], false);

    // Its owner's sync sends the edit.
    assert_eq!(sync(&owner).await["pushed"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_two_way_sync_is_in_the_organizations_audit_log_when_it_changes_something() {
    let (app, owner, _member, _fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    let entries = |app: &App| -> Vec<Value> {
        app.read(|connection| {
            query_all(
                connection,
                "SELECT json_object('kind', kind, 'actorId', actor_id, 'target', target_label, 'detail', json(detail))
                 FROM org_audit WHERE org_id = ?1 AND json_extract(detail, '$.changes.twoWay') IS NOT NULL ORDER BY id",
                [hub_app::services::orgs::FIRST_ORG],
                |row| row.get::<_, String>(0),
            )
        })
        .unwrap()
        .into_iter()
        .map(|text| serde_json::from_str(&text).unwrap())
        .collect()
    };

    two_way(&owner, true).await;
    let log = entries(&app);
    assert_eq!(log.len(), 1, "{log:#?}");
    assert_eq!(
        log[0],
        json!({
            "kind": "settings.changed",
            "actorId": owner.user.id,
            "target": "confluence",
            "detail": { "space": "DOC", "changes": { "twoWay": { "from": false, "to": true } } },
        })
    );

    // Switched on again: nothing changed, and nothing is written.
    two_way(&owner, true).await;
    assert_eq!(entries(&app).len(), 1);

    two_way(&owner, false).await;
    let log = entries(&app);
    assert_eq!(log.len(), 2, "{log:#?}");
    assert_eq!(log[1]["detail"], json!({ "space": "DOC", "changes": { "twoWay": { "from": true, "to": false } } }));
    two_way(&owner, false).await;
    assert_eq!(entries(&app).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_changed_in_confluence_between_the_read_and_the_write_is_a_conflict() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "Edited here.").await["id"].as_i64().unwrap();
    fake.with(|upstream| upstream.edited_after_read.push(("1".to_string(), "<p>Changed meanwhile.</p>".to_string())));

    // The write names version 2, which Confluence already has: it is refused, and nothing is lost.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), titles(&report["conflicts"])), (Some(0), vec![("Home".to_string(), CONFLICT.to_string())]), "{report}");
    assert!(fake.take_writes().is_empty());
    assert_eq!(fake.page("1"), (2, "<p>Changed meanwhile.</p>".to_string()));
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");
    assert_eq!(held(&app, id), Some(("conflict".to_string(), 1, Some(2), "Edited here.".to_string(), Some("Changed meanwhile.".to_string()))));

    // Recorded once: a later sync, by another owner, keeps when and by whom it was found.
    let since = |app: &App| app.read(|connection| query_one(connection, "SELECT since, by_user FROM confluence_push WHERE page_id = ?1", [id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)))).unwrap();
    let first = since(&app);
    assert_eq!(first.as_ref().map(|(_, by)| *by), Some(Some(owner.user.id)));
    let other_owner = person(&app, "Bea Admin", Role::Admin);
    assert_eq!(titles(&sync(&other_owner).await["conflicts"]), [("Home".to_string(), CONFLICT.to_string())]);
    assert_eq!(since(&app), first);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_fails_is_reported_and_the_edit_goes_with_the_next_sync() {
    let (_app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    edit(&member, "Home", "Edited here.").await;

    // Confluence refuses to show the page to the token's account: nothing is sent.
    fake.with(|upstream| upstream.failures.push(403));
    let report = sync(&owner).await;
    assert_eq!(report["pushed"], 0, "{report}");
    assert_eq!(titles(&report["failed"]), [("Home".to_string(), "Confluence refused access; the token's account may not be allowed to see this".to_string())]);
    assert!(fake.take_writes().is_empty());
    assert_eq!(page(&member, "Home").await["body"], "Edited here.", "and the edit is kept");

    // Confluence shows the page but does not take the change: nothing is sent either.
    for (status, reason) in [(403, NO_WRITE), (400, "Confluence did not take the request: Not allowed")] {
        fake.with(|upstream| upstream.put_failures.push((status, false)));
        let report = sync(&owner).await;
        assert_eq!((report["pushed"].as_i64(), titles(&report["failed"])), (Some(0), vec![("Home".to_string(), reason.to_string())]), "{status}: {report}");
        assert!(fake.take_writes().is_empty());
        assert_eq!(fake.page("1").0, 1);
        assert_eq!(page(&member, "Home").await["body"], "Edited here.");
    }

    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["failed"].clone()), (Some(1), json!([])), "{report}");
    assert_eq!(fake.take_writes().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_confluence_took_without_answering_counts_as_sent_and_is_not_written_twice() {
    let (app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    let id = edit(&member, "Home", "Welcome to **our** docs.").await["id"].as_i64().unwrap();

    // Taken, but the answer is lost: the second try is refused as stale, with the edit in Confluence.
    fake.with(|upstream| upstream.put_failures.push((500, true)));
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone()), (Some(1), json!([])), "{report}");
    assert_eq!(fake.take_writes().len(), 1);
    assert_eq!(fake.page("1").0, 2);
    let home = page(&member, "Home").await;
    assert_eq!((home["version"].as_i64(), home["sourceVersion"].as_i64()), (Some(2), Some(2)));
    assert_eq!(held(&app, id), None);

    // Taken, and answered with a refusal: the next sync finds the edit there and writes nothing.
    edit(&member, "Home", "Welcome to *all* our docs.").await;
    fake.with(|upstream| upstream.put_failures.push((400, true)));
    let report = sync(&owner).await;
    assert_eq!(titles(&report["failed"]), [("Home".to_string(), "Confluence did not take the request: Not allowed".to_string())], "{report}");
    assert_eq!(fake.take_writes().len(), 1);

    // Saved again before the next sync, which finds the earlier version there and writes nothing...
    edit(&member, "Home", "Welcome to *all* of our docs.").await;
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone(), report["failed"].clone()), (Some(1), json!([]), json!([])), "{report}");
    assert!(fake.take_writes().is_empty(), "nothing is written twice");
    let home = page(&member, "Home").await;
    assert_eq!((home["version"].as_i64(), home["sourceVersion"].as_i64(), home["body"].as_str()), (Some(4), Some(3), Some("Welcome to *all* of our docs.")));
    assert_eq!(held(&app, id), None);

    // ...and the later save goes with the sync after, on top of it.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone()), (Some(1), json!([])), "{report}");
    let writes = fake.take_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1["version"]["number"], 4);
    assert_eq!(page(&member, "Home").await["sourceVersion"], 4);

    // The next change in Confluence comes through again.
    fake.edit("1", "<p>Changed in Confluence.</p>");
    sync(&owner).await;
    assert_eq!(page(&member, "Home").await["body"], "Changed in Confluence.");

    // What came from Confluence is not sent back to it, and the change after that comes through too.
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["unchanged"].as_i64()), (Some(0), Some(1)), "{report}");
    assert!(fake.take_writes().is_empty());
    fake.edit("1", "<p>Changed in Confluence again.</p>");
    let report = sync(&owner).await;
    assert_eq!((report["updated"].as_i64(), report["conflicts"].clone()), (Some(1), json!([])), "{report}");
    assert_eq!(page(&member, "Home").await["body"], "Changed in Confluence again.");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_confluence_took_is_recorded_even_when_the_sync_request_is_dropped() {
    let (_app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    edit(&member, "Home", "Edited here.").await;

    fake.with(|upstream| upstream.put_delay = Some(Duration::from_millis(500)));
    assert!(tokio::time::timeout(Duration::from_millis(100), sync(&owner)).await.is_err(), "the request is dropped while the page is written");

    let deadline = Instant::now() + Duration::from_secs(10);

    while page(&member, "Home").await["sourceVersion"] != 2 {
        assert!(Instant::now() < deadline, "the page Confluence took was never recorded as sent");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(fake.page("1").0, 2);
    fake.with(|upstream| upstream.put_delay = None);
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), report["conflicts"].clone()), (Some(0), json!([])), "{report}");
    assert_eq!(fake.take_writes().len(), 1, "only the write of the dropped sync");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_way_space_is_never_synced_with_another_server_than_the_one_it_came_from() {
    let (_app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;

    // Another server, with a page of the same id and version that is another page.
    let other = Fake::start(BASIC).await;
    other.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    other.add("1", "Unrelated", None, "<p>Someone else's page.</p>");
    owner.put("/confluence/settings", json!({ "baseUrl": other.base_url, "email": EMAIL, "token": TOKEN })).await;

    // Refused before anything is fetched from it, with nothing to send yet and with an edit.
    let refusals = || async {
        for (path, body) in [("/confluence/imports/DOC/sync", json!({})), ("/confluence/import", json!({ "spaceKey": "DOC" }))] {
            assert_eq!(owner.refused(Method::POST, path, Some(body)).await, (StatusCode::CONFLICT, moved(&fake.base_url, &other.base_url)), "{path}");
        }
    };
    refusals().await;
    edit(&member, "Home", "Edited here.").await;
    refusals().await;
    assert!(other.take_requests().is_empty(), "nothing is fetched from the other server, let alone written");
    assert_eq!(other.page("1"), (1, "<p>Someone else's page.</p>".to_string()));
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");

    // With the address set back, the edit goes where the page came from.
    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    assert_eq!(sync(&owner).await["pushed"], 1);
    assert_eq!(fake.take_writes().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_way_sync_with_another_server_leaves_no_page_to_be_written_over_there() {
    let (_app, owner, member, fake) = imported(&[("1", "Home", "<p>Welcome to the docs.</p>"), ("2", "Guide", "<p>Read me.</p>")]).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    edit(&member, "Home", "Edited here.").await;

    // Another server, whose pages of the same ids and versions are other pages.
    let other = Fake::start(BASIC).await;
    other.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    other.add("1", "Unrelated", None, "<p>Someone else's page.</p>");
    other.add("2", "Elsewhere", None, "<p>Another page of theirs.</p>");
    owner.put("/confluence/settings", json!({ "baseUrl": other.base_url, "email": EMAIL, "token": TOKEN })).await;

    // With two-way sync switched off, the space syncs one way with it. Its pages are that server's
    // now, whatever version numbers they share with the first one's; the edit not sent is kept,
    // and held, since it was made on top of another page.
    two_way(&owner, false).await;
    let report = sync(&owner).await;
    assert_eq!(titles(&report["conflicts"]), [("Home".to_string(), CONFLICT.to_string())], "{report}");
    assert_eq!(page(&member, "Elsewhere").await["body"], "Another page of theirs.");
    assert_eq!(page(&member, "Home").await["body"], "Edited here.");

    // Switched on again, the edit made on top of the first server's page goes nowhere; a page
    // that follows this server is edited on top of its own version there.
    two_way(&owner, true).await;
    let report = sync(&owner).await;
    assert_eq!((report["pushed"].as_i64(), titles(&report["conflicts"])), (Some(0), vec![("Home".to_string(), CONFLICT.to_string())]), "{report}");
    edit(&member, "Elsewhere", "Edited on top of theirs.").await;
    assert_eq!(sync(&owner).await["pushed"], 1);
    let writes = other.take_writes();
    assert_eq!(writes.iter().map(|(id, body)| (id.as_str(), body["version"]["number"].as_i64())).collect::<Vec<_>>(), [("2", Some(2))]);
    assert_eq!(other.page("1"), (1, "<p>Someone else's page.</p>".to_string()));
    assert!(fake.take_writes().is_empty());
}
