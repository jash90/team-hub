//! The administrator's limits of people and projects (TEAM-177) and the import from Jira: one that
//! would make a project in an organization without room for it is refused before it starts, and
//! nothing of it is written. The people of Jira who have no account here get one that is switched
//! off, which takes no place, so no limit of people stops an import or a sync, or drops anybody.

mod common;

use std::collections::HashMap;

use axum::http::{Method, StatusCode};
use common::{connected, local, small};
use hub_app::app::set_setting;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::{App, AuthUser};
use hub_mod_jira::push;
use serde_json::{json, Value};

const FULL: &str = "This organization has reached its limit of projects (1), archived ones included, set by the administrator of this instance. Its owner can delete a project it no longer needs, or ask the administrator to raise the limit";
const FILE: &str = "Issue key,Summary,Issue Type,Status,Created,Updated\nWEB-10,From the file,Story,Open,2024-03-25 09:00,25/Mar/24 10:00 AM\n";

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// Everything an import makes: jobs, projects, issues, accounts and memberships.
fn made(app: &App) -> [i64; 5] {
    ["jira_job", "project", "issue", "user", "org_member"].map(|table| count(app, &format!("SELECT count(*) FROM {table}")))
}

fn limit(app: &App, people: i64, projects: i64) {
    app.db
        .write(|tx| {
            set_setting(tx, "limits:org_people", &people)?;
            set_setting(tx, "limits:org_projects", &projects)
        })
        .unwrap();
}

fn make_project(app: &App, by: &AuthUser, key: &str) {
    let new: NewProject = serde_json::from_value(json!({ "key": key, "name": key })).unwrap();

    app.write(by.actor(), |tx| create_project(tx, by, &new)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_with_no_room_for_its_project_is_refused_before_it_writes_anything() {
    let setup = connected(small(true)).await;
    make_project(&setup.app, &setup.admin.user, "OTH");
    limit(&setup.app, 0, 1);
    let (_, upload) = setup.admin.upload("/jira/csv", "WEB.csv", FILE).await;
    let from_file = format!("/jira/csv/{}/import", upload["uploadId"]);
    let before = made(&setup.app);

    for (path, body) in [
        ("/jira/import", json!({ "projectKey": "WEB" })),
        ("/jira/import", json!({ "projectKey": "WEB", "mode": "copy" })),
        ("/jira/import", json!({ "projectKey": "WEB", "mode": "sync" })),
        (from_file.as_str(), json!({ "projectKey": "WEB" })),
    ] {
        assert_eq!(setup.admin.refused(Method::POST, path, Some(body)).await, (StatusCode::CONFLICT, FULL.to_string()), "{path}");
    }
    assert_eq!(made(&setup.app), before);

    limit(&setup.app, 0, 2);
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
}

/// Another project takes the last place while the import reads Jira: it ends with the same message,
/// and nothing of the project is there.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_whose_place_is_taken_meanwhile_fails_whole() {
    let setup = connected(small(true)).await;
    limit(&setup.app, 0, 1);
    let (app, admin) = (setup.app.clone(), setup.admin.user.clone());
    setup.fake.with(|upstream| {
        upstream.meanwhile = Some((
            "GET /rest/api/2/field".to_string(),
            Box::new(move |_| make_project(&app, &admin, "OTH")),
        ));
    });

    let job = setup.admin.finished(&setup.admin.post("/jira/import", json!({ "projectKey": "WEB" })).await).await;

    assert_eq!((&job["state"], &job["error"]), (&json!("failed"), &json!(FULL)), "{job}");
    assert_eq!(made(&setup.app), [1, 1, 0, 2, 2], "the job, the other project and the two people there were");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_organization_imports_and_syncs_a_project_it_has_with_all_its_people() {
    let setup = connected(small(true)).await;
    // The two who are there are more than the limit, and WEB takes the only place.
    limit(&setup.app, 1, 1);
    let active = "SELECT count(*) FROM org_member WHERE active = 1";

    let job = setup.admin.import(json!({ "projectKey": "WEB", "mode": "sync" })).await;
    assert_eq!((&job["report"]["usersCreated"], &job["report"]["created"]), (&json!(["Zofia Zewnętrzna", "Olaf Odszedł"]), &json!(7)), "{job}");
    assert_eq!((count(&setup.app, active), count(&setup.app, "SELECT count(*) FROM org_member WHERE active = 0")), (2, 2), "switched off");
    let jobs = setup.admin.get("/jira/jobs").await;
    assert_eq!(setup.admin.finished(&jobs[0]).await["state"], "done");

    // Again by hand, and in the background with somebody new in Jira.
    setup.admin.import(json!({ "projectKey": "WEB" })).await;
    setup.fake.with(|upstream| {
        upstream.users.push(common::fake::FakeUser { account: "acc-nowa".to_string(), name: "Nowa Osoba".to_string(), email: None });
        upstream.retitle("WEB-5", "acc-zofia", "From Jira");
        upstream.issue("WEB-5").comments.push(common::fake::FakeComment {
            id: 9100,
            author: "acc-nowa".to_string(),
            body: common::fake::Text::plain("Hello"),
            created: local("03-26T10:00"),
            updated: local("03-26T10:00"),
        });
    });
    let app = setup.app.clone();
    tokio::task::spawn_blocking(move || push::round(&app, &mut HashMap::new(), &|_| true).unwrap()).await.unwrap();

    let error: Option<String> = setup.app.read(|connection| Ok(connection.query_row("SELECT write_back_error FROM jira_project", [], |row| row.get(0))?)).unwrap();
    assert_eq!(error, None);
    assert_eq!(count(&setup.app, "SELECT count(*) FROM comment c JOIN user u ON u.id = c.author_id WHERE u.name = 'Nowa Osoba' AND c.body = 'Hello'"), 1);
    assert_eq!((count(&setup.app, active), count(&setup.app, "SELECT count(*) FROM org_member WHERE active = 0")), (2, 3));

    // The file goes into the project that is here as well, once Jira lets go of it.
    setup.app.db.write(|tx| Ok(tx.execute("UPDATE jira_project SET write_back = 0", [])?)).unwrap();
    let (_, upload) = setup.admin.upload("/jira/csv", "WEB.csv", FILE).await;
    let job: Value = setup.admin.post(&format!("/jira/csv/{}/import", upload["uploadId"]), json!({ "projectKey": "WEB", "intoExisting": true })).await;
    assert_eq!(setup.admin.finished(&job).await["state"], "done");
}
