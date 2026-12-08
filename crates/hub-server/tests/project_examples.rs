//! Sample issues and pages go with one button (TEAM-65): a template also writes sample pages
//! into a space of the project's own when the wiki is on, and `DELETE /api/projects/{key}/examples`
//! takes every example away in one transaction while the project keeps its configuration and
//! everything people made.

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::{other_org, test_app, Client};
use hub_core::templates::{ProjectTemplate, TEMPLATES};
use hub_core::DemoLanguage;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

async fn signed_in(app: &hub_app::App) -> Client {
    let mut client = Client::new(build_router(app.clone()));
    client.setup(false).await;

    client
}

fn template(id: &str) -> &'static ProjectTemplate {
    TEMPLATES.iter().find(|template| template.id == id).expect("a template")
}

fn count(app: &hub_app::App, sql: &str, project_id: i64) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [project_id], |row| row.get(0))?)).unwrap()
}

fn examples(app: &hub_app::App, project_id: i64) -> BTreeSet<(String, i64)> {
    app.read(|connection| {
        let mut statement = connection.prepare("SELECT kind, item_id FROM project_example WHERE project_id = ?1")?;
        let rows = statement.query_map([project_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

/// The pages of the project's spaces, as (id, title).
fn pages(app: &hub_app::App, project_id: i64) -> Vec<(i64, String)> {
    app.read(|connection| {
        let mut statement =
            connection.prepare("SELECT p.id, p.title FROM wiki_page p JOIN wiki_space s ON s.id = p.space_id WHERE s.project_id = ?1 ORDER BY p.id")?;
        let rows = statement.query_map([project_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

/// What makes up a project's configuration: board mode, types and statuses with their ids.
fn configuration(project: &Value) -> Value {
    let pick = |list: &Value, fields: &[&str]| -> Vec<Value> {
        list.as_array().unwrap().iter().map(|item| Value::Array(fields.iter().map(|field| item[*field].clone()).collect())).collect()
    };

    json!({
        "boardMode": project["boardMode"],
        "types": pick(&project["types"], &["id", "name", "level", "icon", "position"]),
        "statuses": pick(&project["statuses"], &["id", "name", "category", "position", "onBoard"]),
        "transitions": project["transitions"],
        "members": project["members"],
    })
}

/// A page as it is, leaving out what describes its space (how many pages it has).
async fn page_of(client: &mut Client, id: &Value) -> Value {
    let page = client.get(&format!("/api/m/wiki/pages/{id}")).await;

    json!(["id", "spaceId", "parentId", "title", "body", "version", "updatedAt", "breadcrumbs", "children", "backlinks"].map(|field| page[field].clone()))
}

async fn make(client: &mut Client, key: &str, template: &str, language: &str) -> Value {
    client.post("/api/projects", json!({ "key": key, "name": format!("{key} project"), "template": template, "language": language })).await
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_examples_of_every_template_leaves_its_configuration_and_what_people_wrote() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;

    for (number, template) in TEMPLATES.iter().enumerate() {
        for language in [DemoLanguage::En, DemoLanguage::Pl] {
            let key = format!("R{number}{}", language.code().to_uppercase());
            let what = format!("{} in {}", template.id, language.code());
            let made = make(&mut client, &key, template.id, language.code()).await;
            let id = made["id"].as_i64().unwrap();
            let total = template.samples.len() + template.sprints.len() + template.versions.len() + template.pages.len();
            assert_eq!(made["exampleCount"], total, "{what}");

            // People write an issue and a page of their own next to the samples.
            let theirs = client.post("/api/issues", json!({ "projectKey": key, "summary": "Written by a person", "labels": ["mine"] })).await;
            let their_key = theirs["key"].as_str().unwrap().to_string();
            let page = client.post(&format!("/api/m/wiki/spaces/{key}/pages"), json!({ "title": "Our own notes", "body": "Kept." })).await;
            let issue_before = client.get(&format!("/api/issues/{their_key}")).await;
            let page_before = page_of(&mut client, &page["id"]).await;
            let before = client.get(&format!("/api/projects/{key}")).await;

            let removed = client.delete(&format!("/api/projects/{key}/examples")).await;
            assert_eq!(
                removed,
                json!({
                    "issues": template.samples.len(),
                    "pages": template.pages.len(),
                    "sprints": template.sprints.len(),
                    "versions": template.versions.len(),
                    "kept": 0,
                }),
                "{what}"
            );

            let after = client.get(&format!("/api/projects/{key}")).await;
            assert_eq!(configuration(&after), configuration(&before), "{what}: the configuration stays");
            assert_eq!(after["exampleCount"], 0, "{what}");
            assert!(after["sprints"].as_array().unwrap().is_empty() && after["versions"].as_array().unwrap().is_empty(), "{what}");
            assert_eq!(after["labels"], json!(["mine"]), "{what}: only the labels people use are left");
            assert_eq!(count(&app, "SELECT count(*) FROM issue WHERE project_id = ?1", id), 1, "{what}: only theirs is left");
            assert_eq!(pages(&app, id), vec![(page["id"].as_i64().unwrap(), "Our own notes".to_string())], "{what}: only their page is left");
            assert!(examples(&app, id).is_empty(), "{what}");

            // What people wrote is not touched at all.
            assert_eq!(client.get(&format!("/api/issues/{their_key}")).await, issue_before, "{what}");
            assert_eq!(page_of(&mut client, &page["id"]).await, page_before, "{what}");
            // The space stays, as part of the project.
            assert_eq!(client.get(&format!("/api/m/wiki/spaces/{key}")).await["projectKey"], key, "{what}");

            // Once more: nothing left, nothing refused, nothing changed.
            let again = client.delete(&format!("/api/projects/{key}/examples")).await;
            assert_eq!(again, json!({ "issues": 0, "pages": 0, "sprints": 0, "versions": 0, "kept": 0 }), "{what}");
            assert_eq!(client.get(&format!("/api/projects/{key}")).await, after, "{what}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_people_built_on_an_example_keeps_it_and_nothing_of_theirs_moves() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();
    let (sprint, version) = (project["sprints"][0]["id"].clone(), project["versions"][0]["id"].clone());

    // WEB-1 is the epic, WEB-2 a story under it with a subtask (WEB-4); the story WEB-3 under the
    // epic too.
    assert_eq!(web.samples[0].kind, "Epic");
    assert_eq!((web.samples[1].parent, web.samples[3].parent, web.samples[3].kind), (Some(0), Some(1), "Subtask"));
    let story = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Our story in the epic", "parentKey": "WEB-1" })).await;
    let subtask_type = project["types"].as_array().unwrap().iter().find(|kind| kind["level"] == "subtask").unwrap()["id"].clone();
    let subtask =
        client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Our subtask", "parentKey": "WEB-3", "typeId": subtask_type })).await;
    let in_sprint = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Ours, in the sample sprint", "sprintId": sprint })).await;
    let in_version = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Ours, in the sample release", "versionId": version })).await;
    let about = pages(&app, id)[0].clone();
    assert_eq!(about.1, web.pages[0].title.en);
    let their_page = client.post("/api/m/wiki/spaces/WEB/pages", json!({ "title": "Our page under the sample", "parentId": about.0 })).await;
    let theirs: Vec<Value> = [&story, &subtask, &in_sprint, &in_version].iter().map(|issue| issue["key"].clone()).collect();
    let mut before = Vec::new();
    for key in &theirs {
        before.push(client.get(&format!("/api/issues/{}", key.as_str().unwrap())).await);
    }
    let their_page_before = page_of(&mut client, &their_page["id"]).await;

    let removed = client.delete("/api/projects/WEB/examples").await;

    // Kept: the epic (our story), WEB-3 (our subtask), the sprint, the release and the page "About
    // this space"; everything else of the template goes.
    let left_samples: BTreeSet<String> = ["WEB-1", "WEB-3"].map(String::from).into();
    assert_eq!(removed["kept"], 5, "{removed}");
    assert_eq!(removed["issues"], web.samples.len() - 2, "{removed}");
    assert_eq!(removed["pages"], web.pages.len() - 1, "{removed}");
    assert_eq!((removed["sprints"].clone(), removed["versions"].clone()), (json!(0), json!(0)), "{removed}");

    for (key, earlier) in theirs.iter().zip(&before) {
        assert_eq!(&client.get(&format!("/api/issues/{}", key.as_str().unwrap())).await, earlier, "{key} is untouched");
    }
    assert_eq!(page_of(&mut client, &their_page["id"]).await, their_page_before, "their page is untouched");
    for key in &left_samples {
        client.get(&format!("/api/issues/{key}")).await;
    }
    let after = client.get("/api/projects/WEB").await;
    assert_eq!(after["sprints"][0]["id"], sprint);
    assert_eq!(after["versions"][0]["id"], version);
    assert_eq!(pages(&app, id).iter().map(|(_, title)| title.as_str()).collect::<Vec<_>>(), [web.pages[0].title.en, "Our page under the sample"]);

    // What was kept is theirs now: no example is left, and the banner goes.
    assert!(examples(&app, id).is_empty());
    assert_eq!(after["exampleCount"], 0);
    assert_eq!(client.delete("/api/projects/WEB/examples").await["kept"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completed_sample_sprint_stays_as_history() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let project = make(&mut client, "WEB", "web", "en").await;
    let sprint = project["sprints"][0]["id"].clone();

    client.post(&format!("/api/sprints/{sprint}/start"), json!({})).await;
    client.post(&format!("/api/sprints/{sprint}/complete"), json!({ "moveTo": null })).await;
    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!((removed["sprints"].clone(), removed["kept"].clone()), (json!(0), json!(1)), "{removed}");
    let after = client.get("/api/projects/WEB").await;
    assert_eq!(after["sprints"][0]["id"], sprint);
    assert_eq!(after["sprints"][0]["state"], "closed");
    assert_eq!(after["issueCount"], 0, "the samples that were in it went");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_or_page_that_reuses_the_id_of_a_deleted_sample_is_never_removed() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();

    // The last sample issue goes, and somebody's issue gets its id.
    let last = format!("WEB-{}", web.samples.len());
    let last_id = client.get(&format!("/api/issues/{last}")).await["id"].clone();
    client.delete(&format!("/api/issues/{last}")).await;
    let theirs = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Written by a person" })).await;
    assert_eq!(client.get(&format!("/api/issues/{}", theirs["key"].as_str().unwrap())).await["id"], last_id, "the test needs the id given again");

    // The sample space goes with its pages, and somebody's page in a new space of the project gets
    // the id of one of them: the rows went with the pages, also when the space took them.
    let sample_pages: Vec<i64> = pages(&app, id).into_iter().map(|(page_id, _)| page_id).collect();
    client.delete("/api/m/wiki/spaces/WEB").await;
    assert!(!examples(&app, id).iter().any(|(kind, _)| kind == "page"), "the pages' rows went with the space");
    client.post("/api/m/wiki/spaces", json!({ "key": "NOTES", "name": "Notes", "projectKey": "WEB" })).await;
    let page = client.post("/api/m/wiki/spaces/NOTES/pages", json!({ "title": "Our notes" })).await;
    assert!(sample_pages.contains(&page["id"].as_i64().unwrap()), "the test needs the id of a sample page given again: {sample_pages:?} {}", page["id"]);

    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!(removed["issues"], web.samples.len() - 1, "{removed}");
    assert_eq!(removed["pages"], 0, "{removed}");
    client.get(&format!("/api/issues/{}", theirs["key"].as_str().unwrap())).await;
    assert_eq!(client.get(&format!("/api/m/wiki/pages/{}", page["id"])).await["title"], "Our notes");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_project_administrator_of_the_same_organization_removes_examples() {
    let app = test_app(modules());
    let mut admin = signed_in(&app).await;
    let (mut member, _) = admin.member("Mia Member", "mia@example.com").await;
    let (mut stranger, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let project = make(&mut admin, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();
    let total = examples(&app, id).len();
    // The other organization has a WEB of its own, from the same template, with a space WEB of its own.
    let their = make(&mut stranger, "WEB", "web", "pl").await;
    let shop_id = make(&mut admin, "SHOP", "mobile", "en").await["id"].as_i64().unwrap();
    let shop_total = examples(&app, shop_id).len();
    assert_eq!(stranger.get("/api/m/wiki/spaces/WEB").await["projectKey"], "WEB", "space keys are unique within an organization");

    // A member who is not an administrator of the project.
    let (status, answer) = member.send(Method::DELETE, "/api/projects/WEB/examples", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(member.get("/api/projects/WEB").await["exampleCount"], total, "a member sees how many are left");

    // Another organization: a project of ours is no more there than one that does not exist.
    let refused = stranger.send(Method::DELETE, "/api/projects/SHOP/examples", None).await;
    assert_eq!(refused.0, StatusCode::NOT_FOUND);
    assert_eq!(refused, stranger.send(Method::DELETE, "/api/projects/NONE/examples", None).await);
    let unseen = stranger.send(Method::GET, "/api/projects/SHOP", None).await;
    assert_eq!(unseen, stranger.send(Method::GET, "/api/projects/NONE", None).await, "nor how many examples it has");
    assert_eq!(examples(&app, id).len(), total);
    assert_eq!(examples(&app, shop_id).len(), shop_total);

    // Their own WEB goes, ours stays.
    let removed = stranger.delete("/api/projects/WEB/examples").await;
    assert_eq!(removed["kept"], 0);
    assert!(examples(&app, their["id"].as_i64().unwrap()).is_empty());
    assert_eq!(examples(&app, id).len(), total, "the same key in another organization is another project");
    assert_eq!(admin.get("/api/projects/WEB").await["exampleCount"], total);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_wiki_off_a_template_makes_no_pages_and_removal_still_works() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");

    // Off for the whole instance (and so the Confluence import that needs it): no space, no page.
    client.put("/api/admin/modules/confluence", json!({ "enabled": false })).await;
    client.put("/api/admin/modules/wiki", json!({ "enabled": false })).await;
    let project = make(&mut client, "OFF", "web", "en").await;
    let id = project["id"].as_i64().unwrap();
    assert!(pages(&app, id).is_empty());
    assert_eq!(count(&app, "SELECT count(*) FROM wiki_space WHERE project_id = ?1", id), 0);
    assert_eq!(project["exampleCount"], web.samples.len() + web.sprints.len() + web.versions.len());
    let removed = client.delete("/api/projects/OFF/examples").await;
    assert_eq!((removed["issues"].clone(), removed["pages"].clone()), (json!(web.samples.len()), json!(0)));
    assert!(examples(&app, id).is_empty());

    // Switched off for the project after its pages were made: they still go.
    client.put("/api/admin/modules/wiki", json!({ "enabled": true })).await;
    let project = make(&mut client, "LATER", "web", "en").await;
    let id = project["id"].as_i64().unwrap();
    assert_eq!(pages(&app, id).len(), web.pages.len());
    client.put("/api/projects/LATER/modules/wiki", json!({ "enabled": false })).await;
    let removed = client.delete("/api/projects/LATER/examples").await;
    assert_eq!(removed["pages"], web.pages.len());
    assert!(pages(&app, id).is_empty());
    assert!(examples(&app, id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_made_before_the_wiki_was_switched_off_for_the_instance_still_go() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();
    assert_eq!(pages(&app, id).len(), web.pages.len());

    client.put("/api/admin/modules/confluence", json!({ "enabled": false })).await;
    client.put("/api/admin/modules/wiki", json!({ "enabled": false })).await;
    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!((removed["pages"].clone(), removed["kept"].clone()), (json!(web.pages.len()), json!(0)), "{removed}");
    assert!(pages(&app, id).is_empty());
    assert!(examples(&app, id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtask_under_a_sample_story_keeps_the_story_and_the_epic_above_it() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;

    // WEB-3 is a story under the epic WEB-1; somebody's subtask under WEB-3 is the only addition.
    assert_eq!((web.samples[0].kind, web.samples[2].parent), ("Epic", Some(0)));
    let subtask_type = project["types"].as_array().unwrap().iter().find(|kind| kind["level"] == "subtask").unwrap()["id"].clone();
    let subtask =
        client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Our subtask", "parentKey": "WEB-3", "typeId": subtask_type })).await;

    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!((removed["issues"].clone(), removed["kept"].clone()), (json!(web.samples.len() - 2), json!(4)), "{removed}");
    assert_eq!(client.get("/api/issues/WEB-1").await["key"], "WEB-1");
    assert_eq!(client.get("/api/issues/WEB-3").await["parentKey"], "WEB-1", "the story is still in its epic");
    assert_eq!(client.get(&format!("/api/issues/{}", subtask["key"].as_str().unwrap())).await["parentKey"], "WEB-3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_under_a_sample_child_page_keeps_it_and_the_page_above_it() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();

    // "Definition of done" hangs under "About this space"; somebody's page under it is the only addition.
    assert_eq!((web.pages[1].parent, web.pages[2].parent), (Some(0), None));
    let sample = pages(&app, id);
    let (about, done) = (sample[0].0, sample[1].0);
    let theirs = client.post("/api/m/wiki/spaces/WEB/pages", json!({ "title": "Our page", "parentId": done })).await;

    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!((removed["pages"].clone(), removed["kept"].clone()), (json!(web.pages.len() - 2), json!(2)), "{removed}");
    assert_eq!(client.get(&format!("/api/m/wiki/pages/{about}")).await["parentId"], Value::Null);
    assert_eq!(client.get(&format!("/api/m/wiki/pages/{done}")).await["parentId"], about, "the page is still under the one above it");
    assert_eq!(client.get(&format!("/api/m/wiki/pages/{}", theirs["id"])).await["parentId"], done);
}

#[tokio::test(flavor = "multi_thread")]
async fn sample_pages_whose_space_left_the_project_stay() {
    for (key, moved_to) in [("WEB", json!("OTHER")), ("WEBB", Value::Null)] {
        let app = test_app(modules());
        let mut client = signed_in(&app).await;
        let web = template("web");
        let project = make(&mut client, key, "web", "en").await;
        let id = project["id"].as_i64().unwrap();
        client.post("/api/projects", json!({ "key": "OTHER", "name": "Other" })).await;
        let sample: Vec<Value> = pages(&app, id).into_iter().map(|(page_id, _)| json!(page_id)).collect();
        assert_eq!(sample.len(), web.pages.len());

        let space = client.patch(&format!("/api/m/wiki/spaces/{key}"), json!({ "projectKey": moved_to })).await;
        assert_eq!(space["projectKey"], moved_to, "{space}");
        let mut before = Vec::new();
        for page in &sample {
            before.push(page_of(&mut client, page).await);
        }

        let removed = client.delete(&format!("/api/projects/{key}/examples")).await;

        assert_eq!((removed["pages"].clone(), removed["kept"].clone()), (json!(0), json!(web.pages.len())), "{moved_to}: {removed}");
        for (page, earlier) in sample.iter().zip(&before) {
            assert_eq!(&page_of(&mut client, page).await, earlier, "{moved_to}: page {page} is untouched");
        }
        assert!(examples(&app, id).is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_attachment_files_of_the_sample_issues_that_go_are_deleted() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    make(&mut client, "WEB", "web", "en").await;

    // An attachment on the sample WEB-2, its file on disk.
    let file = app.config.attachments_dir().join("sample-notes");
    std::fs::create_dir_all(app.config.attachments_dir()).unwrap();
    std::fs::write(&file, "notes").unwrap();
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO attachment (issue_id, uploader_id, filename, mime, size, path, created_at)
                 SELECT id, 1, 'notes.txt', 'text/plain', 5, 'sample-notes', '2026-01-01' FROM issue WHERE key = 'WEB-2'",
                [],
            )?;

            Ok(())
        })
        .unwrap();
    assert!(file.exists(), "{}", file.display());

    client.delete("/api/projects/WEB/examples").await;

    assert!(!file.exists(), "{} is left behind", file.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_named_longer_than_a_space_may_be_still_starts_from_a_template() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    let name = format!("{} end", "A long name ".repeat(12));
    assert!(name.chars().count() > 121);

    let project = client.post("/api/projects", json!({ "key": "LONG", "name": name, "template": "web", "language": "en" })).await;

    assert_eq!(project["name"], name.trim());
    let space = client.get("/api/m/wiki/spaces/LONG").await;
    assert_eq!(space["projectKey"], "LONG");
    assert_eq!(space["name"].as_str().unwrap(), name.chars().take(120).collect::<String>().trim());
    assert_eq!(space["pageCount"], template("web").pages.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_wiki_in_the_build_the_examples_still_go() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;
    let web = template("web");
    let project = make(&mut client, "WEB", "web", "en").await;
    let id = project["id"].as_i64().unwrap();

    let removed = client.delete("/api/projects/WEB/examples").await;

    assert_eq!(removed, json!({ "issues": web.samples.len(), "pages": 0, "sprints": web.sprints.len(), "versions": web.versions.len(), "kept": 0 }));
    assert!(examples(&app, id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_key_already_taken_in_the_organization_gives_the_next_free_one() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    client.post("/api/m/wiki/spaces", json!({ "key": "WEB", "name": "Somebody's space" })).await;
    client.post("/api/m/wiki/spaces", json!({ "key": "WEB2", "name": "Another one" })).await;

    let project = make(&mut client, "WEB", "web", "en").await;

    let space = client.get("/api/m/wiki/spaces/WEB3").await;
    assert_eq!(space["projectKey"], "WEB");
    assert_eq!(space["pageCount"], template("web").pages.len());
    assert!(client.get("/api/m/wiki/spaces/WEB").await["projectKey"].is_null(), "the space that was there is left alone");
    assert_eq!(pages(&app, project["id"].as_i64().unwrap()).len(), template("web").pages.len());

    // A key of ten letters is cut to fit its number.
    client.post("/api/m/wiki/spaces", json!({ "key": "MARKETINGX", "name": "Taken" })).await;
    make(&mut client, "MARKETINGX", "marketing", "pl").await;
    assert_eq!(client.get("/api/m/wiki/spaces/MARKETING2").await["projectKey"], "MARKETINGX");
}
