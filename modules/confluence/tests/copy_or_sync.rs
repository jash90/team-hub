//! A space created from Confluence is copied once or kept in sync, and an owner can let go of the
//! tie of a mirrored space (TEAM-65).

mod common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{person, person_in, test_app, Client, Fake};
use hub_app::db::{query_all, query_one};
use hub_app::services::orgs::FIRST_ORG;
use hub_app::{ApiResult, App};
use hub_core::{Id, Role};
use hub_mod_confluence::running;
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";
const EMAIL: &str = "anna@example.com";
const TOKEN: &str = "api-token-1234";

const FORMATTING: &str = "Confluence formats this page in ways the wiki cannot keep (such as underline, colour or alignment); edit it in Confluence";
const CONFLICT: &str = "The page was changed in Confluence after the version these edits started from; neither side was overwritten";
const TOC: &str = r#"<ac:structured-macro ac:name="toc" ac:schema-version="1" />"#;

struct Setup {
    app: App,
    owner: Client,
    member: Client,
    fake: Fake,
}

/// An application with an owner and a member whose organization reaches a fake Confluence with the
/// space DOC: Home (with a macro kept as a locked element), Guide under it, and Styled, which the
/// wiki cannot write back.
async fn setup() -> Setup {
    let app = test_app();
    let owner = person(&app, "Ada Admin", Role::Admin);
    let member = person(&app, "Ewa Editor", Role::Member);
    let fake = Fake::start(BASIC).await;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    fake.add("1", "Home", None, &format!("{TOC}<p>Welcome to the docs.</p>"));
    fake.add("2", "Guide", Some("1"), "<p>Read me.</p>");
    fake.add("3", "Styled", None, "<p><u>Underlined</u> text.</p>");
    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;

    Setup { app, owner, member, fake }
}

async fn import(client: &Client, target: &str, mode: Option<&str>) -> Value {
    let mut body = json!({ "spaceKey": "DOC", "targetSpaceKey": target });

    if let Some(mode) = mode {
        body["mode"] = json!(mode);
    }

    client.post("/confluence/import", body).await
}

async fn page(client: &Client, space: &str, title: &str) -> Value {
    let nodes = client.get(&format!("/wiki/spaces/{space}/tree")).await;
    let id = nodes.as_array().unwrap().iter().find(|node| node["title"] == title).unwrap_or_else(|| panic!("no page \"{title}\" in {nodes}"))["id"]
        .as_i64()
        .unwrap();

    client.get(&format!("/wiki/pages/{id}")).await
}

async fn edit(client: &Client, space: &str, title: &str, body: &str) -> Value {
    let current = page(client, space, title).await;

    client.patch(&format!("/wiki/pages/{}", current["id"]), json!({ "body": body, "baseVersion": current["version"] })).await
}

fn space_id(app: &App, key: &str) -> Id {
    app.read(|connection| query_one(connection, "SELECT id FROM wiki_space WHERE key = ?1 AND org_id = ?2", (key, FIRST_ORG), |row| row.get(0)))
        .unwrap()
        .unwrap_or_else(|| panic!("no space {key}"))
}

/// What ties the space to Confluence, as (import rows, locked elements, held pages, detached pages,
/// mirrored pages, locked pages, source of the space).
fn ties(app: &App, key: &str) -> (i64, i64, i64, i64, i64, i64, String) {
    let id = space_id(app, key);
    let count = |sql: &str| -> i64 { app.read(|connection| Ok(connection.query_row(sql, [id], |row| row.get(0))?)).unwrap() };
    let source: String = app.read(|connection| Ok(connection.query_row("SELECT source FROM wiki_space WHERE id = ?1", [id], |row| row.get(0))?)).unwrap();

    (
        count("SELECT count(*) FROM confluence_import WHERE space_id = ?1"),
        count("SELECT count(*) FROM confluence_locked WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id = ?1)"),
        count("SELECT count(*) FROM confluence_push WHERE page_id IN (SELECT id FROM wiki_page WHERE space_id = ?1)"),
        count("SELECT count(*) FROM wiki_detached WHERE space_id = ?1"),
        count("SELECT count(*) FROM wiki_page WHERE space_id = ?1 AND (source_id IS NOT NULL OR source_version IS NOT NULL OR source_url IS NOT NULL OR synced_version IS NOT NULL)"),
        count("SELECT count(*) FROM wiki_page WHERE space_id = ?1 AND (locked = 1 OR locked_reason IS NOT NULL)"),
        source,
    )
}

/// The audit log entries about the organization's Confluence settings whose changes name `field`.
fn audited(app: &App, field: &str) -> Vec<Value> {
    app.read(|connection| {
        query_all(
            connection,
            &format!(
                "SELECT json_object('kind', kind, 'actorId', actor_id, 'target', target_type || '/' || target_label, 'detail', json(detail))
                 FROM org_audit WHERE org_id = ?1 AND json_extract(detail, '$.changes.{field}') IS NOT NULL ORDER BY id"
            ),
            [FIRST_ORG],
            |row| row.get::<_, String>(0),
        )
    })
    .unwrap()
    .into_iter()
    .map(|text| serde_json::from_str(&text).unwrap())
    .collect()
}

fn unsent_message(count: usize, title: &str) -> String {
    format!("Pages with edits not sent to Confluence yet: {count} ({title} among them). Sync the space, or detach those pages, before letting go of Confluence")
}

fn held_message(count: usize, title: &str, reason: &str) -> String {
    format!(
        "Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right and sync the space, or detach those pages, before letting go of Confluence"
    )
}

/// The refusals of a space whose two-way sync is off, where a sync sends nothing.
fn one_way_unsent_message(count: usize, title: &str) -> String {
    format!(
        "Pages with edits not sent to Confluence yet: {count} ({title} among them). Switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence"
    )
}

fn one_way_held_message(count: usize, title: &str, reason: &str) -> String {
    format!(
        "Pages whose edits Confluence did not take: {count} ({title} among them: {reason}). Put them right, switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence"
    )
}

fn running_message(key: &str) -> String {
    format!("The space {key} is being synced with Confluence; let go of Confluence once that is done")
}

fn releasing_message(key: &str) -> String {
    format!("Someone is letting go of Confluence for the space {key}; try again once that is done")
}

fn taken_message(key: &str) -> String {
    format!("The space {key} already exists; choose another key for the new space")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_leaves_no_tie_and_nothing_goes_to_confluence_after_a_local_edit() {
    let Setup { app, owner, member, fake } = setup().await;
    // Another space mirrored from the same Confluence space, which the copy must leave as it is.
    import(&owner, "MIR", None).await;
    let mirror_before = ties(&app, "MIR");
    assert_eq!((mirror_before.0, mirror_before.4, mirror_before.6.as_str()), (1, 3, "confluence"));
    assert!(mirror_before.1 > 0, "the mirror keeps the macro of Home");

    let report = import(&owner, "COPY", Some("copy")).await;
    assert_eq!((report["created"].as_i64(), report["failed"].clone(), report["tie"].as_str()), (Some(3), json!([]), Some("released")), "{report}");
    fake.take_requests();

    // Nothing ties the space or its pages to Confluence any more, and every page is open.
    assert_eq!(ties(&app, "COPY"), (0, 0, 0, 0, 0, 0, "local".to_string()));
    assert_eq!(owner.get("/wiki/spaces/COPY").await["source"], "local");
    let home = page(&member, "COPY", "Home").await;
    assert_eq!((home["locked"].as_bool(), home["sourceId"].clone(), home["sourceUrl"].clone()), (Some(false), Value::Null, Value::Null));
    assert_eq!(page(&member, "COPY", "Guide").await["parentId"], home["id"], "the tree is kept");
    assert_eq!(page(&member, "COPY", "Styled").await["locked"], false);
    // The macro Confluence kept for Home goes with Confluence, in a version of its own.
    assert_eq!((home["body"].as_str(), home["version"].as_i64()), (Some("Welcome to the docs."), Some(2)));

    // The other mirror keeps every tie.
    assert_eq!(ties(&app, "MIR"), mirror_before);
    let imports = owner.get("/confluence/imports").await;
    assert_eq!(imports.as_array().unwrap().iter().map(|entry| entry["wikiSpaceKey"].as_str().unwrap()).collect::<Vec<_>>(), ["MIR"]);

    // A local edit stays here: there is nothing to sync, switch or let go of, and Confluence hears nothing.
    let edited = edit(&member, "COPY", "Home", "Welcome to **our** docs.").await;
    assert_eq!(edited["version"], 3);
    fake.edit("1", "<p>Changed in Confluence.</p>");

    for (method, path, body) in [
        (Method::POST, "/confluence/imports/COPY/sync", Some(json!({}))),
        (Method::PUT, "/confluence/imports/COPY/two-way", Some(json!({ "twoWay": true }))),
        (Method::POST, "/confluence/imports/COPY/release", None),
    ] {
        assert_eq!(owner.refused(method.clone(), path, body).await, (StatusCode::NOT_FOUND, "Import not found".to_string()), "{method} {path}");
    }

    // Nor is the space written into by a later import: it is no Confluence import any more.
    let (status, _) = owner.refused(Method::POST, "/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "COPY" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(fake.take_writes().is_empty());
    assert!(fake.take_requests().is_empty(), "nothing is read from Confluence either");
    assert_eq!(page(&member, "COPY", "Home").await["body"], "Welcome to **our** docs.");

    // Letting go is in the audit log, in the requester's name, with the space in Confluence.
    let entries = audited(&app, "confluenceSpace");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["kind"], "settings.changed");
    assert_eq!(entries[0]["actorId"], owner.user.id);
    assert_eq!(entries[0]["target"], "settings/confluence");
    assert_eq!(entries[0]["detail"], json!({ "space": "COPY", "changes": { "confluenceSpace": { "from": "DOC", "to": null } } }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_kept_in_sync_switches_two_way_sync_on_in_the_requesters_name_and_sends_a_local_edit() {
    let Setup { app, owner, member, fake } = setup().await;

    let report = import(&owner, "DOC", Some("sync")).await;
    assert_eq!((report["created"].as_i64(), report["tie"].as_str()), (Some(3), Some("two_way")), "{report}");
    assert_eq!(owner.get("/confluence/imports").await[0]["twoWay"], true);
    assert_eq!(ties(&app, "DOC").6, "confluence", "the space stays tied");

    // Open for editing at once, unless writing the page back would lose something.
    assert_eq!(page(&member, "DOC", "Home").await["locked"], false);
    let styled = page(&member, "DOC", "Styled").await;
    assert_eq!((styled["locked"].as_bool(), styled["lockedReason"].as_str()), (Some(true), Some(FORMATTING)));

    // In the audit log as the switch by hand writes it, in the requester's name, once.
    let entries = audited(&app, "twoWay");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["kind"], "settings.changed");
    assert_eq!(entries[0]["actorId"], owner.user.id);
    assert_eq!(entries[0]["target"], "settings/confluence");
    assert_eq!(entries[0]["detail"], json!({ "space": "DOC", "changes": { "twoWay": { "from": false, "to": true } } }));
    assert!(fake.take_writes().is_empty());

    // A local edit goes to Confluence on the next sync, on top of the version imported.
    edit(&member, "DOC", "Home", &format!("{}\n\nAnd **more**.", page(&member, "DOC", "Home").await["body"].as_str().unwrap())).await;
    let report = owner.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!(report["pushed"], 1, "{report}");
    assert!(report.get("tie").is_none(), "a sync says nothing about the tie: {report}");
    let writes = fake.take_writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!((writes[0].0.as_str(), writes[0].1["version"]["number"].as_i64()), ("1", Some(2)));
    assert!(writes[0].1["body"]["storage"]["value"].as_str().unwrap().contains("<strong>more</strong>"));
    assert_eq!(audited(&app, "twoWay").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_with_a_mode_only_creates_a_new_space_and_one_without_keeps_the_mirror() {
    let Setup { app, owner, fake, .. } = setup().await;
    let report = import(&owner, "DOC", None).await;
    assert!(report.get("tie").is_none(), "{report}");
    owner.post("/wiki/spaces", json!({ "name": "Local", "key": "LOC" })).await;
    let before = ties(&app, "DOC");
    fake.take_requests();

    for mode in ["copy", "sync"] {
        let refused = owner.refused(Method::POST, "/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "doc", "mode": mode }))).await;
        assert_eq!(refused, (StatusCode::CONFLICT, "The space DOC already exists; choose another key for the new space".to_string()), "{mode}");
        let (status, _) = owner.refused(Method::POST, "/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "LOC", "mode": mode }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{mode}");
    }

    assert!(fake.take_requests().is_empty(), "refused before anything is fetched");
    assert_eq!(ties(&app, "DOC"), before);
    assert_eq!(owner.get("/wiki/spaces/LOC").await["source"], "local");
    assert!(audited(&app, "twoWay").is_empty() && audited(&app, "confluenceSpace").is_empty());

    // An import without a mode brings the mirror up to date and leaves it tied, as before.
    fake.edit("2", "<p>Read me again.</p>");
    let report = import(&owner, "DOC", None).await;
    assert_eq!((report["updated"].as_i64(), report.get("tie")), (Some(1), None), "{report}");
    assert_eq!(ties(&app, "DOC").6, "confluence");
    assert_eq!(owner.get("/confluence/imports").await[0]["twoWay"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_left_pages_out_stays_tied_until_an_owner_lets_go() {
    let Setup { app, owner, fake, .. } = setup().await;
    fake.with(|upstream| upstream.without_body.push("2".to_string()));

    let report = import(&owner, "COPY", Some("copy")).await;
    assert_eq!(report["tie"], "kept", "{report}");
    assert_eq!(report["failed"], json!([{ "title": "Guide", "reason": "Confluence sent no body for this page" }]));
    assert_eq!(ties(&app, "COPY").6, "confluence", "only a sync can bring the page left out");
    assert!(audited(&app, "confluenceSpace").is_empty());

    // A sync brings it, and the owner lets go by hand.
    fake.with(|upstream| upstream.without_body.clear());
    assert_eq!(owner.post("/confluence/imports/COPY/sync", json!({})).await["created"], 1);
    let left = owner.post("/confluence/imports/COPY/release", json!({})).await;
    assert_eq!(left, json!([]));
    assert_eq!(ties(&app, "COPY"), (0, 0, 0, 0, 0, 0, "local".to_string()));
    assert_eq!(audited(&app, "confluenceSpace").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_turns_what_confluence_kept_into_ordinary_text_on_a_copy_and_on_a_mirror() {
    let Setup { app, owner, member, fake } = setup().await;
    let status = r#"<ac:structured-macro ac:name="status"><ac:parameter ac:name="title">DONE</ac:parameter></ac:structured-macro>"#;
    let expand = r#"<ac:structured-macro ac:name="expand"><ac:parameter ac:name="title">Details</ac:parameter><ac:rich-text-body><p>Hidden</p></ac:rich-text-body></ac:structured-macro>"#;
    let in_cell = r#"<ac:structured-macro ac:name="expand"><ac:parameter ac:name="title">More</ac:parameter><ac:rich-text-body><p>Said in a cell</p></ac:rich-text-body></ac:structured-macro>"#;
    fake.add("4", "Rich", None, &format!("<p>State {status}.</p>{expand}"));
    fake.add("5", "Table", None, &format!("<table><tbody><tr><th>A</th></tr><tr><td>{in_cell}</td></tr></tbody></table>"));
    let readable = "State **DONE**.\n\n**Details**\n\nHidden";

    // A mirror keeps them locked, to be written back to Confluence as they were.
    import(&owner, "MIR", None).await;
    let mirrored = page(&member, "MIR", "Rich").await;
    assert!(mirrored["body"].as_str().unwrap().contains("](confluence-locked:status:"), "{mirrored}");

    // A copy has no Confluence to keep them, and neither has the mirror once an owner lets go of it.
    assert_eq!(import(&owner, "COPY", Some("copy")).await["tie"], "released");
    owner.post("/confluence/imports/MIR/release", json!({})).await;

    for key in ["COPY", "MIR"] {
        assert_eq!(ties(&app, key), (0, 0, 0, 0, 0, 0, "local".to_string()), "{key}");
        assert_eq!(page(&member, key, "Rich").await["body"], readable, "{key}");
        assert_eq!(page(&member, key, "Table").await["body"], "| A |\n| --- |\n| **More**<br>Said in a cell |", "{key}: a block in a cell keeps what it says");
        assert_eq!(page(&member, key, "Home").await["body"], "Welcome to the docs.", "{key}");
        let guide = page(&member, key, "Guide").await;
        assert_eq!((guide["body"].as_str(), guide["version"].as_i64()), (Some("Read me."), Some(1)), "a page with nothing kept is left as it is");
        let id = space_id(&app, key);
        let marked: i64 = app
            .read(|connection| Ok(connection.query_row("SELECT count(*) FROM wiki_page WHERE space_id = ?1 AND body LIKE '%confluence-locked%'", [id], |row| row.get(0))?))
            .unwrap();
        assert_eq!(marked, 0, "{key}");
    }

    // The version Confluence kept them in stays in the history of the page.
    let history = member.get(&format!("/wiki/pages/{}/revisions/1", mirrored["id"])).await;
    assert_eq!(history["body"], mirrored["body"]);
    assert!(fake.take_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_by_hand_is_refused_while_edits_wait_or_a_sync_runs_and_audited_once_done() {
    let Setup { app, owner, member, fake } = setup().await;
    import(&owner, "DOC", None).await;
    import(&owner, "MIR", None).await;

    for key in ["DOC", "MIR"] {
        owner.put(&format!("/confluence/imports/{key}/two-way"), json!({ "twoWay": true })).await;
        owner.post(&format!("/confluence/imports/{key}/sync"), json!({})).await;
    }

    let release = || owner.refused(Method::POST, "/confluence/imports/DOC/release", None);
    let (home, guide) = (page(&member, "DOC", "Home").await, page(&member, "DOC", "Guide").await);
    assert!(home["id"].as_i64() < guide["id"].as_i64(), "Home is stored first, though Guide comes first by title");

    // Edits not sent yet, on two pages: all counted, the first by title named. An edit waiting in
    // another space is not counted.
    edit(&member, "DOC", "Guide", "Read me, edited.").await;
    edit(&member, "DOC", "Home", &format!("{}\n\nEdited.", home["body"].as_str().unwrap())).await;
    edit(&member, "MIR", "Guide", "Read me, edited in MIR.").await;
    assert_eq!(release().await, (StatusCode::CONFLICT, unsent_message(2, "Guide")));

    // Both held as conflicts, with the reason of the first by title. A page held in another space
    // is not counted.
    fake.edit("1", "<p>Home changed in Confluence.</p>");
    fake.edit("2", "<p>Changed in Confluence.</p>");
    let report = owner.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!(report["conflicts"].as_array().map(Vec::len), Some(2), "{report}");
    let report = owner.post("/confluence/imports/MIR/sync", json!({})).await;
    assert_eq!(report["conflicts"].as_array().map(Vec::len), Some(1), "{report}");
    assert_eq!(release().await, (StatusCode::CONFLICT, held_message(2, "Guide", CONFLICT)));
    assert!(audited(&app, "confluenceSpace").is_empty(), "nothing is written when it is refused");
    assert_eq!(owner.get("/confluence/imports").await.as_array().map(Vec::len), Some(2));
    let mirror_before = ties(&app, "MIR");
    assert_eq!(mirror_before.2, 1, "the other mirror holds a page of its own");

    // Detached, the pages keep their edits here, and nothing is held any more; a sync under way
    // still refuses.
    for detached in [&guide, &home] {
        owner.post(&format!("/wiki/pages/{}/detach", detached["id"]), json!({})).await;
    }

    let claim = running::claim(&app, FIRST_ORG, "doc").unwrap();
    assert_eq!(release().await, (StatusCode::CONFLICT, running_message("DOC")));
    drop(claim);

    // A sync of another space, or of a space with the same key in another organization, does not.
    let others = (running::claim(&app, FIRST_ORG, "MIR").unwrap(), running::claim(&app, 2, "DOC").unwrap());
    let left = owner.post("/confluence/imports/DOC/release", json!({})).await;
    drop(others);
    assert_eq!(left.as_array().unwrap().iter().map(|entry| entry["wikiSpaceKey"].as_str().unwrap()).collect::<Vec<_>>(), ["MIR"]);
    assert_eq!(ties(&app, "DOC"), (0, 0, 0, 0, 0, 0, "local".to_string()));
    assert_eq!(page(&member, "DOC", "Guide").await["body"], "Read me, edited.");
    assert_eq!(page(&member, "DOC", "Styled").await["locked"], false);
    assert_eq!(ties(&app, "MIR"), mirror_before, "another mirror keeps every tie");

    let entries = audited(&app, "confluenceSpace");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["actorId"], owner.user.id);
    assert_eq!(
        entries[0]["detail"],
        json!({ "space": "DOC", "changes": { "confluenceSpace": { "from": "DOC", "to": null }, "twoWay": { "from": true, "to": false } } })
    );

    // Gone for good: nothing is synced or sent.
    edit(&member, "DOC", "Home", "Edited after letting go.").await;
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/release", None).await.0, StatusCode::NOT_FOUND);
    assert!(fake.take_writes().is_empty(), "no edit ever went to Confluence");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_counts_as_running_until_its_work_is_done_even_when_its_request_is_dropped() {
    let Setup { app, owner, member, fake } = setup().await;
    import(&owner, "DOC", None).await;
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": true })).await;
    owner.post("/confluence/imports/DOC/sync", json!({})).await;
    edit(&member, "DOC", "Guide", "Read me, edited.").await;

    fake.with(|upstream| upstream.put_delay = Some(Duration::from_millis(500)));
    assert!(tokio::time::timeout(Duration::from_millis(100), owner.post("/confluence/imports/DOC/sync", json!({}))).await.is_err());

    // The push goes on, and so does the claim on the space.
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/release", None).await, (StatusCode::CONFLICT, running_message("DOC")));

    let deadline = Instant::now() + Duration::from_secs(10);

    loop {
        let (status, _) = owner.send(Method::POST, "/confluence/imports/DOC/release", None).await;

        if status == StatusCode::OK {
            break;
        }

        assert!(Instant::now() < deadline, "the space was never let go of");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(fake.page("2").0, 2, "the edit reached Confluence before the space was let go of");
    assert_eq!(ties(&app, "DOC"), (0, 0, 0, 0, 0, 0, "local".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn members_cannot_and_another_organization_cannot() {
    let Setup { app, owner, member, fake } = setup().await;
    import(&owner, "DOC", None).await;
    let before = ties(&app, "DOC");

    assert_eq!(member.refused(Method::POST, "/confluence/imports/DOC/release", None).await.0, StatusCode::FORBIDDEN);

    for mode in ["copy", "sync"] {
        let body = json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": mode });
        assert_eq!(member.refused(Method::POST, "/confluence/import", Some(body)).await.0, StatusCode::FORBIDDEN, "{mode}");
    }

    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let other = person_in(&app, 2, "Olga Other", Role::Admin);
    other.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;

    // The space is as missing to the other organization as one that never was.
    assert_eq!(other.refused(Method::POST, "/confluence/imports/DOC/release", None).await.0, StatusCode::NOT_FOUND);

    // A copy of its own under the same key is its own space, and lets go of nothing of this one.
    let report = import(&other, "DOC", Some("copy")).await;
    assert_eq!(report["tie"], "released", "{report}");

    assert_eq!(ties(&app, "DOC"), before);
    assert_eq!(owner.get("/confluence/imports").await[0]["wikiSpaceKey"], "DOC");
    assert!(audited(&app, "confluenceSpace").is_empty(), "nothing in this organization's log");
    assert!(app
        .read(|connection| query_one(connection, "SELECT id FROM wiki_space WHERE key = 'NEW'", [], |row| row.get::<_, Id>(0)))
        .unwrap()
        .is_none());
}

/// Starts `body` as an import in a task of its own, and waits until Confluence has answered it
/// twice with 500: the import then pauses 600 ms before it asks again, and Confluence answers
/// properly from then on, to other requests too.
async fn import_held_up(client: &Client, fake: &Fake, body: Value) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    fake.with(|upstream| upstream.failures = vec![500, 500]);
    fake.take_requests();
    let client = client.clone();
    let started = tokio::spawn(async move { client.send(Method::POST, "/confluence/import", Some(body)).await });
    let deadline = Instant::now() + Duration::from_secs(10);

    while fake.with(|upstream| !upstream.failures.is_empty()) {
        assert!(Instant::now() < deadline, "the import never asked Confluence twice");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    started
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_with_a_mode_ends_nothing_for_a_requester_who_no_longer_owns_the_organization() {
    let Setup { app, owner, fake, .. } = setup().await;

    for mode in ["copy", "sync"] {
        let started = import_held_up(&owner, &fake, json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": mode })).await;
        app.db
            .write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'member' WHERE user_id = ?1 AND org_id = ?2", (owner.user.id, FIRST_ORG))?))
            .unwrap();

        let (status, answer) = started.await.unwrap();
        assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("Whoever started the import no longer owns the organization")), "{mode}");
        assert!(
            app.read(|connection| query_one(connection, "SELECT id FROM wiki_space WHERE key = 'NEW'", [], |row| row.get::<_, Id>(0))).unwrap().is_none(),
            "{mode}: no space is created"
        );
        assert!(audited(&app, "twoWay").is_empty() && audited(&app, "confluenceSpace").is_empty(), "{mode}");

        app.db
            .write(|tx| Ok(tx.execute("UPDATE org_member SET role = 'owner' WHERE user_id = ?1 AND org_id = ?2", (owner.user.id, FIRST_ORG))?))
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_counts_as_running_too_so_nobody_lets_go_of_its_space_meanwhile() {
    let Setup { app, owner, fake, .. } = setup().await;
    import(&owner, "DOC", None).await;

    let started = import_held_up(&owner, &fake, json!({ "spaceKey": "DOC", "targetSpaceKey": "DOC" })).await;
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/release", None).await, (StatusCode::CONFLICT, running_message("DOC")));
    assert_eq!(ties(&app, "DOC").6, "confluence");

    let (status, report) = started.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
    assert_eq!(ties(&app, "DOC"), (0, 0, 0, 0, 0, 0, "local".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_created_while_an_import_with_a_mode_fetches_is_refused_and_left_as_it_is() {
    let Setup { app, owner, fake, .. } = setup().await;

    for mode in ["copy", "sync"] {
        // A mirror made meanwhile by an import without a mode: neither let go of nor synced both ways.
        let mirror = format!("MIR{}", mode.to_uppercase());
        let started = import_held_up(&owner, &fake, json!({ "spaceKey": "DOC", "targetSpaceKey": mirror, "mode": mode })).await;
        import(&owner, &mirror, None).await;

        let (status, answer) = started.await.unwrap();
        assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::CONFLICT, Some(taken_message(&mirror).as_str())), "{mode}");
        let tied = ties(&app, &mirror);
        assert_eq!((tied.0, tied.6.as_str()), (1, "confluence"), "{mode}");
        let imports = owner.get("/confluence/imports").await;
        let entry = imports.as_array().unwrap().iter().find(|entry| entry["wikiSpaceKey"] == mirror.as_str()).unwrap_or_else(|| panic!("{imports}"));
        assert_eq!(entry["twoWay"], false, "{mode}");

        // An ordinary space made meanwhile is refused as an ordinary space always is.
        let local = format!("LOC{}", mode.to_uppercase());
        let started = import_held_up(&owner, &fake, json!({ "spaceKey": "DOC", "targetSpaceKey": local, "mode": mode })).await;
        owner.post("/wiki/spaces", json!({ "name": "Local", "key": local })).await;

        let (status, answer) = started.await.unwrap();
        let refusal = format!("The space {local} already exists and is not a Confluence import; choose another target space key");
        assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::CONFLICT, Some(refusal.as_str())), "{mode}");
        assert_eq!(owner.get(&format!("/wiki/spaces/{local}")).await["source"], "local", "{mode}");
    }

    assert!(audited(&app, "twoWay").is_empty() && audited(&app, "confluenceSpace").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn with_two_way_sync_off_letting_go_says_to_switch_it_on_since_a_sync_sends_nothing() {
    let Setup { owner, member, fake, .. } = setup().await;
    import(&owner, "DOC", None).await;
    let two_way = |on: bool| owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": on }));
    let release = || owner.refused(Method::POST, "/confluence/imports/DOC/release", None);
    two_way(true).await;
    owner.post("/confluence/imports/DOC/sync", json!({})).await;

    // Switched off with an edit not sent: a sync leaves it waiting, as the refusal says.
    edit(&member, "DOC", "Guide", "Read me, edited.").await;
    two_way(false).await;
    assert_eq!(release().await, (StatusCode::CONFLICT, one_way_unsent_message(1, "Guide")));
    owner.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!(release().await, (StatusCode::CONFLICT, one_way_unsent_message(1, "Guide")));
    assert!(fake.take_writes().is_empty());

    // Switched on, a sync sends it.
    two_way(true).await;
    assert_eq!(release().await, (StatusCode::CONFLICT, unsent_message(1, "Guide")));
    assert_eq!(owner.post("/confluence/imports/DOC/sync", json!({})).await["pushed"], 1);

    // A page held as a conflict, with two-way sync switched off since.
    edit(&member, "DOC", "Guide", "Read me, edited again.").await;
    fake.edit("2", "<p>Changed in Confluence.</p>");
    let report = owner.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!(report["conflicts"].as_array().map(Vec::len), Some(1), "{report}");
    two_way(false).await;
    assert_eq!(release().await, (StatusCode::CONFLICT, one_way_held_message(1, "Guide", CONFLICT)));
}

/// Claims the space `key` of the first organization on a thread of its own and lets go of it at
/// once; says whether it was refused, and fails the test if the claim is kept waiting.
fn claim_at_once(app: &App, key: &'static str) -> ApiResult<()> {
    let (sent, answer) = mpsc::channel();
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = sent.send(running::claim(&app, FIRST_ORG, key).map(drop));
    });

    answer.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| panic!("a claim on {key} waited for the database"))
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_waits_for_the_database_without_holding_up_imports_and_syncs_of_other_spaces() {
    let Setup { app, owner, .. } = setup().await;
    import(&owner, "DOC", None).await;

    // Another write holds the database while the owner lets go.
    let (held, holding) = mpsc::channel();
    let (free, freed) = mpsc::channel::<()>();
    let writer = {
        let app = app.clone();

        std::thread::spawn(move || {
            app.db
                .write(|_| {
                    held.send(()).unwrap();
                    let _ = freed.recv();

                    Ok(())
                })
                .unwrap()
        })
    };
    holding.recv().unwrap();
    let releasing = {
        let owner = owner.clone();

        tokio::spawn(async move { owner.send(Method::POST, "/confluence/imports/DOC/release", None).await })
    };

    // Once the release has begun, an import or sync of the space is refused rather than kept waiting...
    let deadline = Instant::now() + Duration::from_secs(10);
    let refusal = loop {
        if let Err(error) = claim_at_once(&app, "DOC") {
            break error;
        }

        assert!(Instant::now() < deadline, "the release never began");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!((refusal.status, refusal.message), (StatusCode::CONFLICT, releasing_message("DOC")));

    // ...and so is a second release of it...
    let second = tokio::time::timeout(Duration::from_secs(2), owner.refused(Method::POST, "/confluence/imports/DOC/release", None)).await;
    assert_eq!(second.expect("a second release waited for the database"), (StatusCode::CONFLICT, releasing_message("DOC")));

    // ...and one of another space starts at once, though the release still waits for the database.
    assert!(claim_at_once(&app, "MIR").is_ok());
    assert!(!releasing.is_finished(), "the release still waits for the database");

    free.send(()).unwrap();
    writer.join().unwrap();
    let (status, answer) = releasing.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Done, the space is no Confluence import any more, and its key is free to claim again.
    drop(running::claim(&app, FIRST_ORG, "DOC").unwrap());
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
}

/// Marks the organization by `column` as one that is to be deleted (TEAM-63, `delete_after`) or
/// suspended (TEAM-178, `suspended_at`), or takes that back.
fn freeze(app: &App, column: &str, frozen: bool) {
    let value = if frozen { "'2026-01-08T00:00:00.000Z'" } else { "NULL" };

    app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET {column} = {value} WHERE id = ?1"), [FIRST_ORG])?)).unwrap();
}

fn space_exists(app: &App, key: &str) -> bool {
    app.read(|connection| query_one(connection, "SELECT id FROM wiki_space WHERE key = ?1", [key], |row| row.get::<_, Id>(0))).unwrap().is_some()
}

fn body_of(app: &App, space: &str, title: &str) -> String {
    let id = space_id(app, space);

    app.read(|connection| query_one(connection, "SELECT body FROM wiki_page WHERE space_id = ?1 AND title = ?2", (id, title), |row| row.get(0)))
        .unwrap()
        .unwrap_or_else(|| panic!("no page \"{title}\" in {space}"))
}

fn assert_frozen(status: StatusCode, answer: &Value, what: &str) {
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::LOCKED, Some("org_frozen")), "{what}: {answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_is_to_be_deleted_refuses_imports_with_a_mode_syncs_and_letting_go() {
    let Setup { app, owner, fake, .. } = setup().await;
    import(&owner, "DOC", None).await;
    let before = ties(&app, "DOC");
    fake.take_requests();
    freeze(&app, "delete_after", true);

    let requests = [
        ("/confluence/imports/DOC/release", None),
        ("/confluence/imports/DOC/sync", None),
        ("/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": "copy" }))),
        ("/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": "sync" }))),
        ("/confluence/import", Some(json!({ "spaceKey": "DOC", "targetSpaceKey": "DOC" }))),
    ];

    for (path, body) in requests {
        let what = format!("{path} {body:?}");
        let (status, answer) = owner.send(Method::POST, path, body).await;
        assert_frozen(status, &answer, &what);
    }

    assert_eq!(ties(&app, "DOC"), before, "the mirror is left as it is");
    assert!(!space_exists(&app, "NEW"), "no space is created");
    assert!(fake.take_requests().is_empty(), "nothing is asked of Confluence");
    assert!(audited(&app, "twoWay").is_empty() && audited(&app, "confluenceSpace").is_empty());
    // It can still be read.
    assert_eq!(owner.get("/confluence/imports").await[0]["wikiSpaceKey"], "DOC");

    freeze(&app, "delete_after", false);
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_under_way_when_the_organization_can_only_be_read_by_now_stores_nothing_and_lets_go_of_nothing() {
    let Setup { app, owner, fake, .. } = setup().await;
    import(&owner, "DOC", None).await;
    fake.edit("2", "<p>Read me again.</p>");
    let before = ties(&app, "DOC");
    let guide = body_of(&app, "DOC", "Guide");

    for (column, body) in [
        ("delete_after", json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": "copy" })),
        ("suspended_at", json!({ "spaceKey": "DOC", "targetSpaceKey": "NEW", "mode": "sync" })),
        ("suspended_at", json!({ "spaceKey": "DOC", "targetSpaceKey": "DOC" })),
        ("delete_after", json!({ "spaceKey": "DOC", "targetSpaceKey": "DOC" })),
    ] {
        let started = import_held_up(&owner, &fake, body.clone()).await;
        freeze(&app, column, true);

        let (status, answer) = started.await.unwrap();
        assert_frozen(status, &answer, &body.to_string());
        freeze(&app, column, false);

        assert!(!space_exists(&app, "NEW"), "{body}: no space is created");
        assert_eq!(ties(&app, "DOC"), before, "{body}");
        assert_eq!(body_of(&app, "DOC", "Guide"), guide, "{body}: the change in Confluence is not stored");
    }

    assert!(audited(&app, "twoWay").is_empty() && audited(&app, "confluenceSpace").is_empty());
    // The imports refused claim the space no longer.
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
}
