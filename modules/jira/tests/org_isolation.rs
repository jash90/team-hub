//! Two companies on one instance, each with its own Jira. One company's import neither finds nor
//! changes what belongs to the other, and what it asks about the other's import is answered as
//! if there were nothing: the same status and message as for something that does not exist.

mod common;

use axum::http::{Method, StatusCode};
use common::{connected, fake, other_company, small, Client, Setup, EMAIL, TOKEN};
use hub_app::db::{query_all, query_one};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_user, NewUser};
use hub_app::Actor;
use hub_core::Role;
use hub_mod_jira::write_back;
use serde_json::json;

/// Organization 1 has Ada and Marek, whose addresses are those of Jira's Ada and Marek, and has
/// met Jira's Zofia before (an account with the stand-in address an import gives her). It has an
/// import of its own running. Organization 2 imports WEB from its own Jira.
async fn imported_by_the_other_company() -> (Setup, Client, fake::Fake) {
    let setup = connected(small(true)).await;
    let zofia = NewUser {
        name: "Zofia Zewnętrzna".to_string(),
        email: "jira-acc-zofia@imported.invalid".to_string(),
        password: None,
        role: Some(Role::Member),
    };
    setup
        .app
        .write(Actor::default(), |tx| {
            let zofia = create_user(tx, 1, hub_app::services::orgs::OrgRole::Member, &zofia)?;
            tx.execute("INSERT INTO jira_user (account, user_id, name, org_id) VALUES ('acc-zofia', ?1, 'Zofia Zewnętrzna', 1)", [zofia.id])?;
            tx.execute(
                "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id) VALUES ('api', 'SECRET', 'running', 'issues', ?1, '2026-01-01', 1)",
                [setup.admin.user.id],
            )?;
            Ok(())
        })
        .expect("organization 1's past");

    let theirs = fake::Fake::start(small(true)).await;
    let other = other_company(&setup.app, "Bea Other");
    // What an older version could leave behind: organization 2's Olaf linked to somebody of
    // organization 1.
    setup
        .app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO jira_user (account, user_id, name, org_id) VALUES ('acc-olaf', ?1, 'Olaf', 2)", [setup.admin.user.id])?;
            Ok(())
        })
        .expect("a link left behind");
    other.put("/jira/settings", json!({ "baseUrl": theirs.base_url, "email": EMAIL, "token": TOKEN })).await;

    let preview = other.get("/jira/projects/WEB/preview").await;
    let matched: Vec<i64> = preview["mapping"]["users"].as_array().expect("people").iter().filter_map(|entry| entry["userId"].as_i64()).collect();
    assert!(!matched.iter().any(|id| first_company(&setup).contains(id)), "the preview matched people of organization 1: {matched:?}");

    other.import(json!({ "projectKey": "WEB" })).await;

    (setup, other, theirs)
}

/// Everybody of organization 1.
fn first_company(setup: &Setup) -> Vec<i64> {
    setup.app.db.read(|connection| query_all(connection, "SELECT user_id FROM org_member WHERE org_id = 1", [], |row| row.get(0))).expect("members")
}

fn their_project(setup: &Setup) -> i64 {
    setup.app.db.read(|connection| query_one(connection, "SELECT id FROM project WHERE key = 'WEB' AND org_id = 2", [], |row| row.get(0))).expect("a read").expect("their WEB")
}

#[tokio::test]
async fn an_import_matches_jiras_people_only_among_the_members_of_its_own_organization() {
    let (setup, _other, _theirs) = imported_by_the_other_company().await;
    let first = first_company(&setup);
    let project = their_project(&setup);

    let people: Vec<Option<i64>> = setup
        .app
        .db
        .read(|connection| {
            query_all(
                connection,
                "SELECT assignee_id FROM issue WHERE project_id = ?1 UNION SELECT reporter_id FROM issue WHERE project_id = ?1
                 UNION SELECT c.author_id FROM comment c JOIN issue i ON i.id = c.issue_id WHERE i.project_id = ?1
                 UNION SELECT lead_id FROM project WHERE id = ?1",
                [project],
                |row| row.get(0),
            )
        })
        .expect("the people of their issues");
    assert!(people.iter().flatten().count() > 1, "the import met nobody: {people:?}");
    assert!(!people.iter().flatten().any(|id| first.contains(id)), "people of organization 1 on organization 2's issues: {people:?}");

    let mappings: Vec<(String, i64, i64)> = setup
        .app
        .db
        .read(|connection| query_all(connection, "SELECT account, user_id, org_id FROM jira_user ORDER BY org_id, account", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))))
        .expect("who Jira's people are");
    let zofia_here: i64 = setup
        .app
        .db
        .read(|connection| query_one(connection, "SELECT id FROM user WHERE email = 'jira-acc-zofia@imported.invalid'", [], |row| row.get(0)))
        .expect("a read")
        .expect("organization 1's Zofia");

    assert!(mappings.contains(&("acc-zofia".to_string(), zofia_here, 1)), "organization 1's Zofia is still its own: {mappings:?}");

    for (account, user_id, org) in mappings.iter().filter(|(_, _, org)| *org == 2) {
        assert!(!first.contains(user_id), "organization 2's {account} is somebody of organization 1 ({user_id}), org {org}");
    }

    assert!(mappings.iter().any(|(account, _, org)| account == "acc-zofia" && *org == 2), "organization 2 has its own Zofia: {mappings:?}");
}

#[tokio::test]
async fn one_company_cannot_see_or_change_the_jira_import_of_another() {
    let (setup, other, _theirs) = imported_by_the_other_company().await;
    let first = &setup.admin;
    let project = their_project(&setup);
    let their_job = other.get("/jira/jobs").await.as_array().expect("jobs").iter().find(|job| job["projectKey"] == "WEB").expect("their import")["id"]
        .as_i64()
        .expect("an id");

    // What one's own Jira says about WEB: no project of that key here, and nothing remembered
    // of the other's import (organization 2 chose another board than the default).
    let default_board = first.get("/jira/projects/WEB/preview").await["mapping"]["boardMode"].clone();
    let other_board = if default_board == "scrum" { "kanban" } else { "scrum" };
    setup
        .app
        .db
        .write(|tx| {
            tx.execute("UPDATE jira_project SET mapping = json_set(mapping, '$.boardMode', ?2) WHERE project_id = ?1", (project, other_board))?;
            Ok(())
        })
        .expect("organization 2's choice");
    assert_eq!(other.get("/jira/projects/WEB/preview").await["mapping"]["boardMode"], other_board, "organization 2 sees its own choice");
    let preview = first.get("/jira/projects/WEB/preview").await;
    assert!(preview["local"].is_null(), "{preview}");
    assert_eq!(preview["mapping"]["boardMode"], default_board, "{preview}");

    // An import of the other's that is still running.
    let running: i64 = setup
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id) VALUES ('api', 'WEB', 'running', 'issues', ?1, '2026-01-01', 2)",
                [other.user.id],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .expect("their running import");
    assert_eq!(
        first.refused(Method::POST, &format!("/jira/jobs/{running}/cancel"), None).await,
        first.refused(Method::POST, "/jira/jobs/9999/cancel", None).await
    );
    let cancelled: bool =
        setup.app.db.read(|connection| Ok(connection.query_row("SELECT cancel FROM jira_job WHERE id = ?1", [running], |row| row.get(0))?)).expect("a read");
    assert!(!cancelled, "organization 1 cancelled organization 2's import");

    // The imports: one's own only, and the other's as no import at all.
    let ours = first.get("/jira/jobs").await;
    assert!(!ours.as_array().expect("jobs").iter().any(|job| job["projectKey"] == "WEB"), "{ours}");
    assert_eq!(first.refused(Method::GET, &format!("/jira/jobs/{their_job}"), None).await, first.refused(Method::GET, "/jira/jobs/9999", None).await);
    assert_eq!(
        first.refused(Method::POST, &format!("/jira/jobs/{their_job}/cancel"), None).await,
        first.refused(Method::POST, "/jira/jobs/9999/cancel", None).await
    );

    // Sending changes to Jira, its conflicts and what Jira would not take.
    let since = "2026-01-01T00:00:00Z";
    let problem: i64 = setup
        .app
        .db
        .write(|tx| {
            tx.execute("UPDATE jira_project SET write_back = 1, write_back_by = (SELECT id FROM user WHERE email = 'bea.other@example.com') WHERE project_id = ?1", [project])?;
            tx.execute(
                "INSERT INTO jira_conflict (issue_id, field, local, remote, since) SELECT id, 'summary', '\"Here\"', '\"There\"', ?2 FROM issue WHERE project_id = ?1 AND number = 1",
                (project, since),
            )?;
            tx.execute("INSERT INTO jira_problem (project_id, issue_id, subject, reason, since) VALUES (?1, NULL, 'board', 'Jira said no', ?2)", (project, since))?;
            Ok(tx.last_insert_rowid())
        })
        .expect("their write-back");

    let listed = first.get("/jira/write-back").await;
    assert!(!listed.as_array().expect("projects").iter().any(|project| project["projectKey"] == "WEB"), "{listed}");
    assert_eq!(first.refused(Method::POST, "/jira/write-back/WEB/sync", None).await, first.refused(Method::POST, "/jira/write-back/NOPE/sync", None).await);
    assert_eq!(
        first.refused(Method::PUT, "/jira/write-back/WEB", Some(json!({ "on": false }))).await,
        first.refused(Method::PUT, "/jira/write-back/NOPE", Some(json!({ "on": false }))).await
    );
    let decide = |key: &str| json!({ "issueKey": key, "field": "summary", "keepHere": true });
    assert_eq!(
        first.refused(Method::POST, "/jira/write-back/conflicts/decide", Some(decide("WEB-1"))).await,
        first.refused(Method::POST, "/jira/write-back/conflicts/decide", Some(decide("WEB-9999"))).await
    );
    assert_eq!(
        first.refused(Method::POST, &format!("/jira/write-back/problems/{problem}/retry"), None).await,
        first.refused(Method::POST, "/jira/write-back/problems/9999/retry", None).await
    );

    let left: (bool, i64, i64) = setup
        .app
        .db
        .read(|connection| {
            Ok(connection.query_row(
                "SELECT (SELECT write_back FROM jira_project WHERE project_id = ?1),
                        (SELECT count(*) FROM jira_conflict c JOIN issue i ON i.id = c.issue_id WHERE i.project_id = ?1),
                        (SELECT count(*) FROM jira_problem WHERE project_id = ?1)",
                [project],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .expect("what is left");
    assert_eq!(left, (true, 1, 1), "organization 1 changed organization 2's sending to Jira");
}

#[tokio::test]
async fn an_import_into_an_existing_project_does_not_reach_a_project_of_another_company() {
    let (setup, _other, theirs) = imported_by_the_other_company().await;
    let project = their_project(&setup);
    let base_url = |setup: &Setup| -> String {
        setup.app.db.read(|connection| Ok(connection.query_row("SELECT base_url FROM jira_project WHERE project_id = ?1", [project], |row| row.get(0))?)).expect("their Jira")
    };
    assert_eq!(base_url(&setup), theirs.base_url);

    setup.app.db.write(|tx| Ok(tx.execute("UPDATE jira_job SET state = 'done' WHERE project_key = 'SECRET'", [])?)).expect("organization 1's import ends");

    // Organization 1 has no WEB of its own: the import makes one, next to organization 2's.
    let (status, body) = setup.admin.send(Method::POST, "/jira/import", Some(json!({ "projectKey": "WEB", "intoExisting": true, "full": true }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let job = setup.admin.get("/jira/jobs").await.as_array().expect("jobs").iter().find(|job| job["projectKey"] == "WEB").cloned().expect("the import");
    let job = setup.admin.finished(&job).await;
    assert_eq!((&job["state"], &job["report"]["projectCreated"]), (&json!("done"), &json!(true)), "{job}");

    let webs: Vec<(i64, i64)> = setup
        .app
        .db
        .read(|connection| hub_app::db::query_all(connection, "SELECT id, org_id FROM project WHERE key = 'WEB' ORDER BY org_id", [], |row| Ok((row.get(0)?, row.get(1)?))))
        .expect("the projects WEB");
    assert_eq!(webs.len(), 2, "{webs:?}");
    assert_eq!((webs[0].1, webs[1]), (1, (project, 2)), "organization 1's WEB is a new project of its own");
    assert_eq!(base_url(&setup), theirs.base_url, "organization 1's import wrote into organization 2's project");
}

#[tokio::test]
async fn sending_ones_own_changes_to_jira_now_sends_nothing_of_another_company() {
    let (setup, other, theirs) = imported_by_the_other_company().await;
    let project = their_project(&setup);
    let first = &setup.admin;
    let new = NewProject { key: "APP".to_string(), name: "App".to_string(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };
    let since = "2026-01-01T00:00:00Z";

    setup
        .app
        .write(first.user.actor(), |tx| {
            // Organization 1 sends the changes of its APP to its own Jira.
            let ours = create_project(tx, &first.user, &new)?;
            tx.execute(
                "INSERT INTO jira_project (project_id, remote_key, base_url, write_back, write_back_by) VALUES (?1, 'APP', ?2, 1, ?3)",
                (ours.summary.id, &setup.fake.base_url, first.user.id),
            )?;
            // Organization 2 has changes of its WEB waiting to go to its Jira.
            tx.execute("UPDATE jira_project SET write_back = 1, write_back_by = ?2 WHERE project_id = ?1", (project, other.user.id))?;
            tx.execute("INSERT INTO jira_dirty (issue_id, since) SELECT id, ?2 FROM issue WHERE project_id = ?1", (project, since))?;
            Ok(())
        })
        .expect("both sending to Jira");
    theirs.take_requests();

    first.send(Method::POST, "/jira/write-back/APP/sync", None).await;

    assert_eq!(theirs.take_requests(), Vec::<String>::new(), "organization 1's request went to organization 2's Jira");
    let waiting: i64 = setup
        .app
        .db
        .read(|connection| {
            Ok(connection.query_row("SELECT count(*) FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.project_id = ?1", [project], |row| row.get(0))?)
        })
        .expect("a read");
    assert!(waiting > 0, "organization 2's changes were taken by organization 1's request");
}

/// Why project `id` may not be deleted yet, if it may not.
fn held(setup: &Setup, id: i64) -> Option<String> {
    setup.app.write(Actor::system("test"), |tx| Ok(write_back::let_go(tx, id).err().map(|error| error.message))).expect("a check")
}

fn job_project(setup: &Setup, job: &serde_json::Value) -> Option<i64> {
    let id = job["id"].as_i64().expect("a job id");

    setup.app.db.read(|connection| Ok(connection.query_row("SELECT project_id FROM jira_job WHERE id = ?1", [id], |row| row.get(0))?)).expect("a read")
}

#[tokio::test]
async fn an_import_in_progress_holds_only_the_project_of_its_own_organization() {
    let (setup, other, _theirs) = imported_by_the_other_company().await;
    let theirs = their_project(&setup);
    let first = &setup.admin;
    let new = NewProject { key: "OURS".to_string(), name: "Ours".to_string(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };

    // The import knows the project it found or created by its id, and so does the next one.
    let done = other.get("/jira/jobs").await.as_array().expect("jobs").iter().find(|job| job["projectKey"] == "WEB").cloned().expect("their import");
    assert_eq!(job_project(&setup, &done), Some(theirs));
    let again = other.import(json!({ "projectKey": "WEB" })).await;
    let again_id = again["id"].as_i64().expect("a job id");
    assert_eq!(job_project(&setup, &again), Some(theirs));

    // Organization 1 imported its own Jira's WEB too, into its OURS, and imports it again: the job
    // has not reached the project yet. Organization 2's imports are over.
    let (ours, ours_job) = setup
        .app
        .write(first.user.actor(), |tx| {
            let ours = create_project(tx, &first.user, &new)?.summary.id;
            tx.execute("INSERT INTO jira_project (project_id, remote_key, base_url) VALUES (?1, 'WEB', ?2)", (ours, &setup.fake.base_url))?;
            tx.execute("UPDATE jira_job SET state = 'done' WHERE project_key = 'SECRET'", [])?;
            tx.execute(
                "INSERT INTO jira_job (kind, project_key, state, step, started_by, created_at, org_id) VALUES ('api', 'WEB', 'queued', 'waiting', ?1, '2026-01-01', 1)",
                [first.user.id],
            )?;
            Ok((ours, tx.last_insert_rowid()))
        })
        .expect("organization 1's import");

    assert!(held(&setup, ours).is_some_and(|reason| reason.contains("being imported")), "a queued import does not hold its project");
    assert_eq!(held(&setup, theirs), None, "organization 1's import holds organization 2's WEB");

    // Organization 1's import found OURS; organization 2 imports its WEB again.
    setup
        .app
        .write(Actor::system("test"), |tx| {
            tx.execute("UPDATE jira_job SET state = 'running', project_id = ?1 WHERE id = ?2", [ours, ours_job])?;
            tx.execute("UPDATE jira_job SET state = 'running' WHERE id = ?1", [again_id])?;
            Ok(())
        })
        .expect("both running");
    assert!(held(&setup, ours).is_some_and(|reason| reason.contains("being imported")));
    assert!(held(&setup, theirs).is_some_and(|reason| reason.contains("being imported")));

    // Organization 1's import ends. A running import holds its project by the id, whatever key it was started with.
    setup
        .app
        .write(Actor::system("test"), |tx| {
            tx.execute("UPDATE jira_job SET state = 'done' WHERE id = ?1", [ours_job])?;
            tx.execute("UPDATE jira_job SET project_key = 'ELSEWHERE' WHERE id = ?1", [again_id])?;
            Ok(())
        })
        .expect("organization 1's import ends");
    assert_eq!(held(&setup, ours), None, "organization 2's import holds organization 1's project");
    assert!(held(&setup, theirs).is_some_and(|reason| reason.contains("being imported")), "a running import lost its project");
}
