//! Two-way sync (TEAM-58): pages made in the wiki in a space synced both ways are created in
//! Confluence on "Sync with Confluence", under the Confluence page of their parent; a mirrored
//! page deleted here goes to Confluence's trash on the next sync only when the person deleting it
//! asked for that, and otherwise stays deleted here only, without coming back.

mod common;

use axum::http::{Method, StatusCode};
use common::{person, person_in, test_app, Client, Fake};
use hub_app::db::query_one;
use hub_app::services::orgs::FIRST_ORG;
use hub_app::App;
use hub_core::Role;
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";
const EMAIL: &str = "anna@example.com";
const TOKEN: &str = "api-token-1234";

const ROOTED: &str = "This space was imported from one Confluence page down, so a page at its top would land outside it in Confluence; move this page under another page to create it there";
const NOT_ABOVE: &str = "The page above this one is not in Confluence and will not be sent there; move this page under a page that is to create it in Confluence";
const TITLE_TAKEN: &str = "Confluence already has another page with this title in the space; rename this page to create it there";
const NO_CREATE: &str = "Confluence refused to create the page; the token's account may not be allowed to add pages to this space";
const NO_DELETE: &str = "Confluence refused to move the page to the trash; the token's account may not be allowed to delete it";
const NO_TRASH: &str = "This space is not synced both ways with Confluence, so its pages can be deleted only here";

/// An application with an owner, a member, and the space DOC imported from a fake Confluence
/// (pages as (id, title, parent, storage)) and switched to two-way sync, its pages opened by a sync.
async fn two_way_space(pages: &[(&str, &str, Option<&str>, &str)]) -> (App, Client, Client, Fake) {
    let app = test_app();
    let owner = person(&app, "Ada Admin", Role::Admin);
    let member = person(&app, "Ewa Editor", Role::Member);
    let fake = Fake::start(BASIC).await;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));

    for (id, title, parent, storage) in pages {
        fake.add(id, title, *parent, storage);
    }

    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    owner.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    fake.take_requests();

    (app, owner, member, fake)
}

async fn two_way(owner: &Client, on: bool) -> Value {
    owner.put("/confluence/imports/DOC/two-way", json!({ "twoWay": on })).await
}

async fn sync(owner: &Client) -> Value {
    owner.post("/confluence/imports/DOC/sync", json!({})).await
}

/// The pages of DOC with this title.
async fn titled(client: &Client, title: &str) -> Vec<Value> {
    let nodes = client.get("/wiki/spaces/DOC/tree").await;
    let mut found = Vec::new();

    for node in nodes.as_array().unwrap().iter().filter(|node| node["title"] == title) {
        found.push(client.get(&format!("/wiki/pages/{}", node["id"])).await);
    }

    found
}

async fn page(client: &Client, title: &str) -> Value {
    let mut found = titled(client, title).await;
    assert_eq!(found.len(), 1, "one page \"{title}\": {found:?}");

    found.remove(0)
}

async fn create(client: &Client, title: &str, parent: Option<&Value>, body: &str) -> Value {
    client.post("/wiki/spaces/DOC/pages", json!({ "title": title, "body": body, "parentId": parent.map(|parent| parent["id"].clone()) })).await
}

async fn delete(client: &Client, page: &Value, trash: bool) -> Value {
    let (status, answer) = client.send(Method::DELETE, &format!("/wiki/pages/{}?recursive=true&trash={trash}", page["id"]), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    answer
}

fn reasons(held: &Value) -> Vec<(String, String)> {
    held.as_array()
        .expect("a list")
        .iter()
        .map(|entry| (entry["title"].as_str().unwrap().to_string(), entry["reason"].as_str().unwrap().to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_made_in_a_two_way_space_is_created_once_in_confluence_under_its_parent() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    let home = page(&member, "Home").await;

    let made = create(&member, "Setup", Some(&home), "Install **it**.").await;
    assert_eq!(made["sourceId"], Value::Null);
    assert!(fake.take_creates().is_empty(), "nothing goes before the sync");

    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["refused"].clone(), report["failed"].clone()), (Some(1), json!([]), json!([])), "{report}");

    let creates = fake.take_creates();
    assert_eq!(creates.len(), 1, "{creates:?}");
    let (id, body) = &creates[0];
    assert_eq!((body["type"].as_str(), body["title"].as_str(), body["space"]["key"].as_str()), (Some("page"), Some("Setup"), Some("DOC")));
    assert_eq!(body["ancestors"], json!([{ "id": "1" }]), "under the Confluence page of its parent");
    assert_eq!(body["version"]["message"], "Edited in team-hub by Ewa Editor");
    assert!(!body.to_string().contains("@example.com"), "no e-mail address goes to Confluence");
    assert!(body["body"]["storage"]["value"].as_str().unwrap().contains("<strong>it</strong>"), "{body}");
    assert_eq!(fake.titled("Setup").map(|(id, parent, _)| (id, parent)), Some((id.clone(), Some("1".to_string()))));

    // The page here mirrors it now, where it was, and stays open for editing.
    let setup = page(&member, "Setup").await;
    assert_eq!(setup["id"], made["id"]);
    assert_eq!((setup["sourceId"].as_str(), setup["sourceVersion"].as_i64(), setup["locked"].as_bool()), (Some(id.as_str()), Some(1), Some(false)));
    assert!(setup["sourceUrl"].as_str().unwrap().contains(id.as_str()), "{setup}");
    assert_eq!((setup["parentId"].clone(), setup["version"].as_i64()), (home["id"].clone(), Some(1)));

    // Once: the next sync creates nothing, and the fetch finds the page as it is.
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["unchanged"].as_i64(), report["created"].as_i64()), (Some(0), Some(2), Some(0)), "{report}");
    assert!(fake.take_creates().is_empty());
    assert_eq!(titled(&member, "Setup").await.len(), 1);

    // An edit made to it afterwards goes back as any edit of a mirrored page does.
    member.patch(&format!("/wiki/pages/{}", setup["id"]), json!({ "body": "Install it twice.", "baseVersion": 1 })).await;
    assert_eq!(sync(&owner).await["pushed"], 1);
    assert_eq!(fake.page(id).0, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_waits_for_its_parent_and_goes_in_the_sync_its_parent_goes() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;

    // Made top-level here, with a child: both go in one sync, the parent first.
    let area = create(&member, "Area", None, "A place.").await;
    create(&member, "Room", Some(&area), "In the area.").await;
    let report = sync(&owner).await;
    assert_eq!(report["createdRemote"], 2, "{report}");
    let creates = fake.take_creates();
    assert_eq!(creates.iter().map(|(_, body)| body["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Area", "Room"]);
    assert_eq!(creates[0].1["ancestors"], json!([]), "at the top of the space");
    assert_eq!(creates[1].1["ancestors"], json!([{ "id": creates[0].0 }]), "under the page its parent became");

    // When the parent cannot be created, the child waits for it, and says nothing of its own.
    let shed = create(&member, "Shed", None, "Tools.").await;
    create(&member, "Rake", Some(&shed), "For leaves.").await;
    fake.with(|upstream| upstream.post_failures.push((403, false)));
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), reasons(&report["failed"]), report["refused"].clone()), (Some(0), vec![("Shed".to_string(), NO_CREATE.to_string())], json!([])), "{report}");
    assert!(fake.titled("Shed").is_none() && fake.titled("Rake").is_none());

    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["failed"].clone()), (Some(2), json!([])), "{report}");
    let (shed_id, _, _) = fake.titled("Shed").unwrap();
    assert_eq!(fake.titled("Rake").map(|(_, parent, _)| parent), Some(Some(shed_id)));

    // Parents go first by where they sit, not by when they were made: a page made first and moved
    // under a page made after it goes in the same sync, after it.
    let hall = create(&member, "Hall", None, "Made first.").await;
    let wing = create(&member, "Wing", None, "Made after.").await;
    member.post(&format!("/wiki/pages/{}/move", hall["id"]), json!({ "parentId": wing["id"], "position": 0 })).await;
    fake.take_creates();
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["refused"].clone(), report["failed"].clone()), (Some(2), json!([]), json!([])), "{report}");
    let creates = fake.take_creates();
    assert_eq!(creates.iter().map(|(_, body)| body["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Wing", "Hall"]);
    assert_eq!(creates[1].1["ancestors"], json!([{ "id": creates[0].0 }]), "under the page Wing became");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_create_whose_answer_was_lost_leaves_one_page_on_each_side() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    let home = page(&member, "Home").await;
    create(&member, "Setup", Some(&home), "Install it.").await;

    // Confluence takes the page and the answer is lost; sent again, it is refused for its title.
    fake.with(|upstream| upstream.post_failures.push((500, true)));
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["failed"].clone()), (Some(1), json!([])), "{report}");
    assert_eq!(fake.take_creates().len(), 1);

    let (id, _, _) = fake.titled("Setup").expect("the page in Confluence");
    assert_eq!(page(&member, "Setup").await["sourceId"], id.as_str(), "the page here mirrors the one Confluence made");

    // The fetch does not bring that page in as a second one.
    sync(&owner).await;
    assert_eq!(titled(&member, "Setup").await.len(), 1);
    assert!(fake.take_creates().is_empty());
}

/// Confluence takes the create of Setup, and neither its answer nor the look-up after it comes
/// back: the push says it failed, and the page here mirrors nothing yet.
async fn a_create_lost_with_its_look_up(owner: &Client, member: &Client, fake: &Fake) -> String {
    fake.with(|upstream| {
        upstream.post_failures.push((400, true));
        upstream.find_failures.extend([None, Some(400)]);
    });
    let report = sync(owner).await;
    let failed: Vec<String> = reasons(&report["failed"]).into_iter().map(|(title, _)| title).collect();
    assert_eq!((report["createdRemote"].as_i64(), report["created"].as_i64(), failed), (Some(0), Some(0), vec!["Setup".to_string()]), "{report}");
    assert_eq!(fake.take_creates().len(), 1);

    // The fetch of the same sync leaves Confluence's copy to the next push.
    let (id, _, _) = fake.titled("Setup").expect("the page in Confluence");
    let pages = titled(member, "Setup").await;
    assert_eq!(pages.len(), 1, "{pages:?}");
    assert_eq!(pages[0]["sourceId"], Value::Null);

    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_create_whose_answer_and_look_up_were_lost_is_taken_by_the_next_sync() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    let home = page(&member, "Home").await;
    create(&member, "Setup", Some(&home), "Install it.").await;
    let id = a_create_lost_with_its_look_up(&owner, &member, &fake).await;

    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["refused"].clone(), report["created"].as_i64()), (Some(1), json!([]), Some(0)), "{report}");
    assert!(fake.take_creates().is_empty(), "not created a second time");
    assert_eq!(page(&member, "Setup").await["sourceId"], id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_edited_after_its_create_was_lost_is_taken_and_its_edit_goes_after() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    let home = page(&member, "Home").await;
    let made = create(&member, "Setup", Some(&home), "Install it.").await;
    let id = a_create_lost_with_its_look_up(&owner, &member, &fake).await;

    // Edited here before the next sync: Confluence has the first version.
    member.patch(&format!("/wiki/pages/{}", made["id"]), json!({ "body": "Install it twice.", "baseVersion": 1 })).await;
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["refused"].clone(), report["created"].as_i64()), (Some(1), json!([]), Some(0)), "{report}");
    assert!(fake.take_creates().is_empty());
    let setup = page(&member, "Setup").await;
    assert_eq!((setup["sourceId"].as_str(), setup["body"].as_str()), (Some(id.as_str()), Some("Install it twice.")), "{setup}");
    assert_eq!(fake.page(&id).0, 1);

    // The edit is still to send, and goes as any edit of a mirrored page does.
    assert_eq!(sync(&owner).await["pushed"], 1);
    let (version, storage) = fake.page(&id);
    assert_eq!(version, 2);
    assert!(storage.contains("twice"), "{storage}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_moved_to_the_trash_and_restored_in_confluence_comes_back() {
    let (_app, owner, member, fake) = two_way_space(&[
        ("1", "Home", None, "<p>Welcome.</p>"),
        ("2", "Guide", Some("1"), "<p>Read me.</p>"),
        ("3", "Step", Some("2"), "<p>First.</p>"),
    ])
    .await;
    delete(&member, &page(&member, "Guide").await, true).await;
    assert_eq!(sync(&owner).await["trashed"], 2);

    // Restored from Confluence's trash, as the delete dialog says it can be.
    fake.with(|upstream| {
        let trashed = std::mem::take(&mut upstream.trashed);
        upstream.pages.extend(trashed);
    });
    let report = sync(&owner).await;
    assert_eq!((report["created"].as_i64(), report["skipped"].as_i64()), (Some(2), Some(0)), "{report}");
    let guide = page(&member, "Guide").await;
    assert_eq!(guide["sourceId"], "2");
    let step = page(&member, "Step").await;
    assert_eq!((step["sourceId"].as_str(), step["parentId"].clone()), (Some("3"), guide["id"].clone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_cannot_be_created_says_why_and_pages_not_made_in_a_two_way_space_never_go() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>")]).await;

    // A page made while the space was synced one way is not sent once it is two-way.
    two_way(&owner, false).await;
    create(&member, "Old", None, "From before.").await;
    two_way(&owner, true).await;

    // A detached page is an ordinary page here: it is not created in Confluence, and a page under
    // it has nowhere to go there.
    let guide = page(&member, "Guide").await;
    member.post(&format!("/wiki/pages/{}/detach", guide["id"]), json!({})).await;
    create(&member, "Step", Some(&guide), "Under a detached page.").await;

    // A title Confluence has for another page in the space.
    let notes = create(&member, "Notes", None, "Mine.").await;
    fake.add("7", "Notes", None, "<p>Theirs.</p>");

    let report = sync(&owner).await;
    let mut refused = reasons(&report["refused"]);
    refused.sort();
    assert_eq!(refused, [("Notes".to_string(), TITLE_TAKEN.to_string()), ("Step".to_string(), NOT_ABOVE.to_string())], "{report}");
    assert_eq!(report["createdRemote"], 0);
    assert!(fake.take_creates().is_empty(), "neither Old, Guide, Step nor Notes was created");
    assert_eq!(fake.titled("Notes").map(|(id, _, _)| id), Some("7".to_string()), "the other page is not touched");

    // Renamed here, it goes.
    member.patch(&format!("/wiki/pages/{}", notes["id"]), json!({ "title": "My notes", "baseVersion": 1 })).await;
    assert_eq!(sync(&owner).await["createdRemote"], 1);
    assert!(fake.titled("My notes").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_at_the_top_of_a_space_imported_from_one_page_down_is_not_created() {
    let app = test_app();
    let owner = person(&app, "Ada Admin", Role::Admin);
    let fake = Fake::start(BASIC).await;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    fake.add("1", "Space home", None, "<p>All of it.</p>");
    fake.add("2", "Team", Some("1"), "<p>Our part.</p>");
    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    owner.post("/confluence/import", json!({ "spaceKey": "DOC", "rootPageId": "2" })).await;
    two_way(&owner, true).await;
    sync(&owner).await;

    let team = page(&owner, "Team").await;
    create(&owner, "Loose", None, "At the top here.").await;
    create(&owner, "Inside", Some(&team), "Under the root.").await;

    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), reasons(&report["refused"])), (Some(1), vec![("Loose".to_string(), ROOTED.to_string())]), "{report}");
    assert_eq!(fake.titled("Inside").map(|(_, parent, _)| parent), Some(Some("2".to_string())));
    assert!(fake.titled("Loose").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_with_the_flag_moves_the_page_and_those_under_it_to_the_trash_once() {
    let (_app, owner, member, fake) = two_way_space(&[
        ("1", "Home", None, "<p>Welcome.</p>"),
        ("2", "Guide", Some("1"), "<p>Read me.</p>"),
        ("3", "Step", Some("2"), "<p>First.</p>"),
    ])
    .await;
    let guide = page(&member, "Guide").await;
    assert_eq!(guide["canTrashInSource"], true);
    let local = create(&member, "Scratch", None, "Mine only.").await;
    assert_eq!(local["canTrashInSource"], false, "nothing of it is in Confluence");

    assert_eq!(delete(&member, &guide, true).await["deleted"], 2);
    assert!(titled(&member, "Guide").await.is_empty() && titled(&member, "Step").await.is_empty());
    assert!(fake.take_deletes().is_empty(), "nothing goes before the sync");

    // A new page with the title of the one deleted: the trash goes first, so the title is free.
    let home = page(&member, "Home").await;
    let new_guide = create(&member, "Guide", Some(&home), "Rewritten.").await;
    fake.take_requests();

    let report = sync(&owner).await;
    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64(), report["failed"].clone(), report["refused"].clone()), (Some(2), Some(2), json!([]), json!([])), "{report}");
    // Trashing a page in Confluence moves its children up rather than with it: each goes on its own.
    assert_eq!(fake.take_deletes(), [("2".to_string(), String::new()), ("3".to_string(), String::new())], "once each, never purged");
    assert!(fake.in_trash("2") && fake.in_trash("3"));
    assert_eq!(fake.page("1").0, 1, "the rest is not touched");
    // Taken at once (204, no body): nothing is read back to find out what became of them.
    let read_back: Vec<String> = fake.take_requests().into_iter().map(|(path, ..)| path).filter(|path| path == "/rest/api/content/2" || path == "/rest/api/content/3").collect();
    assert!(read_back.is_empty(), "{read_back:?}");

    let report = sync(&owner).await;
    assert_eq!(report["trashed"], 0, "{report}");
    assert!(fake.take_deletes().is_empty());
    assert!(titled(&member, "Step").await.is_empty());
    let guides = titled(&member, "Guide").await;
    assert_eq!(guides.len(), 1, "the deleted one does not come back: {guides:?}");
    assert_eq!(guides[0]["id"], new_guide["id"]);
    assert_ne!(guides[0]["sourceId"], "2");
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_page_made_here_with_mirrored_pages_under_it_can_trash_those() {
    let (_app, owner, member, fake) =
        two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>"), ("3", "Step", Some("2"), "<p>First.</p>")]).await;

    // Detached, the guide is a page of this wiki only; the step under it still mirrors Confluence.
    let guide = page(&member, "Guide").await;
    member.post(&format!("/wiki/pages/{}/detach", guide["id"]), json!({})).await;
    assert_eq!(page(&member, "Guide").await["canTrashInSource"], true, "a page under it mirrors Confluence");

    assert_eq!(delete(&member, &guide, true).await["deleted"], 2);
    let report = sync(&owner).await;
    assert_eq!(report["trashed"], 1, "{report}");
    assert_eq!(fake.take_deletes(), [("3".to_string(), String::new())], "only the page that mirrors Confluence");
    assert!(!fake.in_trash("2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_made_here_like_one_already_mirrored_is_not_taken_for_it() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("7", "Notes", Some("1"), "<p>Theirs.</p>")]).await;
    let home = page(&member, "Home").await;

    // Same title, same parent, same text as the page here that mirrors Confluence's.
    let copy = create(&member, "Notes", Some(&home), "Theirs.").await;
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), reasons(&report["refused"])), (Some(0), vec![("Notes".to_string(), TITLE_TAKEN.to_string())]), "{report}");
    assert!(fake.take_creates().is_empty());

    let copy = member.get(&format!("/wiki/pages/{}", copy["id"])).await;
    assert_eq!(copy["sourceId"], Value::Null, "it does not mirror the other one's page");
    assert_eq!(titled(&member, "Notes").await.iter().filter(|page| page["sourceId"] == "7").count(), 1);

    // Same title and text as a page Confluence has under another parent, not mirrored here yet.
    let tips = create(&member, "Tips", Some(&home), "Short.").await;
    fake.add("8", "Tips", None, "<p>Short.</p>");
    let report = sync(&owner).await;
    assert_eq!(reasons(&report["refused"]), [("Notes".to_string(), TITLE_TAKEN.to_string()), ("Tips".to_string(), TITLE_TAKEN.to_string())], "{report}");
    assert!(fake.take_creates().is_empty());
    assert_eq!(member.get(&format!("/wiki/pages/{}", tips["id"])).await["sourceId"], Value::Null, "it does not take over the page at the top");
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_without_the_flag_is_local_and_the_page_does_not_come_back() {
    let (_app, owner, member, fake) = two_way_space(&[
        ("1", "Home", None, "<p>Welcome.</p>"),
        ("2", "Guide", None, "<p>Read me.</p>"),
        ("3", "Step", Some("2"), "<p>First.</p>"),
        ("4", "Other", None, "<p>More.</p>"),
    ])
    .await;

    delete(&member, &page(&member, "Guide").await, false).await;
    let report = sync(&owner).await;
    assert_eq!((report["trashed"].as_i64(), report["skipped"].as_i64(), report["created"].as_i64()), (Some(0), Some(2), Some(0)), "{report}");
    assert!(fake.take_deletes().is_empty(), "Confluence keeps the page");
    assert_eq!(fake.page("2").0, 1);
    assert!(titled(&member, "Guide").await.is_empty() && titled(&member, "Step").await.is_empty());

    // What Confluence adds under it later stays out too, as under an excluded page, however deep.
    fake.add("5", "Late", Some("2"), "<p>Added there.</p>");
    fake.add("6", "Later", Some("5"), "<p>Added under that.</p>");
    let report = sync(&owner).await;
    assert_eq!((report["skipped"].as_i64(), report["created"].as_i64()), (Some(4), Some(0)), "{report}");
    assert!(titled(&member, "Late").await.is_empty() && titled(&member, "Later").await.is_empty());

    // A page still mirrored here that Confluence moves under it goes on being synced.
    fake.with(|upstream| upstream.pages.iter_mut().find(|page| page.id == "4").unwrap().parent = Some("2".to_string()));
    fake.edit("4", "<p>Moved and changed.</p>");
    let report = sync(&owner).await;
    assert_eq!((report["skipped"].as_i64(), report["updated"].as_i64()), (Some(4), Some(1)), "{report}");
    assert_eq!(page(&member, "Other").await["body"], "Moved and changed.");

    // Synced one way, the trash cannot be asked for, and a deleted page comes back as it always did;
    // the page deleted while the space was two-way stays deleted.
    two_way(&owner, false).await;
    let home = page(&member, "Home").await;
    assert_eq!(home["canTrashInSource"], false);
    let refused = member.refused(Method::DELETE, &format!("/wiki/pages/{}?trash=true", home["id"]), None).await;
    assert_eq!(refused, (StatusCode::CONFLICT, NO_TRASH.to_string()));
    delete(&member, &home, false).await;
    sync(&owner).await;
    assert_eq!(titled(&member, "Home").await.len(), 1);
    assert!(titled(&member, "Guide").await.is_empty());
    assert!(fake.take_deletes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trash_confluence_refuses_is_not_brought_back_and_is_tried_again() {
    let (_app, owner, member, fake) =
        two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>"), ("3", "Other", None, "<p>More.</p>")]).await;
    delete(&member, &page(&member, "Guide").await, true).await;

    // Refused outright, and refused as "not found" as Data Center does it: the page is still there.
    for status in [403, 404] {
        fake.with(|upstream| upstream.delete_failures.push(status));
        let report = sync(&owner).await;
        assert_eq!((report["trashed"].as_i64(), reasons(&report["failed"])), (Some(0), vec![("Guide".to_string(), NO_DELETE.to_string())]), "{status}: {report}");
        assert_eq!(fake.take_deletes().len(), 1);
        assert!(!fake.in_trash("2"));
        assert!(titled(&member, "Guide").await.is_empty(), "the fetch does not bring it back");
    }

    assert_eq!(sync(&owner).await["trashed"], 1);
    assert_eq!(fake.take_deletes().len(), 1);
    assert!(fake.in_trash("2"));

    // A page someone already moved to the trash in Confluence is no longer there: that is done.
    delete(&member, &page(&member, "Other").await, true).await;
    fake.with(|upstream| {
        let index = upstream.pages.iter().position(|page| page.id == "3").unwrap();
        let page = upstream.pages.remove(index);
        upstream.trashed.push(page);
    });
    let report = sync(&owner).await;
    assert_eq!((report["trashed"].as_i64(), report["failed"].clone()), (Some(1), json!([])), "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_two_way_sync_off_keeps_a_waiting_trash_from_ever_being_sent() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>")]).await;
    delete(&member, &page(&member, "Guide").await, true).await;

    two_way(&owner, false).await;
    two_way(&owner, true).await;
    let report = sync(&owner).await;
    assert_eq!(report["trashed"], 0, "{report}");
    assert!(fake.take_deletes().is_empty());
    assert_eq!(fake.page("2").0, 1);
    assert!(titled(&member, "Guide").await.is_empty(), "still deleted here");
}

#[tokio::test(flavor = "multi_thread")]
async fn members_make_and_delete_pages_owners_sync_and_another_organization_cannot_touch_them() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>")]).await;
    let guide = page(&member, "Guide").await;
    create(&member, "Setup", None, "Install it.").await;

    assert_eq!(member.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await.0, StatusCode::FORBIDDEN);

    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let other = person_in(&app, 2, "Olga Other", Role::Admin);
    other.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    assert_eq!(other.refused(Method::DELETE, &format!("/wiki/pages/{}?trash=true", guide["id"]), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(other.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
    assert!(fake.take_deletes().is_empty() && fake.take_creates().is_empty(), "nothing was sent");
    assert_eq!(page(&member, "Guide").await["id"], guide["id"]);

    delete(&member, &guide, true).await;
    let report = sync(&owner).await;
    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64()), (Some(1), Some(1)), "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_deleted_here_while_confluence_creates_it_does_not_come_back_with_the_fetch() {
    let (_app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    let home = page(&member, "Home").await;
    let made = create(&member, "Setup", Some(&home), "Install it.").await;

    // Deleted here once the sync has sent it, before Confluence answers.
    let (arrived, release) = fake.hold_next_create();
    let (report, ()) = tokio::join!(sync(&owner), async {
        arrived.await.expect("the create reaches Confluence");
        delete(&member, &made, false).await;
        release.send(()).expect("the create goes on");
    });
    assert_eq!(fake.take_creates().len(), 1, "Confluence made it");
    assert_eq!((report["createdRemote"].as_i64(), report["created"].as_i64()), (Some(0), Some(0)), "{report}");
    assert!(titled(&member, "Setup").await.is_empty(), "the fetch of the same sync does not bring it back");

    // Nor does the next one; the page stays in Confluence, as nobody asked for its trash.
    let report = sync(&owner).await;
    assert_eq!((report["created"].as_i64(), report["trashed"].as_i64()), (Some(0), Some(0)), "{report}");
    assert!(titled(&member, "Setup").await.is_empty());
    assert!(fake.take_deletes().is_empty());
    assert!(fake.titled("Setup").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_made_here_does_not_take_over_a_confluence_page_this_space_leaves_out() {
    let app = test_app();
    let owner = person(&app, "Ada Admin", Role::Admin);
    let member = person(&app, "Ewa Editor", Role::Member);
    let fake = Fake::start(BASIC).await;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    fake.add("1", "Home", None, "<p>Welcome.</p>");
    // Each reads as the page made here will, under the same parent: one the import excludes, one
    // detached here, one deleted here.
    fake.add("2", "HR", Some("1"), "<p>Same.</p>");
    fake.add("3", "Old", Some("1"), "<p>Same.</p>");
    fake.add("4", "Gone", Some("1"), "<p>Same.</p>");
    owner.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    owner.post("/confluence/import", json!({ "spaceKey": "DOC", "exclude": ["HR"] })).await;
    two_way(&owner, true).await;
    sync(&owner).await;
    assert!(titled(&member, "HR").await.is_empty());
    member.post(&format!("/wiki/pages/{}/detach", page(&member, "Old").await["id"]), json!({})).await;
    delete(&member, &page(&member, "Gone").await, false).await;

    let home = page(&member, "Home").await;
    let mut made = Vec::new();

    for title in ["HR", "Old", "Gone"] {
        made.push(create(&member, title, Some(&home), "Same.").await);
    }

    let report = sync(&owner).await;
    let mut refused = reasons(&report["refused"]);
    refused.sort();
    let expected: Vec<(String, String)> = ["Gone", "HR", "Old"].iter().map(|title| (title.to_string(), TITLE_TAKEN.to_string())).collect();
    assert_eq!((report["createdRemote"].as_i64(), refused), (Some(0), expected), "{report}");
    assert!(fake.take_creates().is_empty());

    for made in &made {
        assert_eq!(member.get(&format!("/wiki/pages/{}", made["id"])).await["sourceId"], Value::Null, "{made}");
    }

    // Deleting them with the trash asked for sends nothing to Confluence.
    for made in &made {
        delete(&member, made, true).await;
    }

    assert_eq!(sync(&owner).await["trashed"], 0);
    assert!(fake.take_deletes().is_empty());
    assert!(titled(&member, "HR").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_organization_mirroring_the_same_space_neither_sends_nor_cancels_what_this_one_asked_for() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>")]).await;
    app.db
        .write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?))
        .unwrap();
    let other = person_in(&app, 2, "Olga Other", Role::Admin);
    other.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": EMAIL, "token": TOKEN })).await;
    other.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
    two_way(&other, true).await;
    sync(&other).await;
    assert_eq!(page(&other, "Guide").await["sourceId"], "2");

    delete(&member, &page(&member, "Guide").await, true).await;
    create(&member, "Setup", None, "Install it.").await;

    // The other organization's sync sends neither, and goes on bringing in its own Guide.
    fake.edit("2", "<p>Read me twice.</p>");
    let report = sync(&other).await;
    assert_eq!(
        (report["trashed"].as_i64(), report["createdRemote"].as_i64(), report["updated"].as_i64(), report["skipped"].as_i64()),
        (Some(0), Some(0), Some(1), Some(0)),
        "{report}"
    );
    assert!(fake.take_deletes().is_empty() && fake.take_creates().is_empty(), "nothing was sent");
    assert_eq!(page(&other, "Guide").await["body"], "Read me twice.");

    // Switching two-way sync off and on there does not cancel the trash asked for here.
    two_way(&other, false).await;
    two_way(&other, true).await;
    let report = sync(&owner).await;
    assert_eq!((report["trashed"].as_i64(), report["createdRemote"].as_i64()), (Some(1), Some(1)), "{report}");
    assert!(fake.in_trash("2"));
}

// ---------- letting go of Confluence (TEAM-65) and the organization's deletion (TEAM-63) ----------

fn create_message(count: usize, title: &str) -> String {
    format!(
        "Pages made here that wait to be created in Confluence: {count} ({title} among them). Sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence"
    )
}

fn one_way_create_message(count: usize, title: &str) -> String {
    format!(
        "Pages made here that wait to be created in Confluence: {count} ({title} among them). Switch two-way sync on and sync the space, moving or renaming those it does not create, or delete those pages here, before letting go of Confluence"
    )
}

fn trash_message(count: usize, title: &str) -> String {
    format!(
        "Pages deleted here that wait to be moved to the Confluence trash: {count} ({title} among them). Sync the space, or switch two-way sync off to keep them deleted here only, before letting go of Confluence"
    )
}

/// How many rows of `table` belong to the space `key`, by `space_id` or through its pages.
fn rows_of(app: &App, table: &str, key: &str) -> i64 {
    let sql = match table {
        "wiki_deleted" => "SELECT count(*) FROM wiki_deleted d JOIN wiki_space s ON s.id = d.space_id WHERE s.key = ?1".to_string(),
        _ => format!("SELECT count(*) FROM {table} t JOIN wiki_page p ON p.id = t.page_id JOIN wiki_space s ON s.id = p.space_id WHERE s.key = ?1"),
    };

    app.read(|connection| query_one(connection, &sql, [key], |row| row.get(0))).unwrap().unwrap()
}

async fn release(owner: &Client) -> (StatusCode, String) {
    owner.refused(Method::POST, "/confluence/imports/DOC/release", None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn letting_go_is_refused_while_a_page_waits_to_be_created_or_trashed_and_allowed_after_the_sync() {
    let (app, owner, member, fake) = two_way_space(&[
        ("1", "Home", None, "<p>Welcome.</p>"),
        ("2", "Guide", Some("1"), "<p>Read me.</p>"),
        ("3", "Notes", None, "<p>Old notes.</p>"),
    ])
    .await;
    let home = page(&member, "Home").await;

    // Pages made here, not in Confluence yet: all counted, the first by title named.
    create(&member, "Setup", Some(&home), "Install it.").await;
    create(&member, "Draft", None, "Later.").await;
    assert_eq!(release(&owner).await, (StatusCode::CONFLICT, create_message(2, "Draft")));
    assert_eq!(owner.get("/confluence/imports").await.as_array().map(Vec::len), Some(1), "nothing is let go of");

    let report = sync(&owner).await;
    assert_eq!(report["createdRemote"], 2, "{report}");

    // A page deleted with the trash asked for waits for the next sync; one deleted here only does not.
    delete(&member, &page(&member, "Guide").await, true).await;
    delete(&member, &page(&member, "Notes").await, false).await;
    assert_eq!(rows_of(&app, "wiki_deleted", "DOC"), 2);
    assert_eq!(release(&owner).await, (StatusCode::CONFLICT, trash_message(1, "Guide")));
    assert!(fake.take_deletes().is_empty(), "refusing sends nothing");

    let report = sync(&owner).await;
    assert_eq!(report["trashed"], 1, "{report}");
    assert!(fake.in_trash("2") && !fake.in_trash("3"));
    fake.take_requests();

    // Let go of: no queue and no page deleted here is left over, and nothing is asked of Confluence.
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
    assert_eq!(owner.get("/wiki/spaces/DOC").await["source"], "local");
    assert_eq!((rows_of(&app, "wiki_deleted", "DOC"), rows_of(&app, "confluence_create", "DOC")), (0, 0));
    assert!(titled(&member, "Guide").await.is_empty() && titled(&member, "Notes").await.is_empty(), "deleted pages stay deleted");
    assert_eq!(page(&member, "Setup").await["sourceId"], Value::Null, "an ordinary page now");
    assert!(fake.take_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn with_two_way_sync_off_a_page_waiting_to_be_created_still_refuses_and_a_waiting_trash_does_not() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", None, "<p>Read me.</p>")]).await;
    let draft = create(&member, "Draft", None, "Later.").await;
    delete(&member, &page(&member, "Guide").await, true).await;

    // Switched off, the trash asked for becomes a delete made here only; the page made here waits on.
    two_way(&owner, false).await;
    assert_eq!(release(&owner).await, (StatusCode::CONFLICT, one_way_create_message(1, "Draft")));

    delete(&member, &draft, false).await;
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
    assert_eq!((rows_of(&app, "wiki_deleted", "DOC"), rows_of(&app, "confluence_create", "DOC")), (0, 0));
    assert!(fake.take_deletes().is_empty() && fake.take_creates().is_empty(), "nothing went to Confluence");
    assert!(fake.titled("Guide").is_some(), "Confluence keeps the page deleted here");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_made_after_a_copy_once_or_after_letting_go_is_never_queued_and_nothing_is_sent() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>"), ("2", "Guide", Some("1"), "<p>Read me.</p>")]).await;

    // Copied once, while the space it comes from is synced both ways.
    let report = owner.post("/confluence/import", json!({ "spaceKey": "DOC", "targetSpaceKey": "COPY", "mode": "copy" })).await;
    assert_eq!(report["tie"], "released", "{report}");
    let made = member.post("/wiki/spaces/COPY/pages", json!({ "title": "Fresh", "body": "Mine only." })).await;
    assert_eq!((made["sourceId"].clone(), made["canTrashInSource"].as_bool()), (Value::Null, Some(false)), "{made}");
    assert_eq!(rows_of(&app, "confluence_create", "COPY"), 0);
    let copied: Vec<Value> = member.get("/wiki/spaces/COPY/tree").await.as_array().unwrap().iter().filter(|node| node["title"] == "Guide").cloned().collect();
    let (status, _) = member.send(Method::DELETE, &format!("/wiki/pages/{}?recursive=true&trash=false", copied[0]["id"]), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows_of(&app, "wiki_deleted", "COPY"), 0, "a page of a copy is deleted here only, with nothing to remember");

    // Let go of by hand: a page made afterwards is an ordinary page too.
    assert_eq!(owner.post("/confluence/imports/DOC/release", json!({})).await, json!([]));
    fake.take_requests();
    let home = page(&member, "Home").await;
    let after = create(&member, "After", Some(&home), "Made after letting go.").await;
    assert_eq!((after["sourceId"].clone(), after["canTrashInSource"].as_bool()), (Value::Null, Some(false)), "{after}");
    assert_eq!(rows_of(&app, "confluence_create", "DOC"), 0);
    assert_eq!(owner.refused(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await.0, StatusCode::NOT_FOUND);
    assert!(fake.take_creates().is_empty() && fake.take_requests().is_empty(), "nothing is sent or read");
}

/// Marks the organization by `column` as one that is to be deleted (TEAM-63, `delete_after`) or
/// suspended (TEAM-178, `suspended_at`), or takes that back.
fn freeze(app: &App, column: &str, frozen: bool) {
    let value = if frozen { "'2026-01-08T00:00:00.000Z'" } else { "NULL" };

    app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET {column} = {value} WHERE id = ?1"), [FIRST_ORG])?)).unwrap();
}

fn assert_frozen((status, answer): (StatusCode, Value)) {
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::LOCKED, Some("org_frozen")), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_under_way_sends_no_more_trashes_or_creates_once_the_organization_can_only_be_read() {
    let (app, owner, member, fake) = two_way_space(&[
        ("1", "Home", None, "<p>Welcome.</p>"),
        ("2", "Guide", None, "<p>Read me.</p>"),
        ("3", "Notes", None, "<p>Old notes.</p>"),
    ])
    .await;
    delete(&member, &page(&member, "Guide").await, true).await;
    delete(&member, &page(&member, "Notes").await, true).await;
    create(&member, "Setup", None, "Install it.").await;

    // Frozen while Confluence moves Guide to the trash: that is recorded, and nothing more goes.
    let (arrived, go_on) = fake.hold_next_delete();
    let (answer, ()) = tokio::join!(owner.send(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))), async {
        arrived.await.expect("the trash reaches Confluence");
        // The trash runs under the sync's claim: nobody lets go of the space meanwhile.
        assert_eq!(
            release(&owner).await,
            (StatusCode::CONFLICT, "The space DOC is being synced with Confluence; let go of Confluence once that is done".to_string())
        );
        freeze(&app, "delete_after", true);
        go_on.send(()).expect("the trash goes on");
    });
    assert_frozen(answer);
    assert_eq!(fake.take_deletes(), [("2".to_string(), String::new())], "Notes is not moved to the trash");
    assert!(fake.take_creates().is_empty(), "Setup is not created");
    assert!(fake.in_trash("2") && !fake.in_trash("3"));
    assert_eq!((rows_of(&app, "wiki_deleted", "DOC"), rows_of(&app, "confluence_create", "DOC")), (1, 1), "Guide is forgotten, as Confluence took it");

    // A sync asked for meanwhile is refused at once, and asks nothing of Confluence.
    fake.take_requests();
    assert_frozen(owner.send(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))).await);
    assert!(fake.take_requests().is_empty());
    freeze(&app, "delete_after", false);

    // Suspended while Confluence creates the first of two pages: it is recorded, the second page and
    // the edit wait.
    create(&member, "Draft", None, "Later.").await;
    let home = page(&member, "Home").await;
    member.patch(&format!("/wiki/pages/{}", home["id"]), json!({ "body": "Welcome, edited.", "baseVersion": home["version"] })).await;
    let (arrived, go_on) = fake.hold_next_create();
    let (answer, ()) = tokio::join!(owner.send(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))), async {
        arrived.await.expect("the create reaches Confluence");
        assert_eq!(release(&owner).await.0, StatusCode::CONFLICT, "the create runs under the sync's claim too");
        freeze(&app, "suspended_at", true);
        go_on.send(()).expect("the create goes on");
    });
    assert_frozen(answer);
    assert_eq!(fake.take_deletes(), [("3".to_string(), String::new())], "the trash went first, before the freeze");
    let creates = fake.take_creates();
    assert_eq!(creates.len(), 1, "{creates:?}");
    let first = creates[0].1["title"].as_str().unwrap().to_string();
    let second = if first == "Setup" { "Draft" } else { "Setup" };
    assert_eq!(page(&member, &first).await["sourceId"].as_str(), Some(creates[0].0.as_str()), "the page Confluence made is recorded");
    assert_eq!(page(&member, second).await["sourceId"], Value::Null);
    assert!(fake.take_writes().is_empty(), "the edit is not sent");
    assert_eq!(fake.page("1").0, 1);

    // Restored, the next sync sends the rest.
    freeze(&app, "suspended_at", false);
    let report = sync(&owner).await;
    assert_eq!((report["createdRemote"].as_i64(), report["pushed"].as_i64(), report["trashed"].as_i64()), (Some(1), Some(1), Some(0)), "{report}");
    assert_eq!(rows_of(&app, "confluence_create", "DOC"), 0);
}

/// The same once the account of the owner who runs the sync is suspended (TEAM-181): what goes to
/// Confluence goes in their name. Another owner syncs the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_sync_under_way_sends_nothing_more_once_the_account_of_whoever_runs_it_is_suspended() {
    let (app, owner, member, fake) = two_way_space(&[("1", "Home", None, "<p>Welcome.</p>")]).await;
    create(&member, "Setup", None, "Install it.").await;
    create(&member, "Draft", None, "Later.").await;
    let active = |active: bool| app.db.write(|tx| Ok(tx.execute("UPDATE user SET active = ?1 WHERE id = ?2", (active, owner.user.id))?)).unwrap();

    let (arrived, go_on) = fake.hold_next_create();
    let ((status, answer), ()) = tokio::join!(owner.send(Method::POST, "/confluence/imports/DOC/sync", Some(json!({}))), async {
        arrived.await.expect("the create reaches Confluence");
        active(false);
        go_on.send(()).expect("the create goes on");
    });
    assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("The administrator of this instance suspended the account of whoever started this")), "{answer}");
    assert_eq!((fake.take_creates().len(), rows_of(&app, "confluence_create", "DOC")), (1, 1), "the first page is recorded, the second waits");

    active(true);
    assert_eq!(sync(&owner).await["createdRemote"], 1);
}
