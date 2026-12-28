//! The GitLab module (TEAM-219) against a stand-in GitLab: who connects an organization and what is told of
//! the token, that nothing is asked of any GitLab while the module is off, that the token goes to one
//! address alone, what a read brings and what it leaves, and what stays when something is disconnected.

mod common;

use axum::http::{Method, StatusCode};
use common::gitlab::{ago, branch, commit, FakeGitlab, Instead, Lab, Project, TOKEN};
use common::{act_in, join_org, other_org, Client};
use hub_app::Actor;
use hub_mod_gitlab::Limits;
use serde_json::{json, Value};
use std::time::Duration;

const CONNECTION: &str = "/api/m/gitlab/connection";
const REJECTED: &str = "GitLab rejected the token: it is wrong, expired or revoked";
const NOT_CONNECTED: &str = "GitLab is not connected; an owner of the organization connects it in Settings → GitLab";

fn message(answer: &Value) -> &str {
    answer["error"]["message"].as_str().unwrap_or("")
}

/// The merge request, branch and commit tables of one repository, to see that nothing changed them.
fn stored(lab: &Lab, repo: i64) -> String {
    lab.text(&format!(
        "SELECT json_array(r.owner, r.name, r.last_synced_at, r.sync_error,
                (SELECT json_group_array(json_array(number, title, state, review, checks, updated_at)) FROM gh_pr WHERE repo_id = r.id),
                (SELECT json_group_array(json_array(name, sha, deleted, updated_at)) FROM gh_branch WHERE repo_id = r.id),
                (SELECT json_group_array(sha) FROM gh_commit WHERE repo_id = r.id))
         FROM gh_repo r WHERE r.id = {repo}"
    ))
}

// ---------- the connection ----------

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_and_the_token_is_never_told() {
    let mut lab = Lab::start().await;
    let before = lab.admin.get(CONNECTION).await;
    assert_eq!((&before["connected"], &before["baseUrl"], &before["tokenHint"]), (&json!(false), &json!("https://gitlab.com"), &json!(null)));

    let saved = lab.admin.put(CONNECTION, json!({ "baseUrl": format!("{}/", lab.gitlab.url), "token": format!(" {TOKEN}\n") })).await;
    assert_eq!(saved, lab.admin.get(CONNECTION).await);
    assert_eq!((&saved["connected"], &saved["baseUrl"]), (&json!(true), &json!(lab.gitlab.url)));
    assert_eq!((&saved["username"], &saved["expiresAt"], &saved["error"]), (&json!("team-hub-reader"), &json!("2027-11-30"), &json!(null)));
    assert!(saved["tokenHint"].as_str().unwrap().ends_with("1234"), "{saved}");
    assert!(lab.gitlab.calls().iter().all(|call| call.authorization == format!("Bearer {TOKEN}") && !call.query.contains("glpat")));

    // Whatever goes wrong with GitLab, the answer does not repeat the token.
    lab.connect("WEB", 7).await;
    lab.gitlab.instead("/projects/7", Instead::status(500));
    let (status, failed) = lab.admin.send(Method::POST, &format!("/api/m/gitlab/repositories/{}/sync", lab.repo(7)), Some(json!({}))).await;
    assert_eq!((status, message(&failed)), (StatusCode::BAD_GATEWAY, "GitLab answered with status 500"));

    // Nor do the audit log and the pages, and the database holds it sealed.
    let audit = lab.admin.get("/api/org/audit").await;
    for told in [&saved, &failed, &audit, &lab.code("WEB").await, &lab.admin.get("/api/m/gitlab/projects/WEB/repositories").await] {
        assert!(!told.to_string().contains("glpat"), "{told}");
    }
    assert!(audit.to_string().contains("gitlab.token"), "that a token was set is logged: {audit}");

    let rows = lab.text("SELECT json_group_array(json_array(name, hint, hex(sealed))) FROM org_secret");
    assert!(rows.contains("gitlab.token") && !rows.contains("glpat") && !rows.contains(&hex::encode_upper(TOKEN)), "{rows}");
    let columns = lab.text("SELECT json_group_array(json_array(base_url, username, expires_at, error, held_until, connected_at)) FROM gl_connection");
    assert!(!columns.contains("glpat"), "{columns}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_sees_changes_or_removes_the_connection() {
    let mut lab = Lab::connected().await;
    let (mut member, _) = lab.admin.member("Mia Member", "mia@example.com").await;
    lab.admin.post("/api/projects/WEB/members", json!({ "email": "mia@example.com", "role": "admin" })).await;
    lab.gitlab.take_paths();

    // An administrator of a project is not an owner.
    for (method, body) in [(Method::GET, None), (Method::PUT, Some(lab.connection())), (Method::DELETE, None)] {
        assert_eq!(member.refused(method.clone(), CONNECTION, body).await, StatusCode::FORBIDDEN, "{method}");
    }

    // Neither is the instance's administrator in an organization they are a member of.
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    let admin_id = lab.one("SELECT id FROM user WHERE email = 'admin@example.com'");
    join_org(&lab.app, 2, admin_id);
    act_in(&lab.app, admin_id, 2);
    assert_eq!(lab.admin.refused(Method::GET, CONNECTION, None).await, StatusCode::FORBIDDEN);
    assert_eq!(lab.admin.refused(Method::PUT, CONNECTION, Some(lab.connection())).await, StatusCode::FORBIDDEN);
    assert_eq!(lab.admin.refused(Method::DELETE, CONNECTION, None).await, StatusCode::FORBIDDEN);

    // Another organization's owner sees their own connection, which is none.
    let theirs = olga.get(CONNECTION).await;
    assert_eq!((&theirs["connected"], &theirs["projects"], &theirs["username"]), (&json!(false), &json!(0), &json!(null)));
    olga.delete(CONNECTION).await;
    assert_eq!(lab.one("SELECT count(*) FROM gl_connection WHERE org_id = 1 AND connected_at IS NOT NULL"), 1);
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_or_an_address_that_does_not_work_is_refused_when_saved() {
    let mut lab = Lab::start().await;
    let url = lab.gitlab.url.clone();
    let refused = async |lab: &mut Lab, input: Value| -> String {
        let (status, answer) = lab.admin.send(Method::PUT, CONNECTION, Some(input)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

        message(&answer).to_string()
    };

    for token in ["", "  ", "glpat-ż", "two words"] {
        assert_eq!(refused(&mut lab, json!({ "baseUrl": url, "token": token })).await, "Enter an access token from GitLab", "{token:?}");
    }

    assert_eq!(refused(&mut lab, json!({ "baseUrl": "http://gitlab.example.com", "token": TOKEN })).await, "The GitLab address must start with https://");
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());

    assert_eq!(refused(&mut lab, json!({ "baseUrl": url, "token": "glpat-wrong" })).await, REJECTED);
    assert_eq!(refused(&mut lab, json!({ "baseUrl": format!("{url}/nowhere"), "token": TOKEN })).await, "There is no GitLab at this address");

    let right = lab.connection();
    let scope = "The token needs the scope read_api (or api) to read merge requests";
    lab.gitlab.state().token = json!({ "scopes": ["read_user", "read_repository"] });
    assert_eq!(refused(&mut lab, right.clone()).await, scope);
    lab.gitlab.instead("/user", Instead::status(403).once());
    assert_eq!(refused(&mut lab, right.clone()).await, scope);
    assert_eq!((lab.one("SELECT count(*) FROM gl_connection"), lab.one("SELECT count(*) FROM org_secret WHERE name = 'gitlab.token'")), (0, 0));

    // A group's or a project's token may not be told about itself: that it works is enough.
    lab.gitlab.state().token = Value::Null;
    let saved = lab.admin.put(CONNECTION, right).await;
    assert_eq!((&saved["connected"], &saved["expiresAt"]), (&json!(true), &json!(null)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_address_does_not_change_under_connected_projects() {
    let mut lab = Lab::connected().await;
    let other = FakeGitlab::start().await;
    let moved = json!({ "baseUrl": other.url, "token": TOKEN });
    let refusal = "Projects of the GitLab at the current address are connected; disconnect them before you change the address";

    let (status, answer) = lab.admin.send(Method::PUT, CONNECTION, Some(moved.clone())).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, refusal));

    // Not through removing the connection either: the projects' numbers are the old GitLab's.
    let removed = lab.admin.delete(CONNECTION).await;
    assert_eq!((&removed["connected"], &removed["baseUrl"], &removed["projects"]), (&json!(false), &json!(lab.gitlab.url), &json!(1)));
    let (status, answer) = lab.admin.send(Method::PUT, CONNECTION, Some(moved.clone())).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, refusal));
    assert!(other.calls().is_empty());

    lab.admin.delete(&format!("/api/m/gitlab/repositories/{}", lab.repo(7))).await;
    assert_eq!(lab.admin.put(CONNECTION, moved).await["baseUrl"], other.url);
}

// ---------- off means off ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_new_instance_has_the_module_off() {
    let app = common::test_app(hub_server::modules());
    let mut admin = Client::new(hub_server::build_router(app.clone()));
    admin.setup(true).await;

    let boot = admin.get("/api/bootstrap").await;
    let module = boot["modules"].as_array().unwrap().iter().find(|module| module["id"] == "gitlab").unwrap().clone();
    assert_eq!(module["enabled"], false, "{module}");
    assert_eq!(admin.refused(Method::GET, CONNECTION, None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_module_is_off_for_the_instance_no_gitlab_is_asked_anything() {
    let mut lab = Lab::connected().await;
    let repo = lab.repo(7);
    let kept = stored(&lab, repo);
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Changed" }));
    lab.admin.put("/api/admin/modules/gitlab", json!({ "enabled": false })).await;
    lab.gitlab.take_paths();

    lab.poll().await;
    for (method, path, body) in [
        (Method::GET, CONNECTION.to_string(), None),
        (Method::PUT, CONNECTION.to_string(), Some(lab.connection())),
        (Method::DELETE, CONNECTION.to_string(), None),
        (Method::GET, "/api/m/gitlab/projects/WEB/available".to_string(), None),
        (Method::GET, "/api/m/gitlab/projects/WEB/repositories".to_string(), None),
        (Method::POST, "/api/m/gitlab/projects/WEB/repositories".to_string(), Some(json!({ "remoteId": 7 }))),
        (Method::POST, format!("/api/m/gitlab/repositories/{repo}/sync"), Some(json!({}))),
        (Method::DELETE, format!("/api/m/gitlab/repositories/{repo}"), None),
    ] {
        assert_eq!(lab.admin.refused(method.clone(), &path, body).await, StatusCode::NOT_FOUND, "{method} {path}");
    }

    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());
    assert_eq!(stored(&lab, repo), kept);

    // Switched on again, it goes on where it was.
    lab.admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;
    lab.poll().await;
    assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 5"), "WEB-1 Changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_module_is_off_for_a_project_that_project_is_not_read() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    let (web, api) = (lab.repo(7), lab.connect("API", 8).await);
    let kept = stored(&lab, web);
    lab.gitlab.take_paths();

    // Its own module, and the one that shows what it reads.
    for module in ["gitlab", "github"] {
        lab.admin.put(&format!("/api/projects/WEB/modules/{module}"), json!({ "enabled": false })).await;
        lab.poll().await;
        let paths = lab.gitlab.take_paths();
        assert!(paths.iter().any(|path| path == "/projects/8") && paths.iter().all(|path| path.starts_with("/projects/8")), "{module}: {paths:?}");

        let (status, answer) = lab.admin.send(Method::POST, &format!("/api/m/gitlab/repositories/{web}/sync"), Some(json!({}))).await;
        assert!(matches!(status, StatusCode::NOT_FOUND | StatusCode::CONFLICT), "{module}: {status} {answer}");
        for (method, body) in [(Method::GET, None), (Method::POST, Some(json!({ "remoteId": 7 })))] {
            let path = if method == Method::GET { "/api/m/gitlab/projects/WEB/available" } else { "/api/m/gitlab/projects/WEB/repositories" };
            let (status, answer) = lab.admin.send(method.clone(), path, body).await;
            assert!(matches!(status, StatusCode::NOT_FOUND | StatusCode::CONFLICT), "{module}: {method} {status} {answer}");
        }

        assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new(), "{module}");
        assert_eq!(stored(&lab, web), kept, "{module}");
        lab.admin.put(&format!("/api/projects/WEB/modules/{module}"), json!({ "enabled": true })).await;
    }

    lab.poll().await;
    let paths = lab.gitlab.take_paths();
    assert!(paths.contains(&"/projects/7".to_string()) && paths.contains(&"/projects/8".to_string()), "{paths:?}");
    assert_ne!(lab.text(&format!("SELECT last_synced_at FROM gh_repo WHERE id = {api}")), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_it_is_off_for_and_one_that_is_suspended_or_to_be_deleted_are_not_read() {
    let mut lab = Lab::start().await;
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Things" })).await;
    olga.put(CONNECTION, lab.connection()).await;
    olga.post("/api/m/gitlab/projects/OTH/repositories", json!({ "remoteId": 7 })).await;
    lab.first_read(lab.repo(7)).await;
    let connected = lab.one("SELECT count(*) FROM gl_project WHERE org_id = 2");
    assert_eq!(connected, 1);

    for (off, on) in [
        ("INSERT INTO org_setting (org_id, key, value) VALUES (2, 'operator:modules_off', '[\"gitlab\"]')", "DELETE FROM org_setting WHERE org_id = 2 AND key = 'operator:modules_off'"),
        ("UPDATE organization SET suspended_at = '2026-01-01' WHERE id = 2", "UPDATE organization SET suspended_at = NULL WHERE id = 2"),
        ("UPDATE organization SET delete_after = '2099-01-01' WHERE id = 2", "UPDATE organization SET delete_after = NULL WHERE id = 2"),
    ] {
        lab.exec(off);
        lab.gitlab.take_paths();
        lab.poll().await;
        assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new(), "{off}");

        lab.exec(on);
        lab.poll().await;
        assert!(!lab.gitlab.take_paths().is_empty(), "{on}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_under_way_ends_when_the_module_is_switched_off_or_the_connection_or_the_project_goes() {
    let lab = Lab::connected().await;
    let repo = lab.repo(7);
    let set = |lab: &Lab, sql: String| {
        let app = lab.app.clone();
        move || {
            app.db.write(|tx| Ok(tx.execute_batch(&sql)?)).unwrap();
        }
    };
    type Switch = Box<dyn FnOnce() + Send>;
    let ways: Vec<(&str, Switch)> = vec![
        ("the module for the project", Box::new(set(&lab, "INSERT INTO project_module_off (project_id, module_id) SELECT id, 'gitlab' FROM project WHERE key = 'WEB'".into()))),
        ("the connection", Box::new(set(&lab, "UPDATE gl_connection SET connected_at = NULL".into()))),
        ("a new token", Box::new(set(&lab, "UPDATE gl_connection SET connected_at = 'later'".into()))),
        ("the module for the instance", {
            let app = lab.app.clone();
            Box::new(move || app.set_module_enabled(&Actor::system("test"), "gitlab", false).unwrap())
        }),
    ];

    for (what, switch) in ways {
        let kept = stored(&lab, repo);
        lab.gitlab.change(7, 5, json!({ "title": format!("WEB-1 {what}") }));
        lab.gitlab.state().before = Some(("/projects/7/repository/branches".to_string(), switch));
        lab.gitlab.take_paths();
        lab.poll().await;

        assert_eq!(lab.gitlab.take_paths(), ["/projects/7", "/projects/7/repository/branches"], "{what}: nothing is asked after that");
        assert_eq!(stored(&lab, repo), kept, "{what}: and nothing is stored");

        lab.exec("DELETE FROM project_module_off");
        lab.exec("UPDATE gl_connection SET connected_at = 'now'");
        lab.app.set_module_enabled(&Actor::system("test"), "gitlab", true).unwrap();
        lab.poll().await;
        assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 5"), format!("WEB-1 {what}"));
    }
}

// ---------- the token goes to one address ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_and_a_next_page_at_another_address_are_not_followed_with_the_token() {
    let mut lab = Lab::connected().await;
    let other = FakeGitlab::start().await;
    let path = format!("/api/m/gitlab/repositories/{}/sync", lab.repo(7));
    let kept = lab.text("SELECT json_group_array(json_array(name, deleted)) FROM gh_branch");

    lab.gitlab.instead("/projects/7", Instead { location: Some(format!("{}/api/v4/projects/7", other.url)), once: true, ..Instead::status(302) });
    let (status, answer) = lab.admin.send(Method::POST, &path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(message(&answer), "GitLab sent the request on to another address, and team-hub does not follow it with the token; check the GitLab address");

    // The first page of a list, and the address of its second one on another host.
    lab.gitlab.state().page_size = 1;
    lab.gitlab.state().next_page_at = Some(other.url.clone());
    let (status, answer) = lab.admin.send(Method::POST, &path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(message(&answer), "GitLab's list goes on at another address, and team-hub does not follow it with the token; check the GitLab address");

    assert!(other.calls().is_empty(), "{:?}", other.calls());
    assert_eq!(lab.text("SELECT json_group_array(json_array(name, deleted)) FROM gh_branch"), kept, "half a list deletes no branch");
    assert_eq!(lab.code("WEB").await["repos"][0]["syncError"], answer["error"]["message"], "the project says why it is not read");

    // The same list at GitLab's own address is read to its end.
    lab.gitlab.state().next_page_at = None;
    lab.admin.post(&path, json!({})).await;
    assert_eq!(lab.code("WEB").await["repos"][0]["syncError"], Value::Null);
}

// ---------- other organizations and roles ----------

#[tokio::test(flavor = "multi_thread")]
async fn another_organizations_projects_and_connection_are_not_found() {
    let mut lab = Lab::connected().await;
    let repo = lab.repo(7);
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Things" })).await;
    lab.gitlab.take_paths();

    // As a project and a repository that do not exist.
    for (theirs, nobodys) in [("WEB", "NOPE"), (&repo.to_string(), "999999")] {
        let paths: Vec<(Method, String, Option<Value>)> = match theirs {
            "WEB" => vec![
                (Method::GET, "projects/{}/available".into(), None),
                (Method::GET, "projects/{}/repositories".into(), None),
                (Method::POST, "projects/{}/repositories".into(), Some(json!({ "remoteId": 7 }))),
            ],
            _ => vec![(Method::POST, "repositories/{}/sync".into(), Some(json!({}))), (Method::DELETE, "repositories/{}".into(), None)],
        };

        for (method, path, body) in paths {
            let (status, answer) = olga.send(method.clone(), &format!("/api/m/gitlab/{}", path.replace("{}", theirs)), body.clone()).await;
            let missing = olga.send(method.clone(), &format!("/api/m/gitlab/{}", path.replace("{}", nobodys)), body).await;
            assert_eq!((status, &answer), (StatusCode::NOT_FOUND, &missing.1), "{method} {path}");
        }
    }

    // In their own project there is no GitLab until they connect one, though organization 1 has.
    let (status, answer) = olga.send(Method::POST, "/api/m/gitlab/projects/OTH/repositories", Some(json!({ "remoteId": 7 }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, NOT_CONNECTED));
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());

    // Connected to the same GitLab they may have the same project, and are not told that somebody does.
    olga.put(CONNECTION, lab.connection()).await;
    let available = olga.get("/api/m/gitlab/projects/OTH/available").await;
    assert_eq!(available, json!([{ "remoteId": 7, "path": "acme/tools/web", "connected": false }]));
    let theirs = olga.post("/api/m/gitlab/projects/OTH/repositories", json!({ "remoteId": 7 })).await;
    assert_eq!(theirs["repos"][0]["fullName"], "acme/tools/web");
    assert_eq!(lab.admin.get("/api/m/gitlab/projects/WEB/repositories").await["repos"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_administrator_connects_an_editor_reads_and_a_viewer_does_neither() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    let repo = lab.repo(7);
    let sync = format!("/api/m/gitlab/repositories/{repo}/sync");
    let remove = format!("/api/m/gitlab/repositories/{repo}");
    let list = "/api/m/gitlab/projects/WEB/repositories";
    lab.admin.patch("/api/projects/WEB", json!({ "isPrivate": true })).await;

    for (role, connects, syncs) in [
        (None, StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
        (Some("viewer"), StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
        (Some("member"), StatusCode::FORBIDDEN, StatusCode::OK),
        (Some("admin"), StatusCode::OK, StatusCode::OK),
    ] {
        let name = role.unwrap_or("nobody");
        let email = format!("{name}@acme.example");
        let (mut person, _) = lab.admin.member(name, &email).await;

        if let Some(role) = role {
            lab.admin.post("/api/projects/WEB/members", json!({ "email": email, "role": role })).await;
        }

        assert_eq!(person.refused(Method::GET, list, None).await, connects, "{name} lists");
        assert_eq!(person.refused(Method::GET, "/api/m/gitlab/projects/WEB/available", None).await, connects, "{name} looks for projects");
        assert_eq!(person.refused(Method::POST, &sync, Some(json!({}))).await, syncs, "{name} reads");

        if role != Some("admin") {
            assert_eq!(person.refused(Method::POST, list, Some(json!({ "remoteId": 8 }))).await, connects, "{name} connects");
            assert_eq!(person.refused(Method::DELETE, &remove, None).await, connects, "{name} disconnects");
        } else {
            let connected = person.post(list, json!({ "remoteId": 8 })).await;
            assert_eq!(connected["repos"].as_array().unwrap().len(), 2);
            person.delete(&remove).await;
        }
    }

    assert_eq!(lab.one("SELECT count(*) FROM gl_project"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_of_gitlab_is_connected_once_and_the_other_project_is_named_to_those_who_see_it() {
    let mut lab = Lab::connected().await;
    let (mut mia, _) = lab.admin.member("Mia Member", "mia@example.com").await;
    lab.admin.post("/api/projects/API/members", json!({ "email": "mia@example.com", "role": "admin" })).await;
    lab.admin.patch("/api/projects/WEB", json!({ "isPrivate": true })).await;
    let body = || Some(json!({ "remoteId": 7 }));

    let (status, answer) = lab.admin.send(Method::POST, "/api/m/gitlab/projects/API/repositories", body()).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "acme/tools/web is already connected to project WEB"));
    let (status, answer) = mia.send(Method::POST, "/api/m/gitlab/projects/API/repositories", body()).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "acme/tools/web is already connected to another project"));
    assert_eq!(mia.get("/api/m/gitlab/projects/API/available").await[0]["connected"], true);

    let (status, answer) = lab.admin.send(Method::POST, "/api/m/gitlab/projects/API/repositories", Some(json!({ "remoteId": 99 }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::BAD_GATEWAY, "GitLab does not have this project, or does not show it to the token's account"));
}

// ---------- reading ----------

#[tokio::test(flavor = "multi_thread")]
async fn the_first_read_links_everything_and_moves_no_issue() {
    let mut lab = Lab::start().await;
    let (one, two) = (lab.status("WEB-1").await, lab.status("WEB-2").await);
    lab.admin.put(CONNECTION, lab.connection()).await;
    lab.connect("WEB", 7).await;

    let code = lab.code("WEB").await;
    let repo = &code["repos"][0];
    assert_eq!((&repo["host"], &repo["fullName"], &repo["url"]), (&json!("gitlab"), &json!("acme/tools/web"), &json!("https://gitlab.example.com/acme/tools/web")));
    assert_eq!((&repo["openPrs"], &repo["branches"], &repo["syncError"]), (&json!(1), &json!(2), &json!(null)));
    let open = code["pulls"].as_array().unwrap().iter().find(|pull| pull["number"] == 5).unwrap();
    // The address is the project's own, whatever the answer says.
    assert_eq!(open["url"], "https://gitlab.example.com/acme/tools/web/-/merge_requests/5");
    assert_eq!((&open["author"], &open["review"], &open["checks"]), (&json!("ola"), &json!("pending"), &json!("running")));

    let panel = lab.admin.get("/api/issues/WEB-1").await["panels"]["github"].clone();
    assert_eq!((&panel["hosts"], &panel["repos"]), (&json!(["gitlab"]), &json!([])), "no branch is offered to be created there");
    assert_eq!((&panel["prs"][0]["number"], &panel["branches"][0]["name"], &panel["commits"][0]["sha"]), (&json!(5), &json!("feature/WEB-1-sync"), &json!("c1")));
    assert_eq!(lab.admin.get("/api/issues/WEB-2").await["panels"]["github"]["prs"][0]["state"], "merged");

    // Neither the merge that fixes WEB-2, nor the open request of WEB-1, nor "#done" in a commit. Nor does a
    // later read that sees them again.
    assert_eq!((lab.status("WEB-1").await, lab.status("WEB-2").await), (one.clone(), two.clone()));
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Sync me again" }));
    lab.gitlab.change(7, 4, json!({ "title": "WEB-2 Older work" }));
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE title LIKE '%again' OR title LIKE '%Older work'"), 2);
    assert_eq!((lab.status("WEB-1").await, lab.status("WEB-2").await), (one, two));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_read_asks_for_what_changed() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().calls.clear();
    {
        let mut state = lab.gitlab.state();
        let project = state.projects.get_mut(&7).unwrap();
        // A head that moved, one that was pushed over, a new branch, and one that is gone.
        project.branches = vec![branch("trunk", "t2"), branch("web-2-again", "n1"), branch("feature/WEB-1-sync", "s6")];
        project.ranges = [
            ("t1..t2".to_string(), vec![commit("c2", "WEB-2 on the trunk")]),
            ("t2..n1".to_string(), vec![commit("c3", "WEB-2 on a branch")]),
            ("s6".to_string(), vec![commit("c4", "WEB-1 pushed over")]),
        ]
        .into();
        project.merge_requests[0]["updated_at"] = json!(ago(1));
        project.merge_requests[0]["sha"] = json!("s6");
        project.merge_requests[0]["draft"] = json!(true);
        project.approved_by.insert(5, json!([{ "user": { "username": "ada" } }]));
        project.head_pipelines.insert(5, json!({ "status": "success" }));
    }
    lab.poll().await;

    let calls = lab.gitlab.calls();
    let query = |path: &str| calls.iter().find(|call| call.path == path).unwrap_or_else(|| panic!("{path}: {calls:?}")).query.clone();
    assert!(query("/projects/7/merge_requests").contains("updated_after=") && query("/projects/7/merge_requests").contains("scope=all"));
    assert!(!calls.iter().any(|call| call.path == "/projects/7/merge_requests/4"), "a merged request is not asked about again");

    let commits = lab.text("SELECT group_concat(sha) FROM (SELECT sha FROM gh_commit ORDER BY sha)");
    assert_eq!(commits, "c1,c2,c3,c4");
    let request = lab.code("WEB").await["pulls"].as_array().unwrap().iter().find(|pull| pull["number"] == 5).unwrap().clone();
    assert_eq!((&request["draft"], &request["review"], &request["checks"]), (&json!(true), &json!("approved"), &json!("passing")));

    // Nothing changed: the branches are not asked for their commits again.
    lab.gitlab.take_paths();
    lab.gitlab.state().projects.get_mut(&7).unwrap().merge_requests.clear();
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths(), ["/projects/7", "/projects/7/repository/branches", "/projects/7/pipelines", "/projects/7/merge_requests"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_and_a_pipeline_say_what_they_say_on_gitlab() {
    let lab = Lab::connected().await;
    let shown = |lab: &Lab| lab.text("SELECT review || ' ' || coalesce(checks, 'none') || ' ' || commented FROM gh_pr WHERE number = 5");
    let people = |states: &[&str]| Value::Array(states.iter().map(|state| json!({ "user": { "username": "x" }, "state": state })).collect());
    let approver = json!([{ "user": { "username": "ada" } }]);

    for (reviewers, approved_by, pipeline, expected) in [
        (people(&[]), json!([]), Value::Null, "pending none 0"),
        (people(&["unreviewed", "review_started"]), json!([]), json!({ "status": "pending" }), "pending running 0"),
        (people(&["reviewed"]), json!([]), json!({ "status": "failed" }), "commented failing 1"),
        (people(&["reviewed", "approved"]), approver.clone(), json!({ "status": "success" }), "approved passing 1"),
        (people(&["requested_changes", "approved"]), approver.clone(), json!({ "status": "canceled" }), "changes_requested failing 0"),
    ] {
        {
            let mut state = lab.gitlab.state();
            let project = state.projects.get_mut(&7).unwrap();
            project.merge_requests[0]["updated_at"] = json!(ago(0));
            project.reviewers.insert(5, reviewers.clone());
            project.approved_by.insert(5, approved_by);
            project.head_pipelines.insert(5, pipeline);
        }
        lab.poll().await;
        assert_eq!(shown(&lab), expected, "{reviewers}");
    }

    // A pipeline that ends does not change the merge request: it is found by its commit, or by its ref.
    lab.gitlab.state().projects.get_mut(&7).unwrap().merge_requests[0]["updated_at"] = json!(ago(600));
    for (pipeline, status, expected) in [
        (json!({ "sha": "s5", "ref": "feature/WEB-1-sync", "updated_at": ago(0) }), "success", "changes_requested passing 0"),
        (json!({ "sha": "m1", "ref": "refs/merge-requests/5/merge", "updated_at": ago(0) }), "failed", "changes_requested failing 0"),
    ] {
        {
            let mut state = lab.gitlab.state();
            let project = state.projects.get_mut(&7).unwrap();
            project.pipelines = vec![pipeline.clone()];
            project.head_pipelines.insert(5, json!({ "status": status }));
        }
        lab.poll().await;
        assert_eq!(shown(&lab), expected, "{pipeline}");
    }

    // An edition without approvals, and a token that may not read the pipelines, are no error.
    for path in ["/projects/7/merge_requests/5/approvals", "/projects/7/merge_requests/5/reviewers", "/projects/7/pipelines"] {
        lab.gitlab.instead(path, Instead::status(if path.ends_with("pipelines") { 403 } else { 404 }));
    }
    lab.gitlab.change(7, 5, json!({}));
    lab.poll().await;
    assert_eq!(shown(&lab), "pending failing 0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_is_gone_only_when_the_list_was_read_to_its_end() {
    let lab = Lab::connected().await;
    let gone = |lab: &Lab| lab.text("SELECT group_concat(name) FROM gh_branch WHERE deleted = 1");
    lab.gitlab.state().projects.get_mut(&7).unwrap().branches.remove(1);
    let list = "/projects/7/repository/branches";

    // Not when the list fails, nor when the project has its repository switched off.
    lab.gitlab.instead(list, Instead::status(500).once());
    lab.poll().await;
    assert_eq!(gone(&lab), "");
    lab.gitlab.state().projects.get_mut(&7).unwrap().about["repository_access_level"] = json!("disabled");
    lab.poll().await;
    assert_eq!(gone(&lab), "");
    lab.gitlab.state().projects.get_mut(&7).unwrap().about["repository_access_level"] = json!("enabled");

    // One of several pages may have skipped a branch, so GitLab is asked for it by name.
    {
        let mut state = lab.gitlab.state();
        state.page_size = 1;
        state.projects.get_mut(&7).unwrap().branches.push(branch("third", "t1"));
        state.instead.push((format!("{list}/feature%2FWEB-1-sync"), Instead::status(403).once()));
    }
    lab.poll().await;
    assert_eq!(gone(&lab), "", "GitLab did not say that it is gone");
    lab.poll().await;
    assert_eq!(gone(&lab), "feature/WEB-1-sync");
    assert_eq!(lab.one("SELECT count(*) FROM gh_branch WHERE deleted = 0"), 2);

    // A list that fits a page is enough by itself, and a branch that comes back is there again.
    lab.gitlab.state().page_size = 100;
    lab.gitlab.state().projects.get_mut(&7).unwrap().branches = vec![branch("trunk", "t1"), branch("feature/WEB-1-sync", "s5")];
    lab.poll().await;
    assert_eq!(gone(&lab), "third");

    // An empty repository has no branches at all.
    lab.gitlab.state().projects.get_mut(&7).unwrap().about["empty_repo"] = json!(true);
    lab.gitlab.take_paths();
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_branch WHERE deleted = 0"), 0);
    assert!(!lab.gitlab.take_paths().contains(&list.to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_token_stops_the_reading_and_shows_on_the_connection() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("API", 8).await;

    // A 401 of one project alone is not the token's.
    lab.gitlab.instead("/projects/7", Instead::status(401).once());
    lab.poll().await;
    let connection = lab.admin.get(CONNECTION).await;
    assert_eq!(connection["error"], Value::Null, "{connection}");
    assert!(lab.code("WEB").await["repos"][0]["syncError"].as_str().unwrap().starts_with("GitLab does not let the token read this"));
    lab.poll().await;
    assert_eq!(lab.code("WEB").await["repos"][0]["syncError"], Value::Null);

    for path in ["/user", "/projects/7", "/projects/8"] {
        lab.gitlab.instead(path, Instead::status(401));
    }
    lab.gitlab.take_paths();
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths().len(), 2, "one project, and whose token it is; not the other project");
    assert_eq!(lab.admin.get(CONNECTION).await["error"], REJECTED);
    for project in ["WEB", "API"] {
        assert_eq!(lab.code(project).await["repos"][0]["syncError"], REJECTED, "{project}");
        assert_eq!(lab.admin.get(&format!("/api/m/gitlab/projects/{project}/repositories")).await["error"], REJECTED, "{project}");
    }

    // From then on nothing is asked, by the timer or by hand.
    lab.poll().await;
    let (status, answer) = lab.admin.send(Method::POST, &format!("/api/m/gitlab/repositories/{}/sync", lab.repo(7)), Some(json!({}))).await;
    assert_eq!((status, message(&answer)), (StatusCode::BAD_GATEWAY, REJECTED));
    assert_eq!(lab.admin.refused(Method::GET, "/api/m/gitlab/projects/WEB/available", None).await, StatusCode::BAD_GATEWAY);
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());

    // Until an owner gives it a new token.
    lab.gitlab.state().instead.clear();
    assert_eq!(lab.admin.put(CONNECTION, lab.connection()).await["error"], Value::Null);
    lab.poll().await;
    for project in ["WEB", "API"] {
        assert_eq!(lab.code(project).await["repos"][0]["syncError"], Value::Null, "{project}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_is_left_alone_for_as_long_as_it_asks() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("API", 8).await;

    // A second is waited out.
    lab.gitlab.instead("/projects/7", Instead::wait(1).once());
    lab.gitlab.take_paths();
    lab.poll().await;
    let paths = lab.gitlab.take_paths();
    assert_eq!(paths.iter().filter(|path| *path == "/projects/7").count(), 2, "{paths:?}");
    assert_eq!(lab.admin.get(CONNECTION).await["heldUntil"], Value::Null);

    // So is no time at all: GitLab is not asked again and again without a pause.
    lab.gitlab.instead("/projects/7", Instead::wait(0).once());
    let asked = std::time::Instant::now();
    lab.poll().await;
    assert!(asked.elapsed() >= Duration::from_secs(1));
    lab.gitlab.take_paths();

    // An hour is not: the read ends, the other projects wait too, and it is no fault of the project.
    lab.gitlab.instead("/projects/7", Instead::wait(3600));
    lab.gitlab.instead("/projects/8", Instead::wait(3600));
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths().len(), 1);
    let until = lab.admin.get(CONNECTION).await["heldUntil"].as_str().unwrap().to_string();
    let wait = chrono::DateTime::parse_from_rfc3339(&until).unwrap().signed_duration_since(chrono::Utc::now());
    assert!((3500..=3600).contains(&wait.num_seconds()), "{until}");
    assert_eq!(lab.code("WEB").await["repos"][0]["syncError"], Value::Null);
    lab.gitlab.state().instead.clear();
    lab.poll().await;
    assert_eq!(lab.admin.refused(Method::POST, &format!("/api/m/gitlab/repositories/{}/sync", lab.repo(7)), Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());

    lab.exec("UPDATE gl_connection SET held_until = '2026-01-01'");
    lab.poll().await;
    assert!(!lab.gitlab.take_paths().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_told_to_wait_half_way_keeps_what_it_has_and_finds_the_rest_later() {
    for (at, head) in [("/projects/7/repository/commits", "s5"), ("/projects/7/merge_requests/5/approvals", "s6")] {
        let lab = Lab::connected().await;
        lab.gitlab.take_paths();
        {
            let mut state = lab.gitlab.state();
            let project = state.projects.get_mut(&7).unwrap();
            project.merge_requests[0]["title"] = json!("WEB-1 Renamed");
            project.merge_requests[0]["updated_at"] = json!(ago(0));
            project.approved_by.insert(5, json!([{ "user": { "username": "ada" } }]));
            project.branches[1] = branch("feature/WEB-1-sync", "s6");
            project.ranges.insert("s5..s6".to_string(), vec![commit("c2", "WEB-1 more")]);
            state.instead.push((at.to_string(), Instead::wait(3600)));
        }
        lab.poll().await;
        assert_eq!(lab.gitlab.take_paths().last().unwrap(), at, "nothing is asked after that");
        assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 5"), "WEB-1 Renamed", "{at}");
        assert_eq!(lab.text("SELECT review FROM gh_pr WHERE number = 5"), "pending", "{at}: as they were at the read before");
        assert_eq!(lab.text("SELECT sync_error FROM gh_repo"), "", "{at}: that is no fault of the project");
        assert_eq!(lab.text("SELECT sha FROM gh_branch WHERE name LIKE 'feature/%'"), head, "{at}");
        assert_ne!(lab.text("SELECT held_until FROM gl_connection"), "", "{at}");

        {
            let mut state = lab.gitlab.state();
            state.instead.clear();
            state.projects.get_mut(&7).unwrap().merge_requests[0]["updated_at"] = json!(ago(600));
        }
        lab.exec("UPDATE gl_connection SET held_until = NULL");
        lab.poll().await;
        assert_eq!(lab.text("SELECT review FROM gh_pr WHERE number = 5"), "approved", "{at}");
        assert_eq!(lab.text("SELECT sha FROM gh_branch WHERE name LIKE 'feature/%'"), "s6", "{at}");
        assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha = 'c2'"), 1, "{at}");
    }
}

/// What a project shows about its last read, without the part that is always the same.
fn not_read(lab: &Lab) -> String {
    let error = lab.text("SELECT sync_error FROM gh_repo");

    error.strip_prefix("Not everything could be read; team-hub asks for the rest again: ").map_or(error.clone(), String::from)
}

#[tokio::test(flavor = "multi_thread")]
async fn what_gitlab_fails_to_answer_once_is_read_the_next_time() {
    let commits = "/projects/7/repository/commits?ref_name=s5..s6";
    let ways = [
        (commits, Instead::status(500), "GitLab answered with status 500", "s5", "approved"),
        (commits, Instead::status(200), "GitLab sent an answer team-hub cannot read; check the GitLab address", "s5", "approved"),
        ("/projects/7/merge_requests/5/approvals", Instead::status(502), "GitLab answered with status 502", "s6", "pending"),
        ("/projects/7/merge_requests/5", Instead::status(403), "GitLab does not let the token read this; it needs the scope read_api and at least the role Reporter in the project", "s6", "pending"),
        ("/projects/7/merge_requests/5/reviewers", Instead::status(401), "GitLab does not let the token read this; it needs the scope read_api and at least the role Reporter in the project", "s6", "pending"),
    ];

    for (at, answer, reason, head, review) in ways {
        let mut lab = Lab::connected().await;
        {
            let mut state = lab.gitlab.state();
            let project = state.projects.get_mut(&7).unwrap();
            project.merge_requests[0]["title"] = json!("WEB-1 Renamed");
            project.merge_requests[0]["updated_at"] = json!(ago(0));
            project.approved_by.insert(5, json!([{ "user": { "username": "ada" } }]));
            project.branches[1] = branch("feature/WEB-1-sync", "s6");
            project.branches.push(branch("other", "t2"));
            project.ranges.insert("s5..s6".to_string(), vec![commit("c2", "WEB-1 more")]);
            project.ranges.insert("t1..t2".to_string(), vec![commit("c3", "WEB-2 other")]);
            state.instead.push((at.to_string(), answer.once()));
        }
        let shown = |lab: &Lab| {
            let of = |sql: &str| lab.text(sql);

            (of("SELECT sha FROM gh_branch WHERE name LIKE 'feature/%'"), of("SELECT review FROM gh_pr WHERE number = 5"), of("SELECT title FROM gh_pr WHERE number = 5"))
        };

        lab.poll().await;
        assert_eq!(not_read(&lab), reason, "{at}: the project shows it");
        assert_ne!(lab.text("SELECT sync_error FROM gh_repo"), reason);
        assert_eq!(shown(&lab), (head.to_string(), review.to_string(), "WEB-1 Renamed".to_string()), "{at}: the rest is stored");
        assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha = 'c3'"), 1, "{at}");
        assert_eq!(lab.admin.get(CONNECTION).await["error"], Value::Null, "{at}: the connection works");

        lab.poll().await;
        assert_eq!(shown(&lab), ("s6".to_string(), "approved".to_string(), "WEB-1 Renamed".to_string()), "{at}");
        assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha IN ('c2', 'c3')"), 2, "{at}");
        assert_eq!((not_read(&lab).as_str(), lab.one("SELECT count(*) FROM gl_left")), ("", 0), "{at}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_gitlab_never_answers_takes_nobodys_place() {
    let lab = Lab::connected().await;
    // More of them than one read puts up with, before one that works and an old one still to come.
    {
        let mut state = lab.gitlab.state();
        let project = state.projects.get_mut(&7).unwrap();
        let open = |number: i64| json!({ "iid": number, "title": format!("WEB-1 Part {number}"), "state": "opened", "created_at": ago(1), "updated_at": ago(0) });
        project.merge_requests = (11..=18).map(open).collect();
        project.merge_requests.push(json!({ "iid": 3, "title": "WEB-2 Older", "state": "merged", "created_at": ago(900), "updated_at": ago(800) }));
        project.approved_by.insert(18, json!([{ "user": { "username": "ada" } }]));
        state.instead.extend((11..=17).map(|number| (format!("/projects/7/merge_requests/{number}/approvals"), Instead::status(500))));
        state.calls.clear();
    }
    lab.exec(&format!("UPDATE gl_project SET older_than = '{}'", ago(700)));
    let asked = |lab: &Lab| -> Vec<i64> {
        let paths = lab.gitlab.take_paths();

        paths.iter().filter_map(|path| path.strip_prefix("/projects/7/merge_requests/")?.strip_suffix("/approvals")?.parse().ok()).collect()
    };
    let review = |lab: &Lab, number: i64| lab.text(&format!("SELECT review FROM gh_pr WHERE number = {number}"));

    lab.poll().await;
    assert_eq!(asked(&lab), [11, 12, 13, 14, 15], "then GitLab is asked nothing more");
    assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE number BETWEEN 11 AND 18"), 8, "what the list says is stored");
    assert_eq!(not_read(&lab), "GitLab answered with status 500");

    // From the next read on they come last, each in its turn.
    lab.poll().await;
    assert_eq!(asked(&lab), [16, 17, 18, 11, 12, 13]);
    assert_eq!(review(&lab, 18), "approved");
    assert_eq!((lab.one("SELECT count(*) FROM gh_pr WHERE number = 3"), lab.text("SELECT older_than FROM gl_project")), (1, String::new()));
    lab.poll().await;
    // 18 changed lately, so it is looked at again; then the ones that wait longest.
    assert_eq!(asked(&lab), [18, 14, 15, 11, 12, 13]);
    assert_eq!(not_read(&lab), "GitLab answered with status 500", "it stays to be seen");
    assert_ne!(lab.text("SELECT last_synced_at FROM gh_repo"), "");

    // One that is over is asked about no more.
    lab.gitlab.change(7, 11, json!({ "state": "closed" }));
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gl_left WHERE name = '11'"), 0);

    lab.gitlab.state().instead.clear();
    lab.poll().await;
    assert_eq!((lab.one("SELECT count(*) FROM gl_left"), not_read(&lab).as_str(), review(&lab, 17).as_str()), (0, "", "pending"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gitlab_that_fails_at_everything_after_the_first_pages_is_not_asked_on_and_on() {
    let lab = Lab::connected().await;
    {
        let mut state = lab.gitlab.state();
        state.page_size = 20;
        let project = state.projects.get_mut(&7).unwrap();
        project.merge_requests = (11..=50)
            .map(|number| json!({ "iid": number, "title": format!("WEB-1 Part {number}"), "state": "opened", "created_at": ago(1), "updated_at": ago(0) }))
            .collect();
        project.branches[1] = branch("feature/WEB-1-sync", "s6");
        project.ranges.insert("s5..s6".to_string(), vec![commit("c2", "WEB-1 more")]);
        state.instead.extend((11..=50).map(|number| (format!("/projects/7/merge_requests/{number}"), Instead::status(500))));
        state.instead.extend(["/projects/7/merge_requests?page=2", "/projects/7/repository/commits"].map(|path| (path.to_string(), Instead::status(500))));
        state.calls.clear();
    }
    let kept = lab.text("SELECT last_synced_at FROM gh_repo");

    lab.poll().await;
    let paths = lab.gitlab.take_paths();
    assert_eq!(paths[..4], ["/projects/7", "/projects/7/repository/branches", "/projects/7/pipelines", "/projects/7/merge_requests"]);
    assert_eq!(paths[4..], ["merge_requests", "repository/commits", "merge_requests/11", "merge_requests/12", "merge_requests/13"].map(|path| format!("/projects/7/{path}")));
    assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE number > 10"), 20, "the first page is stored");
    assert_eq!(lab.text("SELECT sha FROM gh_branch WHERE name LIKE 'feature/%'"), "s5");
    assert_eq!(not_read(&lab), "GitLab answered with status 500");
    assert!(lab.text("SELECT last_synced_at FROM gh_repo") > kept);

    lab.gitlab.state().instead.clear();
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE number > 10"), 40, "nothing is lost");
    assert_eq!(lab.text("SELECT sha FROM gh_branch WHERE name LIKE 'feature/%'"), "s6");
    lab.poll().await;
    assert_eq!((lab.one("SELECT count(*) FROM gh_pr WHERE number > 10 AND review IS NULL"), not_read(&lab).as_str()), (0, ""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_token_and_a_module_switched_off_end_a_read_in_its_middle() {
    let lab = Lab::connected().await;
    let repo = lab.repo(7);
    let kept = stored(&lab, repo);
    let at = "/projects/7/merge_requests/5/approvals";
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Changed" }));
    lab.gitlab.take_paths();

    let app = lab.app.clone();
    lab.gitlab.state().before = Some((at.to_string(), Box::new(move || app.set_module_enabled(&Actor::system("test"), "gitlab", false).unwrap())));
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths().last().unwrap(), at, "nothing is asked after that");
    assert_eq!(stored(&lab, repo), kept);

    lab.app.set_module_enabled(&Actor::system("test"), "gitlab", true).unwrap();
    lab.gitlab.instead(at, Instead::status(401));
    lab.gitlab.instead("/user", Instead::status(401));
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths().last().unwrap(), "/user");
    assert_eq!((lab.text("SELECT error FROM gl_connection"), lab.text("SELECT sync_error FROM gh_repo")), (REJECTED.to_string(), REJECTED.to_string()));
    lab.exec("UPDATE gh_repo SET sync_error = NULL");
    assert_eq!(stored(&lab, repo), kept);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_larger_than_a_read_may_be_ends_it_and_stores_nothing() {
    let lab = Lab::connected().await;
    let repo = lab.repo(7);
    let kept = stored(&lab, repo);
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Changed" }));
    {
        let mut state = lab.gitlab.state();
        state.page_size = 1;
        // Without the branch of WEB-1. What team-hub has no use for counts too.
        state.projects.get_mut(&7).unwrap().branches =
            ["trunk", "other"].map(|name| json!({ "name": name, "commit": { "id": "t1" }, "of_no_use": "x".repeat(15_000) })).into();
    }

    lab.poll_within(Limits { bytes: 20_000, ..Limits::LONG }).await;
    let error = "GitLab sent more than team-hub reads at once; check the GitLab address";
    assert_eq!(lab.text(&format!("SELECT sync_error FROM gh_repo WHERE id = {repo}")), error);
    lab.exec("UPDATE gh_repo SET sync_error = NULL");
    assert_eq!(stored(&lab, repo), kept, "no branch is gone, and the time of the last read stays");

    lab.poll().await;
    assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 5"), "WEB-1 Changed");
    assert_eq!(lab.text("SELECT group_concat(name) FROM gh_branch WHERE deleted = 1"), "feature/WEB-1-sync");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_big_project_is_read_over_several_reads_and_never_from_the_start_again() {
    let few_bytes = Limits { bytes: 100_000, ..Limits::LONG };
    let little_time = Limits { time: Duration::from_secs(1), ..Limits::LONG };

    for (what, limits, slow) in [("bytes", few_bytes, 0), ("time", little_time, 300)] {
        let mut lab = Lab::start().await;
        lab.admin.put(CONNECTION, lab.connection()).await;
        lab.gitlab.instead("/projects/7/repository/branches", Instead::status(500).once());
        lab.connect("WEB", 7).await;
        {
            let mut state = lab.gitlab.state();
            state.page_size = 2;
            state.slow = vec![("/projects/7/merge_requests".to_string(), Duration::from_millis(slow))];
            state.projects.get_mut(&7).unwrap().merge_requests = (1..=12)
                .rev()
                .map(|number| {
                    json!({ "iid": number, "title": format!("WEB-2 Part {number}"), "description": "x".repeat(10_000), "state": "merged",
                            "updated_at": ago(1000 - number) })
                })
                .collect();
            state.calls.clear();
        }

        let stored = |lab: &Lab| lab.one("SELECT count(*) FROM gh_pr");
        let mut before = 0;
        let mut reads = 0;
        while stored(&lab) < 12 {
            lab.poll_within(limits).await;
            assert_eq!(lab.text("SELECT sync_error FROM gh_repo"), "", "{what}");
            assert!(stored(&lab) > before, "{what}: every read gets further than {before}");
            before = stored(&lab);
            reads += 1;
        }
        assert!(reads > 1, "{what}: it does not fit one read");

        lab.poll_within(limits).await;
        assert_eq!(lab.text("SELECT older_than FROM gl_project"), "", "{what}: nothing is left");
        let lists: Vec<String> = lab.gitlab.calls().into_iter().filter(|call| call.path == "/projects/7/merge_requests").map(|call| call.query).collect();
        let whole = lists.iter().filter(|query| !query.contains("updated_after") && !query.contains("updated_before") && !query.split('&').any(|pair| pair.starts_with("page="))).count();
        assert!(lists.iter().any(|query| query.contains("updated_before=")), "{what}: {lists:?}");
        assert_eq!(whole, 1, "{what}: only the first read asks for all of them: {lists:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_gitlab_holds_up_only_its_own_organization_and_not_for_long() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.gitlab.state().projects.insert(9, Project::new("other/things"));
    lab.connect("WEB", 8).await;
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Things" })).await;
    olga.put(CONNECTION, lab.connection()).await;
    olga.post("/api/m/gitlab/projects/OTH/repositories", json!({ "remoteId": 9 })).await;
    lab.first_read(lab.repo(9)).await;
    lab.gitlab.state().slow = ["/projects/7/", "/projects/8/"].map(|path| (path.to_string(), Duration::from_millis(1600))).into();
    // Two such answers are more than the limit, and one leaves over a second to ask for the next.
    let limits = Limits { time: Duration::from_secs(3), at_once: 1, ..Limits::LONG };
    let read = |lab: &Lab, remote: i64| lab.text(&format!("SELECT coalesce(sync_error, 'read') FROM gh_repo WHERE id = {}", lab.repo(remote)));

    lab.gitlab.take_paths();
    lab.poll_within(limits).await;
    let paths = lab.gitlab.take_paths();
    assert_eq!(paths[..3], ["/projects/7", "/projects/7/repository/branches", "/projects/7/pipelines"], "then its time is over");
    assert!(paths.len() > 3 && paths[3..].iter().all(|path| path.starts_with("/projects/9")), "and so is the organization's: {paths:?}");
    assert_eq!(read(&lab, 7), "GitLab answers too slowly, so nothing was read; team-hub tries again later");
    assert_eq!(read(&lab, 9), "read");

    // The next time it is the turn of the one that was left out.
    lab.poll_within(limits).await;
    let paths = lab.gitlab.take_paths();
    assert_eq!(paths[..3], ["/projects/8", "/projects/8/repository/branches", "/projects/8/pipelines"], "{paths:?}");
    assert!(!paths.iter().any(|path| path.starts_with("/projects/7")), "{paths:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_projects_of_an_organization_are_never_read_side_by_side() {
    let mut lab = Lab::connected().await;
    let all: Vec<i64> = (11..=16).collect();
    {
        let mut state = lab.gitlab.state();
        state.projects.extend(all.iter().map(|id| (*id, Project::new(&format!("acme/part-{id}")))));
        state.slow = vec![("/projects/".to_string(), Duration::from_millis(10))];
        state.calls.clear();
    }

    for id in &all {
        lab.admin.post("/api/m/gitlab/projects/WEB/repositories", json!({ "remoteId": id })).await;
    }
    for id in &all {
        lab.first_read(lab.repo(*id)).await;
    }

    // Whoever connects a project asks for `/projects/11` alone; what is below it is asked by the reader.
    let mut read: Vec<String> =
        lab.gitlab.take_paths().iter().filter_map(|path| path.strip_prefix("/projects/")?.split_once('/')).map(|(id, _)| id.to_string()).collect();
    read.dedup();
    assert_eq!(read, all.iter().map(i64::to_string).collect::<Vec<_>>());
    assert_eq!(lab.one("SELECT count(*) FROM gh_repo WHERE last_synced_at IS NOT NULL AND sync_error IS NULL"), 7);

    // Nor by hand, each for somebody else.
    let (mut mia, _) = lab.admin.member("Mia Member", "mia@example.com").await;
    lab.admin.post("/api/projects/WEB/members", json!({ "email": "mia@example.com", "role": "member" })).await;
    let sync = |remote: i64| format!("/api/m/gitlab/repositories/{}/sync", lab.repo(remote));
    let (first, second) = (sync(11), sync(12));
    lab.gitlab.state().slow[0].1 = Duration::from_millis(300);
    let (one, other) = tokio::join!(lab.admin.send(Method::POST, &first, Some(json!({}))), mia.send(Method::POST, &second, Some(json!({}))));
    let refused = if one.0 == StatusCode::OK { &other } else { &one };
    assert_eq!((one.0 == StatusCode::OK) as u8 + (other.0 == StatusCode::OK) as u8, 1, "{one:?} {other:?}");
    assert_eq!((refused.0, message(&refused.1)), (StatusCode::CONFLICT, "GitLab is being read for somebody right now; try again in a moment"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_project_does_not_stop_the_others() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.gitlab.state().projects.insert(9, Project::new("acme/docs"));
    lab.connect("API", 8).await;
    lab.connect("API", 9).await;
    lab.gitlab.state().projects.remove(&7);
    lab.gitlab.state().projects.get_mut(&8).unwrap().about = json!({ "nothing": "of use" });
    lab.exec("UPDATE gh_repo SET last_synced_at = '2026-12-01T00:00:00Z'");
    lab.poll().await;

    let read = |remote: i64| lab.text(&format!("SELECT coalesce(sync_error, 'read') FROM gh_repo WHERE id = {}", lab.repo(remote)));
    assert_eq!(read(7), "GitLab does not have this project, or does not show it to the token's account");
    assert_eq!(read(8), "GitLab sent an answer team-hub cannot read; check the GitLab address");
    assert_eq!(read(9), "read");
    assert_eq!(lab.one("SELECT count(*) FROM gh_repo WHERE last_synced_at > '2026-12-01T00:00:00Z'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_moved_on_gitlab_is_the_same_project() {
    let mut lab = Lab::connected().await;
    let repo = lab.repo(7);
    let moved = Project::new("acme/platform/mobile/very-long-name-of-a-group/web-app");
    lab.gitlab.state().projects.insert(7, moved);
    lab.poll().await;

    let shown = lab.code("WEB").await["repos"][0].clone();
    assert_eq!((&shown["id"], &shown["fullName"]), (&json!(repo), &json!("acme/platform/mobile/very-long-name-of-a-group/web-app")));
    assert_eq!(shown["url"], "https://gitlab.example.com/acme/platform/mobile/very-long-name-of-a-group/web-app");
}

#[tokio::test(flavor = "multi_thread")]
async fn projects_are_found_by_their_path() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/tools/mobile/app"));
    lab.gitlab.state().calls.clear();

    let found = lab.admin.get("/api/m/gitlab/projects/API/available?search=mobile").await;
    assert_eq!(found, json!([{ "remoteId": 8, "path": "acme/tools/mobile/app", "connected": false }]));
    let query = lab.gitlab.calls()[0].query.clone();
    assert!(query.contains("membership=true") && query.contains("search=mobile") && query.contains("search_namespaces=true"), "{query}");
}

// ---------- what goes and what stays ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnected_project_takes_its_code_along_and_leaves_the_issues() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("WEB", 8).await;
    let repo = lab.repo(7);
    lab.admin.delete(&format!("/api/m/gitlab/repositories/{repo}")).await;

    for (table, column) in [("gh_repo", "id"), ("gl_project", "repo_id"), ("gh_pr", "repo_id"), ("gh_branch", "repo_id"), ("gh_commit", "repo_id")] {
        assert_eq!(lab.one(&format!("SELECT count(*) FROM {table} WHERE {column} = {repo}")), 0, "{table}");
        assert!(lab.one(&format!("SELECT count(*) FROM {table}")) > 0, "{table}: the other project's stay");
    }
    assert_eq!(lab.one("SELECT count(*) FROM gh_ref WHERE kind = 'pr' AND ref_id NOT IN (SELECT id FROM gh_pr)"), 0);
    assert_eq!(lab.one("SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(lab.admin.get("/api/issues/WEB-1").await["panels"]["github"]["prs"].as_array().unwrap().len(), 1);
    assert!(lab.admin.get("/api/org/audit").await.to_string().contains("acme/tools/web"));

    // It can be connected again, to another project too.
    lab.connect("API", 7).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_connection_takes_the_token_and_leaves_what_was_read() {
    let mut lab = Lab::connected().await;
    let repo = lab.repo(7);
    let kept = stored(&lab, repo);
    let removed = lab.admin.delete(CONNECTION).await;
    assert_eq!((&removed["connected"], &removed["tokenHint"], &removed["username"]), (&json!(false), &json!(null), &json!(null)));
    assert_eq!(lab.one("SELECT count(*) FROM org_secret WHERE name = 'gitlab.token'"), 0);
    lab.gitlab.take_paths();

    lab.poll().await;
    let (status, answer) = lab.admin.send(Method::POST, &format!("/api/m/gitlab/repositories/{repo}/sync"), Some(json!({}))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, NOT_CONNECTED));
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());
    assert_eq!(stored(&lab, repo), kept);
    assert_eq!(lab.code("WEB").await["repos"][0]["openPrs"], 1);

    // Without a token the project can still be disconnected, and then nothing is left of the connection.
    lab.admin.delete(&format!("/api/m/gitlab/repositories/{repo}")).await;
    lab.admin.delete(CONNECTION).await;
    assert_eq!((lab.one("SELECT count(*) FROM gl_connection"), lab.one("SELECT count(*) FROM gl_project")), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_project_takes_its_gitlab_projects_and_leaves_the_connection() {
    let mut lab = Lab::connected().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("API", 8).await;
    lab.admin.delete("/api/projects/WEB?confirm=WEB").await;

    assert_eq!((lab.one("SELECT count(*) FROM gl_project"), lab.one("SELECT count(*) FROM gh_repo WHERE host = 'gitlab'")), (1, 1));
    assert_eq!(lab.one("SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(lab.admin.get(CONNECTION).await["projects"], 1);
    lab.gitlab.take_paths();
    lab.poll().await;
    assert!(lab.gitlab.take_paths().iter().all(|path| path.starts_with("/projects/8")));
}
