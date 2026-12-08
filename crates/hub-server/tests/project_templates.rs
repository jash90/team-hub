//! A project can start from a built-in template, in Polish or English (TEAM-65): the template's
//! types, statuses and board mode instead of the defaults, its sample issues with nobody
//! assigned, and every sample written down in `project_example`. The empty project stays as it was.

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::{keys, other_org, test_app, Client};
use hub_core::templates::{ProjectTemplate, REVIEW_STATUS, TASK_TYPE, TEMPLATES};
use hub_core::workflow::{DEFAULT_TYPES, KANBAN_STATUSES, SCRUM_STATUSES};
use hub_core::DemoLanguage;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const LANGUAGES: [DemoLanguage; 2] = [DemoLanguage::En, DemoLanguage::Pl];

async fn signed_in(app: &hub_app::App) -> Client {
    let mut client = Client::new(build_router(app.clone()));
    client.setup(false).await;

    client
}

/// Makes a sprint of nobody's template, so that the sprints of the template projects made next
/// do not get the same ids as their versions, and a sprint written down as a version (or the
/// other way round) is told apart.
async fn shift_sprint_ids(client: &mut Client) {
    client.post("/api/projects", json!({ "key": "PAD", "name": "Before the templates" })).await;
    client.post("/api/projects/PAD/sprints", json!({})).await;
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().expect("a list").iter().map(|item| item["name"].as_str().expect("a name").to_string()).collect()
}

/// The examples the project holds, as (kind, id).
fn examples(app: &hub_app::App, project_id: i64) -> BTreeSet<(String, i64)> {
    app.read(|connection| {
        let mut statement = connection.prepare("SELECT kind, item_id FROM project_example WHERE project_id = ?1")?;
        let rows = statement.query_map([project_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

/// Everything of `table` the project has, as ("kind", id) like `examples` writes it.
fn items(app: &hub_app::App, project_id: i64, table: &str) -> BTreeSet<(String, i64)> {
    app.read(|connection| {
        let mut statement = connection.prepare(&format!("SELECT id FROM {table} WHERE project_id = ?1"))?;
        let rows = statement.query_map([project_id], |row| Ok((table.to_string(), row.get(0)?)))?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

/// The pages of the project's spaces in the order they were made, as (id, space key, title,
/// body, parent title); none in a build without the wiki.
fn pages(app: &hub_app::App, project_id: i64) -> Vec<(i64, String, String, String, Option<String>)> {
    app.read(|connection| {
        let wiki: bool = connection.query_row("SELECT count(*) > 0 FROM sqlite_master WHERE name = 'wiki_page'", [], |row| row.get(0))?;
        if !wiki {
            return Ok(Vec::new());
        }
        let mut statement = connection.prepare(
            "SELECT p.id, s.key, p.title, p.body, parent.title FROM wiki_page p JOIN wiki_space s ON s.id = p.space_id
             LEFT JOIN wiki_page parent ON parent.id = p.parent_id WHERE s.project_id = ?1 ORDER BY p.id",
        )?;
        let rows = statement.query_map([project_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?.collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

struct IssueFacts {
    summary: String,
    description: String,
    kind: String,
    status: String,
    assignee: Option<i64>,
    parent: Option<String>,
    sprint: Option<i64>,
    version: Option<i64>,
    priority: i64,
    points: Option<f64>,
    labels: Vec<String>,
}

/// The project's issues in the order they were made.
fn issues(app: &hub_app::App, project_id: i64) -> Vec<(String, IssueFacts)> {
    app.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT i.key, i.summary, i.description, t.name, s.name, i.assignee_id, parent.key, i.sprint_id, i.version_id, i.priority, i.points,
                    (SELECT group_concat(label, ',') FROM (SELECT label FROM issue_label WHERE issue_id = i.id ORDER BY label))
             FROM issue i JOIN issue_type t ON t.id = i.type_id JOIN status s ON s.id = i.status_id LEFT JOIN issue parent ON parent.id = i.parent_id
             WHERE i.project_id = ?1 ORDER BY i.number",
        )?;
        let rows = statement
            .query_map([project_id], |row| {
                let labels: Option<String> = row.get(11)?;

                Ok((
                    row.get(0)?,
                    IssueFacts {
                        summary: row.get(1)?,
                        description: row.get(2)?,
                        kind: row.get(3)?,
                        status: row.get(4)?,
                        assignee: row.get(5)?,
                        parent: row.get(6)?,
                        sprint: row.get(7)?,
                        version: row.get(8)?,
                        priority: row.get(9)?,
                        points: row.get(10)?,
                        labels: labels.map(|labels| labels.split(',').map(String::from).collect()).unwrap_or_default(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;

        Ok(rows)
    })
    .unwrap()
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list
}

/// Checks that the project `key` is `template` written out in `language`, every piece of it.
async fn assert_made_from(client: &mut Client, app: &hub_app::App, key: &str, template: &ProjectTemplate, language: DemoLanguage) {
    let what = format!("{} in {}", template.id, language.code());
    let project = client.get(&format!("/api/projects/{key}")).await;
    let id = project["id"].as_i64().expect("an id");

    assert_eq!(project["boardMode"], template.board_mode.as_str(), "{what}");
    let types: Vec<(String, String, String)> = project["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| (kind["name"].as_str().unwrap().into(), kind["level"].as_str().unwrap().into(), kind["icon"].as_str().unwrap().into()))
        .collect();
    let expected: Vec<(String, String, String)> =
        template.types.iter().map(|kind| (kind.name.pick(language).into(), kind.level.as_str().into(), kind.icon.into())).collect();
    assert_eq!(types, expected, "{what}: the types");

    let statuses: Vec<(String, String, bool)> = project["statuses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|status| (status["name"].as_str().unwrap().into(), status["category"].as_str().unwrap().into(), status["onBoard"].as_bool().unwrap()))
        .collect();
    let expected: Vec<(String, String, bool)> =
        template.statuses.iter().map(|status| (status.name.pick(language).into(), status.category.as_str().into(), status.on_board)).collect();
    assert_eq!(statuses, expected, "{what}: the statuses");

    let labels: Vec<String> = project["labels"].as_array().unwrap().iter().map(|label| label.as_str().unwrap().to_string()).collect();
    assert_eq!(sorted(labels), sorted(template.labels(language).into_iter().map(String::from).collect()), "{what}: the labels");

    let sprints = project["sprints"].as_array().unwrap();
    assert_eq!(sprints.len(), template.sprints.len(), "{what}: the sprints");
    for (index, (sprint, goal)) in sprints.iter().zip(template.sprints).enumerate() {
        assert_eq!(sprint["name"], format!("{key} Sprint {}", index + 1), "{what}");
        assert_eq!(sprint["goal"], goal.pick(language), "{what}");
        assert_eq!(sprint["state"], "future", "{what}: a sample sprint waits to be started");
    }
    let versions: Vec<(String, String)> =
        project["versions"].as_array().unwrap().iter().map(|version| (version["name"].as_str().unwrap().into(), version["description"].as_str().unwrap().into())).collect();
    let expected: Vec<(String, String)> = template.versions.iter().map(|version| (version.name.into(), version.description.pick(language).into())).collect();
    assert_eq!(versions, expected, "{what}: the versions");
    let sprint_ids: Vec<i64> = sprints.iter().map(|sprint| sprint["id"].as_i64().unwrap()).collect();
    let version_ids: Vec<i64> = project["versions"].as_array().unwrap().iter().map(|version| version["id"].as_i64().unwrap()).collect();
    assert!(sprint_ids.iter().all(|id| !version_ids.contains(id)), "{what}: the test needs sprint ids that are not also version ids");

    let made = issues(app, id);
    assert_eq!(made.len(), template.samples.len(), "{what}: the samples");
    let keys: Vec<&String> = made.iter().map(|(key, _)| key).collect();

    for (index, ((_, issue), sample)) in made.iter().zip(template.samples).enumerate() {
        let sample_what = format!("{what}, sample {index}");
        let kind = template.types.iter().find(|kind| kind.name.en == sample.kind).unwrap();
        let status = template.statuses.iter().find(|status| status.name.en == sample.status).unwrap();
        let parent = sample.parent.map(|parent| keys[parent].clone());

        assert_eq!(issue.summary, sample.summary.pick(language), "{sample_what}");
        assert_eq!(issue.description, sample.description.pick(language), "{sample_what}");
        assert_eq!(issue.kind, kind.name.pick(language), "{sample_what}");
        assert_eq!(issue.status, status.name.pick(language), "{sample_what}");
        assert_eq!(issue.assignee, None, "{sample_what}: nobody is assigned");
        assert_eq!(issue.parent, parent, "{sample_what}");
        assert_eq!(issue.priority, sample.priority, "{sample_what}");
        assert_eq!(issue.points, sample.points, "{sample_what}");
        assert_eq!(issue.version, sample.version.map(|version| version_ids[version]), "{sample_what}");
        let sprint = sample.sprint.or_else(|| sample.parent.and_then(|parent| template.samples[parent].sprint));
        assert_eq!(issue.sprint, sprint.map(|sprint| sprint_ids[sprint]), "{sample_what}: its sprint, or its parent's");
        let labels: Vec<String> = sample.labels.iter().map(|label| label.pick(language).to_string()).collect();
        assert_eq!(issue.labels, sorted(labels), "{sample_what}");
    }

    // With the wiki on, the template's pages in a space of the project's own, keyed like it.
    let made_pages = pages(app, id);
    let expected_pages: Vec<(String, String, String, Option<String>)> = if app.module_enabled("wiki") {
        template
            .pages
            .iter()
            .map(|page| {
                (key.to_string(), page.title.pick(language).into(), page.body.pick(language).into(), page.parent.map(|parent| template.pages[parent].title.pick(language).into()))
            })
            .collect()
    } else {
        Vec::new()
    };
    let found: Vec<(String, String, String, Option<String>)> =
        made_pages.iter().map(|(_, space, title, body, parent)| (space.clone(), title.clone(), body.clone(), parent.clone())).collect();
    assert_eq!(found, expected_pages, "{what}: the pages");

    let recorded = examples(app, id);
    let page_items = made_pages.iter().map(|(page_id, ..)| ("page".to_string(), *page_id));
    let expected: BTreeSet<(String, i64)> =
        [items(app, id, "issue"), items(app, id, "sprint"), items(app, id, "version")].into_iter().flatten().chain(page_items).collect();
    assert_eq!(recorded, expected, "{what}: every sample, sprint, version and page is written down as an example, and nothing else");
    assert_eq!(recorded.len(), template.samples.len() + template.sprints.len() + template.versions.len() + expected_pages.len(), "{what}");
    assert_eq!(project["exampleCount"], recorded.len(), "{what}: the project tells how many are left");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_template_in_both_languages_makes_its_full_set_of_types_statuses_and_samples() {
    // With every module switched on: what they do when an issue is made must not get in the way.
    let app = test_app(modules());
    let mut client = signed_in(&app).await;
    // Somebody other than the one who starts the projects, who leads them and would be told, by
    // notification and by mail, of anything the samples gave them.
    let (_, lead) = client.member("Ola Lead", "ola@example.com").await;
    let mail = client.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "Acme Works <hello@hub.dev>" })).await;
    assert_eq!(mail["ready"], true, "{mail}");
    shift_sprint_ids(&mut client).await;

    for (number, template) in TEMPLATES.iter().enumerate() {
        for language in LANGUAGES {
            let key = format!("T{number}{}", language.code().to_uppercase());
            let project = client
                .post("/api/projects", json!({ "key": key, "name": "From a template", "template": template.id, "language": language.code(), "leadId": lead }))
                .await;
            assert_eq!(project["key"], key);

            assert_made_from(&mut client, &app, &key, template, language).await;
        }
    }

    // Samples assign nobody and mention nobody: nothing is told to anyone, by notification or mail.
    let told = || -> (i64, i64) {
        app.read(|connection| {
            Ok(connection.query_row("SELECT (SELECT count(*) FROM notification), (SELECT count(*) FROM mail_outbox)", [], |row| Ok((row.get(0)?, row.get(1)?)))?)
        })
        .unwrap()
    };
    assert_eq!(told(), (0, 0));

    // While one sample given to the lead tells them both ways.
    client.patch("/api/issues/T0EN-1", json!({ "assigneeId": lead })).await;
    assert_eq!(told(), (1, 1), "the lead would have been told");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_made_without_a_type_is_the_templates_task_in_either_language() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;

    for (number, template) in TEMPLATES.iter().enumerate() {
        for language in LANGUAGES {
            let key = format!("T{number}{}", language.code().to_uppercase());
            let project = client
                .post("/api/projects", json!({ "key": key, "name": "From a template", "template": template.id, "language": language.code() }))
                .await;

            // As the backlog's quick create sends it: no type. Support and marketing put another
            // standard type before their Task.
            let made = client.post("/api/issues", json!({ "projectKey": key, "summary": "Written by a person" })).await;
            let kind = project["types"].as_array().unwrap().iter().find(|kind| kind["id"] == made["typeId"]).expect("a type of the project");
            assert_eq!(kind["name"], TASK_TYPE.pick(language), "{key}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_project_is_made_as_before() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;

    // A language alone changes nothing: it is the language of a template.
    for (key, mode, language) in [("SCR", "scrum", None), ("KAN", "kanban", None), ("PLS", "scrum", Some("pl"))] {
        let mut body = json!({ "key": key, "name": "Empty", "boardMode": mode });
        if let Some(language) = language {
            body["language"] = json!(language);
        }
        let project = client.post("/api/projects", body).await;
        let statuses: Vec<&str> = if mode == "kanban" { KANBAN_STATUSES.iter().map(|status| status.name).collect() } else { SCRUM_STATUSES.iter().map(|status| status.name).collect() };

        assert_eq!(project["boardMode"], mode);
        assert_eq!(names(&project["types"]), DEFAULT_TYPES.iter().map(|kind| kind.name).collect::<Vec<_>>(), "{key}");
        assert_eq!(names(&project["statuses"]), statuses, "{key}");
        assert_eq!(project["issueCount"], 0, "{key}");
        assert!(project["sprints"].as_array().unwrap().is_empty() && project["versions"].as_array().unwrap().is_empty(), "{key}");
        assert!(examples(&app, project["id"].as_i64().unwrap()).is_empty(), "{key}");
        assert_eq!(project["exampleCount"], 0, "{key}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_template_decides_the_board_mode() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;

    let project = client.post("/api/projects", json!({ "key": "SUP", "name": "Support", "template": "kanban", "boardMode": "scrum" })).await;

    assert_eq!(project["boardMode"], "kanban");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_template_or_language_makes_no_project() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;

    for body in [
        json!({ "key": "NOPE", "name": "Nope", "template": "nonsense" }),
        json!({ "key": "NOPE", "name": "Nope", "template": "web", "language": "de" }),
        json!({ "key": "NOPE", "name": "Nope", "language": "EN" }),
    ] {
        let (status, answer) = client.send(Method::POST, "/api/projects", Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
    }

    let (_, answer) = client.send(Method::POST, "/api/projects", Some(json!({ "key": "NOPE", "name": "Nope", "template": "nonsense" }))).await;
    assert_eq!(answer["error"]["message"], "There is no such project template");
    assert!(keys(&client.get("/api/projects").await).is_empty(), "nothing was made");
    let (status, _) = client.send(Method::GET, "/api/project-templates?language=de", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_language_the_template_is_written_in_the_persons_own() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;
    let web = TEMPLATES.iter().find(|template| template.id == "web").unwrap();
    shift_sprint_ids(&mut client).await;

    let listed = client.get("/api/project-templates").await;
    assert_eq!(names(&listed)[0], web.name.en, "nobody said otherwise: English");
    client.post("/api/projects", json!({ "key": "ENG", "name": "English", "template": "web" })).await;
    assert_made_from(&mut client, &app, "ENG", web, DemoLanguage::En).await;

    client.patch("/api/me/mail", json!({ "language": "pl" })).await;
    let listed = client.get("/api/project-templates").await;
    assert_eq!(names(&listed)[0], web.name.pl, "the language the browser told the server");
    client.post("/api/projects", json!({ "key": "POL", "name": "Polski", "template": "web" })).await;
    assert_made_from(&mut client, &app, "POL", web, DemoLanguage::Pl).await;

    // Asked for, a language wins.
    let listed = client.get("/api/project-templates?language=en").await;
    assert_eq!(names(&listed)[0], web.name.en);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_templates_are_listed_with_what_each_makes() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;

    for language in LANGUAGES {
        let listed = client.get(&format!("/api/project-templates?language={}", language.code())).await;
        let listed = listed.as_array().expect("a list");
        assert_eq!(listed.len(), TEMPLATES.len());

        for (entry, template) in listed.iter().zip(TEMPLATES) {
            assert_eq!(entry["id"], template.id);
            assert_eq!(entry["name"], template.name.pick(language));
            assert_eq!(entry["description"], template.description.pick(language));
            assert_eq!(entry["boardMode"], template.board_mode.as_str());
            assert_eq!(entry["typeCount"], template.types.len());
            assert_eq!(entry["statusCount"], template.statuses.len());
            assert_eq!(entry["labelCount"], template.labels(language).len());
            assert_eq!(entry["sampleIssueCount"], template.samples.len());
            assert_eq!(entry["sampleSprintCount"], template.sprints.len());
            assert_eq!(entry["sampleVersionCount"], template.versions.len());
            assert_eq!(entry["samplePageCount"], template.pages.len());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_deleted_or_written_later_is_no_example() {
    let app = test_app(Vec::new());
    let mut client = signed_in(&app).await;
    let web = TEMPLATES.iter().find(|template| template.id == "web").unwrap();
    shift_sprint_ids(&mut client).await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web", "template": "web", "language": "en" })).await;
    let id = project["id"].as_i64().unwrap();
    let (sprint, version) = (project["sprints"][0]["id"].as_i64().unwrap(), project["versions"][0]["id"].as_i64().unwrap());
    assert_ne!(sprint, version, "the test needs a sprint and a version with different ids");
    let last = format!("WEB-{}", web.samples.len());
    let last_id = client.get(&format!("/api/issues/{last}")).await["id"].as_i64().expect("an issue id");

    // Each kind goes with its own row: the version, and the sprint stays an example.
    client.delete(&format!("/api/versions/{version}")).await;
    let recorded = examples(&app, id);
    assert!(!recorded.contains(&("version".to_string(), version)), "the deleted version");
    assert!(recorded.contains(&("sprint".to_string(), sprint)), "the sprint is still an example");
    client.delete(&format!("/api/sprints/{sprint}")).await;
    assert!(!examples(&app, id).contains(&("sprint".to_string(), sprint)), "the deleted sprint");

    client.delete(&format!("/api/issues/{last}")).await;
    // SQLite gives the id of the deleted issue to the next one: somebody's own issue.
    let written = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Written by a person" })).await;
    let written_id = client.get(&format!("/api/issues/{}", written["key"].as_str().unwrap())).await["id"].as_i64().unwrap();
    assert_eq!(written_id, last_id, "the test needs the id given again");

    let recorded = examples(&app, id);
    assert_eq!(recorded.len(), web.samples.len() - 1, "only the samples that are left");
    assert!(recorded.iter().all(|(kind, _)| kind == "issue"));
    assert!(!recorded.contains(&("issue".to_string(), written_id)), "an issue a person wrote is no example");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_samples_of_one_organization_stay_out_of_reach_of_another() {
    let app = test_app(Vec::new());
    let mut first = signed_in(&app).await;
    let (mut second, _) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;
    let web = TEMPLATES.iter().find(|template| template.id == "web").unwrap();
    shift_sprint_ids(&mut first).await;

    // The same key in both: keys are unique within an organization.
    first.post("/api/projects", json!({ "key": "WEB", "name": "Ours", "template": "web", "language": "en" })).await;
    second.post("/api/projects", json!({ "key": "WEB", "name": "Theirs", "template": "web", "language": "pl" })).await;
    first.post("/api/projects", json!({ "key": "SHOP", "name": "Shop", "template": "mobile", "language": "en" })).await;

    assert_made_from(&mut first, &app, "WEB", web, DemoLanguage::En).await;
    assert_made_from(&mut second, &app, "WEB", web, DemoLanguage::Pl).await;
    assert_eq!(keys(&second.get("/api/projects").await), ["WEB"]);


    for (theirs, nowhere) in [("/api/projects/SHOP", "/api/projects/NONE"), ("/api/issues/SHOP-1", "/api/issues/NONE-1")] {
        let refused = second.send(Method::GET, theirs, None).await;
        assert_ne!(refused.0, StatusCode::OK, "{theirs}");
        assert_eq!(refused, second.send(Method::GET, nowhere, None).await, "{theirs} tells that it exists");
    }
    assert_eq!(second.get("/api/issues/WEB-2").await["summary"], web.samples[1].summary.pl, "their own WEB-2, not ours");
    assert!(first.search_keys("Welcome").await.contains(&"SHOP-2".to_string()), "the mobile sample, found where it is");
    assert!(second.search_keys("Welcome").await.is_empty(), "and not found from the other organization");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_connected_to_a_template_project_puts_an_opened_pull_request_in_review_in_either_language() {
    let app = test_app(modules());
    let mut client = signed_in(&app).await;

    for template in ["web", "mobile"] {
        for language in LANGUAGES {
            let key = format!("{}{}", template.to_uppercase(), language.code().to_uppercase());
            let project = client.post("/api/projects", json!({ "key": key, "name": "From a template", "template": template, "language": language.code() })).await;
            let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).expect("a status")["id"].clone();

            let code = client.post(&format!("/api/m/github/projects/{key}/repos"), json!({ "fullName": format!("acme/{}", key.to_lowercase()) })).await;
            let rules: Vec<(&str, Value)> = code["rules"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|rule| !rule["statusId"].is_null())
                .map(|rule| (rule["trigger"].as_str().unwrap(), rule["statusId"].clone()))
                .collect();
            let (in_progress, done) = match language {
                DemoLanguage::En => ("In Progress", "Done"),
                DemoLanguage::Pl => ("W toku", "Gotowe"),
            };
            assert_eq!(
                rules,
                [("branch_created", status(in_progress)), ("pr_opened", status(REVIEW_STATUS.pick(language))), ("pr_merged", status(done))],
                "{key}"
            );
        }
    }
}
