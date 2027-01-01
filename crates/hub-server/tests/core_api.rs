mod common;

use axum::http::{Method, StatusCode};
use common::{keys, test_app, Client};
use hub_server::build_router;
use serde_json::{json, Value};

async fn fresh() -> Client {
    let mut client = Client::new(build_router(test_app(Vec::new())));
    client.setup(false).await;

    client
}

fn id_named(items: &Value, name: &str) -> i64 {
    items.as_array().expect("an array").iter().find(|item| item["name"] == name).unwrap_or_else(|| panic!("no \"{name}\" in {items}"))["id"]
        .as_i64()
        .expect("an id")
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_works_once_and_signs_in() {
    let mut client = Client::new(build_router(test_app(Vec::new())));

    assert_eq!(client.get("/api/bootstrap").await["setupRequired"], true);
    assert_eq!(client.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);

    client.setup(false).await;
    let bootstrap = client.get("/api/bootstrap").await;

    assert_eq!(bootstrap["setupRequired"], false);
    assert_eq!(bootstrap["user"]["role"], "admin");
    assert_eq!(
        client.refused(Method::POST, "/api/setup", Some(json!({ "name": "x", "email": "x@example.com", "password": "12345678" }))).await,
        StatusCode::CONFLICT
    );

    let mut stranger = Client::new(client.router.clone());
    assert_eq!(
        stranger.refused(Method::POST, "/api/login", Some(json!({ "email": "admin@example.com", "password": "wrong password" }))).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_its_csrf_token_cannot_write() {
    let mut client = fresh().await;
    client.csrf = None;

    assert_eq!(client.refused(Method::POST, "/api/projects", Some(json!({ "key": "WEB", "name": "Web" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(client.get("/api/projects").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn issues_are_created_changed_and_remember_their_history() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "web", "name": "Web shop" })).await;

    assert_eq!(project["key"], "WEB");
    assert_eq!(project["statuses"].as_array().unwrap().len(), 4);

    let bug = id_named(&project["types"], "Bug");
    let in_progress = id_named(&project["statuses"], "In Progress");
    let done = id_named(&project["statuses"], "Done");
    let me = client.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();

    let first = client
        .post("/api/issues", json!({ "projectKey": "WEB", "summary": "  Login   fails ", "typeId": bug, "labels": ["auth", "Auth", "safari bug"] }))
        .await;
    let second = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout page" })).await;

    assert_eq!(first["key"], "WEB-1");
    assert_eq!(first["summary"], "Login fails");
    assert_eq!(first["labels"], json!(["auth", "safari-bug"]));
    assert_eq!(first["reporterId"], me);
    assert_eq!(second["key"], "WEB-2");
    assert!(first["rank"].as_str().unwrap() < second["rank"].as_str().unwrap());

    let updated = client
        .patch("/api/issues/web-1", json!({ "statusId": in_progress, "assigneeId": me, "points": 3, "priority": 1, "dueDate": "2026-12-01" }))
        .await;

    assert_eq!(updated["statusId"], in_progress);
    assert_eq!(updated["points"], 3.0);
    assert!(updated["resolvedAt"].is_null());

    let resolved = client.patch("/api/issues/WEB-1", json!({ "statusId": done })).await;
    assert!(resolved["resolvedAt"].is_string());

    let cleared = client.patch("/api/issues/WEB-1", json!({ "assigneeId": null, "statusId": in_progress })).await;
    assert!(cleared["assigneeId"].is_null() && cleared["resolvedAt"].is_null());

    client.post("/api/issues/WEB-1/comments", json!({ "body": "Reproduced on Safari 18" })).await;
    client.post("/api/issues/WEB-1/links", json!({ "type": "blocks", "targetKey": "WEB-2" })).await;
    client.post("/api/issues/WEB-1/worklogs", json!({ "spent": "1h 30m", "note": "debugging" })).await;

    let detail = client.get("/api/issues/WEB-1").await;
    let fields: Vec<&str> = detail["changes"].as_array().unwrap().iter().map(|change| change["field"].as_str().unwrap()).collect();

    assert_eq!(fields, ["status", "priority", "assignee", "points", "due", "status", "status", "assignee", "link"]);
    assert_eq!(detail["changes"][0]["oldValue"], "To Do");
    assert_eq!(detail["changes"][0]["newValue"], "In Progress");
    assert_eq!(detail["comments"][0]["body"], "Reproduced on Safari 18");
    assert_eq!(detail["links"][0]["direction"], "outward");
    assert_eq!(detail["links"][0]["issue"]["key"], "WEB-2");
    assert_eq!(detail["spentMinutes"], 90);
    assert_eq!(detail["commentCount"], 1);
    assert_eq!(client.get("/api/issues/WEB-2").await["links"][0]["direction"], "inward");

    assert_eq!(client.refused(Method::PATCH, "/api/issues/WEB-1", Some(json!({ "summary": "  " }))).await, StatusCode::BAD_REQUEST);
    assert_eq!(client.refused(Method::GET, "/api/issues/WEB-99", None).await, StatusCode::NOT_FOUND);

    client.delete("/api/issues/WEB-2").await;
    assert_eq!(client.get("/api/issues/WEB-1").await["links"], json!([]));

    let third = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Numbers are never reused" })).await;
    assert_eq!(third["key"], "WEB-3");
}

#[tokio::test(flavor = "multi_thread")]
async fn hierarchy_is_epic_then_issue_then_subtask() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let epic = id_named(&project["types"], "Epic");
    let subtask = id_named(&project["types"], "Subtask");

    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout", "typeId": epic })).await;
    let story = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Cart", "parentKey": "WEB-1" })).await;
    let child = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Cart API", "parentKey": "WEB-2" })).await;

    assert_eq!(story["parentKey"], "WEB-1");
    assert_eq!(child["typeId"], subtask, "an issue created under a story is a subtask");

    let refused = [
        json!({ "projectKey": "WEB", "summary": "Orphan", "typeId": subtask }),
        json!({ "projectKey": "WEB", "summary": "Under a subtask", "parentKey": "WEB-3" }),
        json!({ "projectKey": "WEB", "summary": "Nested epic", "typeId": epic, "parentKey": "WEB-1" }),
    ];

    for body in refused {
        assert_eq!(client.refused(Method::POST, "/api/issues", Some(body)).await, StatusCode::BAD_REQUEST);
    }

    assert_eq!(client.refused(Method::PATCH, "/api/issues/WEB-2", Some(json!({ "parentKey": "WEB-2" }))).await, StatusCode::BAD_REQUEST);

    let done = id_named(&project["statuses"], "Done");
    client.patch("/api/issues/WEB-3", json!({ "statusId": done })).await;

    assert_eq!(client.get("/api/issues/WEB-2").await["subtasks"], json!({ "total": 1, "done": 1 }));
    assert_eq!(keys(&client.get("/api/issues/WEB-1").await["children"]), ["WEB-2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sprint_is_planned_run_and_completed() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let done = id_named(&project["statuses"], "Done");
    let in_progress = id_named(&project["statuses"], "In Progress");

    for summary in ["One", "Two", "Three", "Four"] {
        client.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await;
    }

    let sprint = client.post("/api/projects/WEB/sprints", json!({})).await;
    let next = client.post("/api/projects/WEB/sprints", json!({ "name": "Later" })).await;
    let (sprint_id, next_id) = (sprint["id"].as_i64().unwrap(), next["id"].as_i64().unwrap());

    assert_eq!(sprint["name"], "WEB Sprint 1");

    client.post("/api/issues/WEB-3/move", json!({ "sprintId": sprint_id })).await;
    client.post("/api/issues/WEB-1/move", json!({ "sprintId": sprint_id, "afterKey": "WEB-3" })).await;
    client.post("/api/issues/WEB-4/move", json!({ "sprintId": sprint_id, "beforeKey": "WEB-3" })).await;

    let backlog = client.get("/api/projects/WEB/backlog").await;

    assert_eq!(keys(&backlog["sprints"][0]["issues"]), ["WEB-4", "WEB-3", "WEB-1"], "the order follows the drags");
    assert_eq!(keys(&backlog["backlog"]), ["WEB-2"]);
    assert!(client.get("/api/projects/WEB/board").await["sprint"].is_null());

    client.post(&format!("/api/sprints/{sprint_id}/start"), json!({ "startDate": "2026-11-02", "endDate": "2026-11-16" })).await;
    assert_eq!(
        client.refused(Method::POST, &format!("/api/sprints/{next_id}/start"), Some(json!({}))).await,
        StatusCode::CONFLICT,
        "one sprint runs at a time"
    );

    client.post("/api/issues/WEB-4/move", json!({ "statusId": done })).await;
    client.post("/api/issues/WEB-3/move", json!({ "statusId": in_progress })).await;

    let board = client.get("/api/projects/WEB/board").await;
    let columns: Vec<(String, Vec<String>)> = board["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| (column["status"]["name"].as_str().unwrap().to_string(), keys(&column["issues"])))
        .collect();

    assert_eq!(board["sprint"]["state"], "active");
    assert_eq!(columns[0], ("To Do".to_string(), vec!["WEB-1".to_string()]));
    assert_eq!(columns[1].1, ["WEB-3"]);
    assert_eq!(columns[3].1, ["WEB-4"]);

    let completion = client.post(&format!("/api/sprints/{sprint_id}/complete"), json!({ "moveTo": next_id })).await;

    assert_eq!((completion["done"].as_i64(), completion["moved"].as_i64()), (Some(1), Some(2)));
    assert_eq!(client.get("/api/issues/WEB-4").await["sprintId"], sprint_id, "finished work stays in its sprint");
    assert_eq!(client.get("/api/issues/WEB-3").await["sprintId"], next_id);
    assert_eq!(client.refused(Method::DELETE, &format!("/api/sprints/{sprint_id}"), None).await, StatusCode::CONFLICT);
    assert_eq!(
        client.refused(Method::PATCH, "/api/issues/WEB-2", Some(json!({ "sprintId": sprint_id }))).await,
        StatusCode::CONFLICT,
        "a completed sprint takes no new issues"
    );
}

/// As the epic pickers ask for them: by the names of the types, whatever those are.
#[tokio::test(flavor = "multi_thread")]
async fn epics_are_found_by_whatever_their_types_are_called() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let epic = id_named(&project["types"], "Epic");

    for name in ["Epik", "Duży \"epik\" \\ (nowy)"] {
        client.post("/api/projects/WEB/types", json!({ "name": name, "level": "epic" })).await;
    }

    let types = client.get("/api/projects/WEB").await["types"].clone();

    for type_id in [epic, id_named(&types, "Epik"), id_named(&types, "Duży \"epik\" \\ (nowy)")] {
        client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "An epic", "typeId": type_id })).await;
    }

    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "No epic" })).await;

    let query = r#"project = WEB AND type in ("Epic", "Epik", "Duży \"epik\" \\ (nowy)") AND category != done ORDER BY key"#;

    assert_eq!(client.search_keys(query).await, ["WEB-1", "WEB-2", "WEB-3"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_filter_and_order() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    client.post("/api/projects", json!({ "key": "API", "name": "Api" })).await;
    let bug = id_named(&project["types"], "Bug");
    let done = id_named(&project["statuses"], "Done");
    let in_progress = id_named(&project["statuses"], "In Progress");
    let me = client.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    let (_, anna) = client.member("Anna Nowak", "anna@example.com").await;

    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Błąd logowania w Safari", "typeId": bug, "priority": 1, "assigneeId": me, "labels": ["auth"], "points": 2 })).await;
    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Koszyk: żółta wstążka promocji", "priority": 4, "assigneeId": anna, "points": 8, "statusId": in_progress })).await;
    client
        .post("/api/issues", json!({ "projectKey": "WEB", "summary": "Stopka", "statusId": done, "description": "Zawiera link do logowania" }))
        .await;
    client
        .post("/api/issues", json!({ "projectKey": "API", "summary": "Rate limiting", "labels": ["auth", "backend"], "dueDate": "2020-01-01" }))
        .await;
    client.post("/api/issues/WEB-2/comments", json!({ "body": "Wstążka zasłania przycisk zamówienia" })).await;

    let cases: [(&str, &[&str]); 22] = [
        ("project = WEB ORDER BY key", &["WEB-1", "WEB-2", "WEB-3"]),
        ("project = web AND category != done ORDER BY key", &["WEB-1", "WEB-2"]),
        ("status = \"In Progress\"", &["WEB-2"]),
        ("type = Bug OR project = API ORDER BY key", &["API-1", "WEB-1"]),
        ("assignee = currentUser()", &["WEB-1"]),
        ("assignee = \"Anna Nowak\"", &["WEB-2"]),
        ("assignee = anna.nowak", &["WEB-2"]),
        ("assignee is empty ORDER BY key", &["API-1", "WEB-3"]),
        ("assignee != currentUser() ORDER BY key", &["API-1", "WEB-2", "WEB-3"]),
        ("label = auth ORDER BY key", &["API-1", "WEB-1"]),
        ("label in (backend, nothing)", &["API-1"]),
        ("label is empty ORDER BY key", &["WEB-2", "WEB-3"]),
        ("priority >= High", &["WEB-1"]),
        ("priority < Medium", &["WEB-2"]),
        ("points > 3", &["WEB-2"]),
        ("due < now()", &["API-1"]),
        ("created >= -1d AND project = API", &["API-1"]),
        ("text ~ logowania ORDER BY key", &["WEB-1", "WEB-3"]),
        ("summary ~ \"zolta wstazka\"", &["WEB-2"]),
        ("comment ~ zamówienia", &["WEB-2"]),
        ("NOT (project = WEB OR label = backend)", &[]),
        ("key in (WEB-3, api-1) ORDER BY priority DESC, key DESC", &["WEB-3", "API-1"]),
    ];

    for (query, expected) in cases {
        assert_eq!(client.search_keys(query).await, expected, "query: {query}");
    }

    assert_eq!(client.search_keys("logow").await.len(), 2, "plain words search the text");
    assert_eq!(client.search_keys("web-2").await, ["WEB-2"], "a bare key finds the issue");
    assert_eq!(client.search_keys("project = WEB ORDER BY priority DESC").await[0], "WEB-1");

    let bad = client.get("/api/search?q=status%20%3D%20Nope").await;
    assert_eq!(bad["error"]["message"], "There is no status called \"Nope\"");

    let malformed = client.get("/api/search?q=status%20%3D").await;
    assert_eq!(malformed["error"]["position"], 8);
    assert_eq!(client.get("/api/search?q=nonsense%20%3D%201").await["error"]["message"], "Unknown field \"nonsense\"");
}

/// Digits without quotes are a number where numbers are compared, and a name as it was typed
/// everywhere else: `1.10` and `1.1` are two versions.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_made_of_digits_is_found_as_it_was_typed() {
    let mut client = fresh().await;
    client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;

    for (name, points) in [("1.1", 1.1), ("1.10", 7.0), ("2.0", 2.0), ("007", 3.0)] {
        let version = client.post("/api/projects/WEB/versions", json!({ "name": name })).await["id"].clone();
        let issue = json!({ "projectKey": "WEB", "summary": "An issue", "versionId": version, "labels": [name], "points": points, "priority": 2 });
        client.post("/api/issues", issue).await;
    }

    for (query, found) in [
        ("version = 1.1", "WEB-1"),
        ("version = 1.10", "WEB-2"),
        ("version = 2.0", "WEB-3"),
        ("version = 007", "WEB-4"),
        ("label = 1.1", "WEB-1"),
        ("label = 1.10", "WEB-2"),
        ("label in (2.0, nothing)", "WEB-3"),
        ("label = 007", "WEB-4"),
        // Numbers are compared as numbers, however they are written.
        ("points = 1.10", "WEB-1"),
        ("points = 7", "WEB-2"),
        ("points = 2", "WEB-3"),
        ("priority = 2.0 AND points = 3.0", "WEB-4"),
    ] {
        assert_eq!(client.search_keys(query).await, [found], "{query}");
    }

    for (query, why) in [
        ("version = 2", "There is no version called \"2\""),
        ("key = 7", "\"7\" is not an issue key"),
        ("priority = 2.5", "Priority is one of: Highest, High, Medium, Low, Lowest"),
        ("priority = 6", "Priority is one of: Highest, High, Medium, Low, Lowest"),
    ] {
        let answer = client.get(&format!("/api/search?q={}", query.replace(' ', "%20").replace('=', "%3D"))).await;
        assert_eq!(answer["error"]["message"], why, "{query}");
    }

    // A sprint is also found by its id.
    let sprint = client.post("/api/projects/WEB/sprints", json!({ "name": "1.10" })).await["id"].clone();
    client.post("/api/projects/WEB/sprints", json!({ "name": "1.1" })).await;
    client.post("/api/issues/WEB-3/move", json!({ "sprintId": sprint })).await;
    assert_eq!(client.search_keys("sprint = 1.10").await, ["WEB-3"]);
    assert_eq!(client.search_keys("sprint = 1.1").await, Vec::<String>::new());
    assert_eq!(client.search_keys(&format!("sprint = {sprint}")).await, ["WEB-3"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn private_projects_and_viewers() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let (mut piotr, _) = admin.member("Piotr Zieliński", "piotr@example.com").await;

    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    admin.post("/api/projects", json!({ "key": "PUB", "name": "Public" })).await;
    admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Hidden plan" })).await;
    admin.post("/api/issues", json!({ "projectKey": "PUB", "summary": "Open plan" })).await;
    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": "viewer" })).await;

    assert_eq!(keys(&anna.get("/api/projects").await), ["PUB", "SEC"]);
    assert_eq!(keys(&piotr.get("/api/projects").await), ["PUB"]);
    assert_eq!(piotr.refused(Method::GET, "/api/issues/SEC-1", None).await, StatusCode::NOT_FOUND);
    assert_eq!(piotr.refused(Method::GET, "/api/projects/SEC/board", None).await, StatusCode::NOT_FOUND);
    assert_eq!(piotr.search_keys("plan").await, ["PUB-1"]);
    assert_eq!(anna.search_keys("plan").await.len(), 2);

    assert_eq!(anna.get("/api/issues/SEC-1").await["summary"], "Hidden plan");
    assert_eq!(anna.refused(Method::PATCH, "/api/issues/SEC-1", Some(json!({ "summary": "Mine now" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(anna.refused(Method::POST, "/api/issues", Some(json!({ "projectKey": "SEC", "summary": "New" }))).await, StatusCode::FORBIDDEN);

    piotr.patch("/api/issues/PUB-1", json!({ "summary": "Anyone signed in works in an open project" })).await;
    assert_eq!(piotr.refused(Method::PATCH, "/api/projects/PUB", Some(json!({ "name": "Taken over" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(piotr.refused(Method::POST, "/api/users", Some(json!({ "name": "X", "email": "x@example.com" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(piotr.refused(Method::PUT, "/api/admin/modules/github", Some(json!({ "enabled": false }))).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strict_workflow_allows_only_listed_moves() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let todo = id_named(&project["statuses"], "To Do");
    let in_progress = id_named(&project["statuses"], "In Progress");
    let done = id_named(&project["statuses"], "Done");

    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Careful" })).await;
    client
        .put(
            "/api/projects/WEB/transitions",
            json!([{ "fromStatusId": todo, "toStatusId": in_progress }, { "fromStatusId": in_progress, "toStatusId": done }, { "toStatusId": todo, "name": "Reopen" }]),
        )
        .await;
    client.patch("/api/projects/WEB", json!({ "strictWorkflow": true })).await;

    assert_eq!(client.refused(Method::PATCH, "/api/issues/WEB-1", Some(json!({ "statusId": done }))).await, StatusCode::CONFLICT);
    client.patch("/api/issues/WEB-1", json!({ "statusId": in_progress })).await;
    client.patch("/api/issues/WEB-1", json!({ "statusId": done })).await;
    client.patch("/api/issues/WEB-1", json!({ "statusId": todo })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn statuses_can_be_added_reordered_and_removed() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let todo = id_named(&project["statuses"], "To Do");

    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Waiting" })).await;
    let project = client.post("/api/projects/WEB/statuses", json!({ "name": "QA", "category": "in_progress", "position": 3, "wipLimit": 2 })).await;
    let names: Vec<&str> = project["statuses"].as_array().unwrap().iter().map(|status| status["name"].as_str().unwrap()).collect();
    let qa = id_named(&project["statuses"], "QA");

    assert_eq!(names, ["To Do", "In Progress", "In Review", "QA", "Done"]);
    assert_eq!(client.refused(Method::DELETE, &format!("/api/projects/WEB/statuses/{todo}"), None).await, StatusCode::CONFLICT);

    client.delete(&format!("/api/projects/WEB/statuses/{todo}?moveTo={qa}")).await;
    assert_eq!(client.get("/api/issues/WEB-1").await["statusId"], qa);
}

#[tokio::test(flavor = "multi_thread")]
async fn people_hear_about_what_concerns_them() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let project = admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let done = id_named(&project["statuses"], "Done");

    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Pay by card", "assigneeId": anna_id })).await;
    admin.post("/api/issues/WEB-1/comments", json!({ "body": "Please check the sandbox keys" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Other" })).await;
    admin.post("/api/issues/WEB-2/comments", json!({ "body": "@anna.nowak can you look?" })).await;

    let kinds: Vec<String> =
        anna.get("/api/notifications").await.as_array().unwrap().iter().map(|item| item["kind"].as_str().unwrap().to_string()).collect();

    assert_eq!(kinds, ["mention", "comment", "assigned"]);
    assert_eq!(anna.get("/api/bootstrap").await["unreadNotifications"], 3);
    assert_eq!(anna.get("/api/notifications/unread").await, 3);
    assert_eq!(admin.get("/api/notifications").await, json!([]), "nobody is told about their own actions");

    anna.patch("/api/issues/WEB-1", json!({ "statusId": done })).await;
    assert_eq!(admin.get("/api/notifications").await[0]["kind"], "status");

    anna.post("/api/notifications/read", json!({})).await;
    assert_eq!(anna.get("/api/bootstrap").await["unreadNotifications"], 0);
    assert_eq!(anna.get("/api/notifications/unread").await, 0);

    let dashboard = anna.get("/api/dashboard").await;
    assert_eq!(keys(&dashboard["recentlyDone"]), ["WEB-1"]);
    assert_eq!(keys(&dashboard["watching"]), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_a_private_issue_shows_only_to_those_who_see_it() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let (mut piotr, _) = admin.member("Piotr Zieliński", "piotr@example.com").await;

    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    admin.post("/api/projects", json!({ "key": "PUB", "name": "Public" })).await;
    admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Acquire the competitor" })).await;
    admin.post("/api/issues", json!({ "projectKey": "PUB", "summary": "Open plan" })).await;
    admin.post("/api/issues", json!({ "projectKey": "PUB", "summary": "Another open plan" })).await;
    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": "viewer" })).await;
    admin.post("/api/issues/PUB-1/links", json!({ "type": "blocks", "targetKey": "SEC-1" })).await;
    admin.post("/api/issues/PUB-1/links", json!({ "type": "relates", "targetKey": "PUB-2" })).await;

    let linked = |issue: &Value| -> Vec<String> {
        issue["links"].as_array().unwrap().iter().map(|link| link["issue"]["key"].as_str().unwrap().to_string()).collect()
    };

    assert_eq!(linked(&admin.get("/api/issues/PUB-1").await), ["SEC-1", "PUB-2"]);
    assert_eq!(linked(&anna.get("/api/issues/PUB-1").await), ["SEC-1", "PUB-2"]);
    let seen = piotr.get("/api/issues/PUB-1").await;
    assert_eq!(linked(&seen), ["PUB-2"]);
    assert!(!seen["links"].to_string().contains("competitor"), "{seen}");

    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": null })).await;
    assert_eq!(linked(&anna.get("/api/issues/PUB-1").await), ["PUB-2"], "once she is let go");
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_hears_about_a_private_project_they_are_not_in() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let (mut piotr, piotr_id) = admin.member("Piotr Zieliński", "piotr@example.com").await;

    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    admin.post("/api/issues", json!({ "projectKey": "SEC", "summary": "Acquire the competitor" })).await;
    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": "member" })).await;
    anna.put("/api/issues/SEC-1/watch", json!({ "watching": true })).await;

    // A name mentioned from inside, or a person assigned, hears nothing while outside.
    admin.post("/api/issues/SEC-1/comments", json!({ "body": "@piotr.zielinski would know the price" })).await;
    admin.patch("/api/issues/SEC-1", json!({ "assigneeId": piotr_id })).await;
    assert_eq!(piotr.get("/api/notifications").await, json!([]));
    assert_eq!(piotr.get("/api/bootstrap").await["unreadNotifications"], 0);
    assert_eq!(piotr.get("/api/notifications/unread").await, 0);

    assert_eq!(anna.get("/api/notifications").await.as_array().unwrap().len(), 1);
    assert_eq!(anna.get("/api/bootstrap").await["unreadNotifications"], 1);
    assert_eq!(anna.get("/api/notifications/unread").await, 1);

    // Let go, she keeps nothing of what she was told, and hears nothing new.
    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": null })).await;
    assert_eq!(anna.get("/api/notifications").await, json!([]));
    assert_eq!(anna.get("/api/bootstrap").await["unreadNotifications"], 0);
    assert_eq!(anna.get("/api/notifications/unread").await, 0);
    admin.post("/api/issues/SEC-1/comments", json!({ "body": "The board said yes" })).await;

    // Taken back in, each sees only what was sent while they could see the project: nothing was
    // written for them while they were outside.
    admin.put(&format!("/api/projects/SEC/members/{anna_id}"), json!({ "role": "member" })).await;
    admin.put(&format!("/api/projects/SEC/members/{piotr_id}"), json!({ "role": "member" })).await;
    assert_eq!(anna.get("/api/notifications").await.as_array().unwrap().len(), 1);
    assert_eq!(piotr.get("/api/notifications").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_project_leaves_my_work_and_the_activity() {
    let mut admin = fresh().await;
    let me = admin.get("/api/bootstrap").await["user"]["id"].clone();

    for key in ["WEB", "OLD"] {
        let project = admin.post("/api/projects", json!({ "key": key, "name": key })).await;
        let sprint = admin.post(&format!("/api/projects/{key}/sprints"), json!({ "name": format!("{key} 1") })).await;
        let done = id_named(&project["statuses"], "Done");

        admin.post("/api/issues", json!({ "projectKey": key, "summary": "Mine", "assigneeId": me, "sprintId": sprint["id"] })).await;
        admin.post("/api/issues", json!({ "projectKey": key, "summary": "Reported" })).await;
        admin.post("/api/issues", json!({ "projectKey": key, "summary": "Done", "assigneeId": me })).await;
        admin.patch(&format!("/api/issues/{key}-3"), json!({ "statusId": done })).await;
        admin.post(&format!("/api/sprints/{}/start", sprint["id"]), json!({})).await;
    }

    let shown = |dashboard: &Value| {
        let mut all = keys(&dashboard["assigned"]);
        all.extend(keys(&dashboard["reported"]));
        all.extend(keys(&dashboard["recentlyDone"]));
        all.sort();
        (all, dashboard["activeSprints"].as_array().unwrap().len())
    };
    let projects = |items: &Value| {
        let mut seen: Vec<String> = items.as_array().unwrap().iter().map(|item| item["projectKey"].as_str().unwrap().to_string()).collect();
        seen.sort();
        seen.dedup();
        seen
    };
    let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();

    let before = shown(&admin.get("/api/dashboard").await);
    assert_eq!(before, (names(&["OLD-1", "OLD-2", "OLD-3", "WEB-1", "WEB-2", "WEB-3"]), 2));

    admin.patch("/api/projects/OLD", json!({ "archived": true })).await;

    assert_eq!(shown(&admin.get("/api/dashboard").await), (names(&["WEB-1", "WEB-2", "WEB-3"]), 1));
    assert_eq!(projects(&admin.get("/api/activity?limit=200").await), ["WEB"]);
    assert_eq!(projects(&admin.get("/api/activity?project=OLD").await), ["OLD"], "it can be read as before");
    assert_eq!(admin.get("/api/issues/OLD-1").await["summary"], "Mine");

    admin.patch("/api/projects/OLD", json!({ "archived": false })).await;
    assert_eq!(shown(&admin.get("/api/dashboard").await), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn api_tokens_work_without_a_session() {
    let mut client = fresh().await;
    let token = client.post("/api/me/tokens", json!({ "name": "ci" })).await["token"].as_str().unwrap().to_string();
    let mut machine = Client::new(client.router.clone());

    machine.bearer = Some(token.clone());
    machine.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;

    let tokens = client.get("/api/me/tokens").await;
    assert_eq!(tokens[0]["hint"], format!("…{}", &token[token.len() - 4..]));
    assert!(!tokens.to_string().contains(&token), "the token itself is never returned again");

    client.delete(&format!("/api/me/tokens/{}", tokens[0]["id"])).await;
    assert_eq!(machine.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_instance_has_weeks_of_history() {
    let mut client = Client::new(build_router(test_app(Vec::new())));
    client.setup(true).await;

    assert_eq!(keys(&client.get("/api/projects").await), ["API", "WEB"]);

    let board = client.get("/api/projects/WEB/board").await;
    let on_board: usize = board["columns"].as_array().unwrap().iter().map(|column| column["issues"].as_array().unwrap().len()).sum();

    assert_eq!(board["sprint"]["name"], "WEB Sprint 2");
    assert_eq!(on_board, 12, "nine sprint issues and three subtasks");

    let backlog = client.get("/api/projects/WEB/backlog").await;
    assert_eq!(backlog["sprints"].as_array().unwrap().len(), 2);
    assert_eq!(backlog["backlog"].as_array().unwrap().len(), 6);

    assert_eq!(client.search_keys("project = WEB AND sprint = \"WEB Sprint 1\" AND category = done").await.len(), 5);
    assert_eq!(client.search_keys("project = WEB AND sprint in openSprints() AND assignee = currentUser() ORDER BY key").await, ["WEB-12", "WEB-14"]);

    let project = client.get("/api/projects/WEB").await;
    assert_eq!(project["versions"][2]["released"], true);
    assert_eq!(project["versions"][2]["counts"]["done"], 5);

    let kanban = client.get("/api/projects/API/board").await;
    assert_eq!(kanban["mode"], "kanban");
    assert!(kanban["sprint"].is_null());
    assert_eq!(keys(&client.get("/api/projects/API/backlog").await["backlog"]), ["API-6", "API-7"]);

    let dashboard = client.get("/api/dashboard").await;
    assert!(keys(&dashboard["assigned"]).contains(&"WEB-12".to_string()));
    assert_eq!(dashboard["activeSprints"][0]["sprint"]["name"], "WEB Sprint 2");
    assert!(client.get("/api/activity?limit=5").await.as_array().unwrap().len() == 5);
    assert_eq!(client.get("/api/quick?q=blik").await[0]["id"], "WEB-10");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kanban_board_with_a_backlog_shows_only_what_was_put_on_it() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let doing = id_named(&project["statuses"], "In Progress");
    let done = id_named(&project["statuses"], "Done");
    let subtask = id_named(&project["types"], "Subtask");
    let ready = id_named(&project["statuses"], "To Do");
    let on_board =
        |board: &Value| -> Vec<String> { board["columns"].as_array().unwrap().iter().flat_map(|column| keys(&column["issues"])).collect() };

    for (summary, status) in [("Waiting", ready), ("Started", doing), ("Finished", done)] {
        client.post("/api/issues", json!({ "projectKey": "OPS", "summary": summary, "statusId": status })).await;
    }

    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Part", "statusId": ready, "typeId": subtask, "parentKey": "OPS-1" })).await;

    // Without it nothing is split, and nothing can be moved.
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await).len(), 4);
    assert!(client.get("/api/projects/OPS/backlog").await["board"].is_null());
    assert_eq!(client.refused(Method::POST, "/api/issues/OPS-1/move", Some(json!({ "onBoard": true }))).await, StatusCode::BAD_REQUEST);

    // Switched on, the board keeps what was begun.
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    assert_eq!(client.get("/api/projects/OPS").await["kanbanBacklog"], true);
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-2", "OPS-3"]);

    let backlog = client.get("/api/projects/OPS/backlog").await;

    assert_eq!(keys(&backlog["board"]), ["OPS-2", "OPS-3"]);
    assert_eq!(keys(&backlog["backlog"]), ["OPS-1"]);

    // A subtask goes where its parent goes, and nowhere else.
    assert_eq!(client.refused(Method::POST, "/api/issues/OPS-4/move", Some(json!({ "onBoard": true }))).await, StatusCode::BAD_REQUEST);
    client.post("/api/issues/OPS-1/move", json!({ "onBoard": true })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-1", "OPS-4", "OPS-2", "OPS-3"]);
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["backlog"]), Vec::<String>::new());

    // Its status does not bring an issue back to the board.
    client.post("/api/issues/OPS-2/move", json!({ "onBoard": false })).await;
    client.patch("/api/issues/OPS-2", json!({ "statusId": ready })).await;
    client.patch("/api/issues/OPS-2", json!({ "statusId": doing })).await;
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["backlog"]), ["OPS-2"]);

    // What was put there before stays so when it is switched off and on.
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": false })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await).len(), 4);
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["backlog"]), ["OPS-2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_in_a_status_off_the_board_gets_one_on_it_when_it_is_put_there() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let on_board =
        |board: &Value| -> Vec<String> { board["columns"].as_array().unwrap().iter().flat_map(|column| keys(&column["issues"])).collect() };

    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "As created" })).await;

    let waiting = client.get("/api/issues/OPS-1").await["statusId"].clone();

    assert_eq!(waiting, id_named(&project["statuses"], "Backlog"));
    client.post("/api/issues/OPS-1/move", json!({ "onBoard": true })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-1"]);
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["board"]), ["OPS-1"]);
    assert_eq!(client.get("/api/issues/OPS-1").await["statusId"], id_named(&project["statuses"], "To Do"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtask_whose_parent_is_gone_stays_on_the_board() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let ready = id_named(&project["statuses"], "To Do");
    let subtask = id_named(&project["types"], "Subtask");
    let on_board =
        |board: &Value| -> Vec<String> { board["columns"].as_array().unwrap().iter().flat_map(|column| keys(&column["issues"])).collect() };

    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Whole", "statusId": ready })).await;
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Part", "statusId": ready, "typeId": subtask, "parentKey": "OPS-1" })).await;
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    client.post("/api/issues/OPS-1/move", json!({ "onBoard": true })).await;
    client.delete("/api/issues/OPS-1").await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_issues_of_a_released_version_leave_the_kanban_board() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let doing = id_named(&project["statuses"], "In Progress");
    let done = id_named(&project["statuses"], "Done");
    let subtask = id_named(&project["types"], "Subtask");
    let version = client.post("/api/projects/OPS/versions", json!({ "name": "1.0" })).await["id"].clone();
    let on_board =
        |board: &Value| -> Vec<String> { board["columns"].as_array().unwrap().iter().flat_map(|column| keys(&column["issues"])).collect() };

    for (summary, status, version) in [("Shipped", done, version.clone()), ("Unfinished", doing, version.clone()), ("No version", done, Value::Null)] {
        client.post("/api/issues", json!({ "projectKey": "OPS", "summary": summary, "statusId": status, "versionId": version })).await;
    }

    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Part", "statusId": done, "typeId": subtask, "parentKey": "OPS-1" })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-2", "OPS-1", "OPS-3", "OPS-4"]);

    // Released, the finished issues go, and a subtask with them; what is left to do stays.
    client.post(&format!("/api/versions/{version}/release"), json!({ "released": true })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-2", "OPS-3"]);

    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    client.post("/api/issues/OPS-1/move", json!({ "onBoard": true })).await;
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["board"]), ["OPS-2", "OPS-3"]);

    // Taken back, they return.
    client.post(&format!("/api/versions/{version}/release"), json!({ "released": false })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-2", "OPS-1", "OPS-3", "OPS-4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_the_kanban_backlog_on_places_what_was_begun_once() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let ready = id_named(&project["statuses"], "To Do");
    let doing = id_named(&project["statuses"], "In Progress");
    let subtask = id_named(&project["types"], "Subtask");
    let on_board =
        |board: &Value| -> Vec<String> { board["columns"].as_array().unwrap().iter().flat_map(|column| keys(&column["issues"])).collect() };

    // Begun in one of its parts.
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Whole", "statusId": ready })).await;
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Part", "statusId": doing, "typeId": subtask, "parentKey": "OPS-1" })).await;
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), ["OPS-1", "OPS-2"]);

    // Said once more, it is not switched on once more.
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Begun", "statusId": doing })).await;
    client.post("/api/issues/OPS-1/move", json!({ "onBoard": false })).await;
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    assert_eq!(on_board(&client.get("/api/projects/OPS/board").await), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_your_own_password_needs_the_current_one() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let path = format!("/api/users/{anna_id}");
    let mut elsewhere = Client::new(admin.router.clone());
    elsewhere.post("/api/login", json!({ "email": "anna@example.com", "password": "long enough" })).await;

    assert_eq!(anna.refused(Method::PATCH, &path, Some(json!({ "password": "a new password" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(
        anna.refused(Method::PATCH, &path, Some(json!({ "password": "a new password", "currentPassword": "not this one" }))).await,
        StatusCode::FORBIDDEN
    );
    anna.patch(&path, json!({ "password": "a new password", "currentPassword": "long enough" })).await;
    assert_eq!(anna.refused(Method::PATCH, &path, Some(json!({ "role": "admin" }))).await, StatusCode::FORBIDDEN);

    anna.get("/api/projects").await;
    assert_eq!(elsewhere.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED, "a new password ends the other sessions");

    let mut again = Client::new(admin.router.clone());
    again.post("/api/login", json!({ "email": "anna@example.com", "password": "a new password" })).await;

    admin.patch(&path, json!({ "active": false })).await;
    assert_eq!(again.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED, "deactivating ends their sessions");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_and_a_password_are_changed_by_their_owner_alone() {
    let mut admin = fresh().await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    let path = format!("/api/users/{anna_id}");

    // Whoever could do this for somebody else could sign in as them.
    assert_eq!(admin.refused(Method::PATCH, &path, Some(json!({ "password": "reset by admin" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(admin.refused(Method::PATCH, &path, Some(json!({ "email": "mine@example.com" }))).await, StatusCode::FORBIDDEN);
    // The name is the account's too, the same in every organization (TEAM-62): only the person
    // changes it. What a form sends back unchanged is no change.
    assert_eq!(admin.refused(Method::PATCH, &path, Some(json!({ "name": "Anna Nowak-Kowalska" }))).await, StatusCode::FORBIDDEN);
    let unchanged = admin.patch(&path, json!({ "name": " Anna  Nowak ", "email": "ANNA@example.com" })).await;
    assert_eq!((unchanged["name"].as_str(), unchanged["email"].as_str()), (Some("Anna Nowak"), Some("anna@example.com")));

    let mut admin_login = Client::new(admin.router.clone());
    let refused = admin_login.refused(Method::POST, "/api/login", Some(json!({ "email": "anna@example.com", "password": "reset by admin" }))).await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED, "the password the administrator typed was not set");

    // Their own address needs their password, like a new password does.
    assert_eq!(anna.refused(Method::PATCH, &path, Some(json!({ "email": "anna@nowak.example" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(
        anna.refused(Method::PATCH, &path, Some(json!({ "email": "anna@nowak.example", "currentPassword": "not this one" }))).await,
        StatusCode::FORBIDDEN
    );
    anna.patch(&path, json!({ "name": "Anna", "email": "anna@example.com" })).await;
    let mut elsewhere = Client::new(admin.router.clone());
    elsewhere.post("/api/login", json!({ "email": "anna@example.com", "password": "long enough" })).await;
    let moved = anna.patch(&path, json!({ "email": "anna@nowak.example", "currentPassword": "long enough" })).await;
    assert_eq!(moved["email"], "anna@nowak.example");
    anna.get("/api/projects").await;
    assert_eq!(elsewhere.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED, "a new address ends the other sessions");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_with_a_setup_token_gives_its_first_account_only_to_whoever_knows_it() {
    let app = test_app(Vec::new());
    let mut config = app.config.clone();
    config.setup_token = Some("only-the-owner-knows".to_string());

    let mut client = Client::new(build_router(hub_app::App::new(config, Vec::new()).expect("the application starts")));
    let account = |token: Option<&str>| {
        let mut body = json!({ "name": "Bartek Admin", "email": "admin@example.com", "password": "correct horse" });

        if let Some(token) = token {
            body["setupToken"] = json!(token);
        }

        body
    };

    assert_eq!(client.get("/api/bootstrap").await["setupTokenRequired"], true);
    assert_eq!(client.refused(Method::POST, "/api/setup", Some(account(None))).await, StatusCode::FORBIDDEN);
    assert_eq!(client.refused(Method::POST, "/api/setup", Some(account(Some("a guess")))).await, StatusCode::FORBIDDEN);
    assert_eq!(client.get("/api/bootstrap").await["setupRequired"], true, "nobody got in");

    client.post("/api/setup", account(Some("only-the-owner-knows"))).await;

    let bootstrap = client.get("/api/bootstrap").await;
    assert_eq!((&bootstrap["setupRequired"], &bootstrap["setupTokenRequired"]), (&json!(false), &json!(false)));
    assert_eq!(bootstrap["user"]["role"], "admin");
}

/// The name goes with everything else in the request: one that will not do keeps nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn the_setup_names_the_first_organization() {
    let app = test_app(Vec::new());
    let mut client = Client::new(build_router(app.clone()));
    let request = |organization: &str| {
        let mut request = json!({ "name": "Bartek Admin", "email": "admin@example.com", "password": "correct horse", "demo": true });
        request["organization"] = json!(organization);
        request["openToOthers"] = json!(true);

        request
    };
    let count = |sql: &str| app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, i64>(0))?)).unwrap();

    for refused in ["", "   ", &"x".repeat(81)] {
        assert_eq!(client.refused(Method::POST, "/api/setup", Some(request(refused))).await, StatusCode::BAD_REQUEST, "{refused:?}");
        assert_eq!(client.get("/api/bootstrap").await["setupRequired"], true);
    }
    assert_eq!(count("SELECT count(*) FROM setting WHERE key = 'limits:registration'"), 0);

    client.post("/api/setup", request("  Pracownia Łąkowa  ")).await;

    let bootstrap = client.get("/api/bootstrap").await;
    assert_eq!(bootstrap["org"], json!({ "id": 1, "name": "Pracownia Łąkowa" }));
    assert!(!bootstrap["projects"].as_array().unwrap().is_empty(), "the example data is in it");
    assert_eq!(count("SELECT count(*) FROM org_audit WHERE kind = 'org.renamed'"), 0, "its first name is no change of name");
}

#[tokio::test(flavor = "multi_thread")]
async fn selected_issues_change_labels_and_components_together_and_move_or_go_each_on_their_own() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "OPS", "name": "Operations", "boardMode": "kanban" })).await;
    let epic = id_named(&project["types"], "Epic");
    client.patch("/api/projects/OPS", json!({ "kanbanBacklog": true })).await;
    let api = client.post("/api/projects/OPS/components", json!({ "name": "API" })).await["id"].clone();
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "One", "labels": ["api", "Urgent"] })).await;
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Two", "labels": ["api"] })).await;
    client.post("/api/issues", json!({ "projectKey": "OPS", "summary": "Theme", "typeId": epic })).await;

    client
        .post(
            "/api/issues/bulk",
            json!({ "keys": ["OPS-1", "OPS-2"], "addLabels": ["ui", "API"], "removeLabels": ["urgent"], "addComponentIds": [api] }),
        )
        .await;
    for key in ["OPS-1", "OPS-2"] {
        let issue = client.get(&format!("/api/issues/{key}")).await;
        assert_eq!(issue["labels"], json!(["api", "ui"]), "{key}: added once, whatever the case, and the other taken away");
        assert_eq!(issue["componentIds"], json!([api]));
    }
    client.post("/api/issues/bulk", json!({ "keys": ["OPS-2"], "removeComponentIds": [api] })).await;
    assert_eq!(client.get("/api/issues/OPS-2").await["componentIds"], json!([]));

    let moved = client.post("/api/issues/bulk-each", json!({ "keys": ["OPS-1", "OPS-3"], "action": "board" })).await;
    assert_eq!(moved["results"][0], json!({ "key": "OPS-1", "error": null }));
    assert!(moved["results"][1]["error"].as_str().is_some_and(|error| error.contains("no epic")), "{moved}");
    assert_eq!(keys(&client.get("/api/projects/OPS/backlog").await["board"]), ["OPS-1"], "the epic stayed, the other moved");

    let gone = client.post("/api/issues/bulk-each", json!({ "keys": ["OPS-2", "OPS-99"], "action": "delete" })).await;
    assert_eq!(gone["results"][0]["error"], json!(null));
    assert!(gone["results"][1]["error"].is_string());
    assert_eq!(client.refused(Method::GET, "/api/issues/OPS-2", None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn sprint_dates_are_checked_together_and_default_to_two_weeks_from_the_planned_start() {
    let mut client = fresh().await;
    client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let path = "/api/projects/WEB/sprints";
    let reversed = json!({ "startDate": "2028-03-01", "endDate": "2028-02-29" });
    assert_eq!(client.refused(Method::POST, path, Some(reversed)).await, StatusCode::BAD_REQUEST);

    let sprint = client.post(path, json!({ "startDate": "2028-02-20", "endDate": "2028-02-20" })).await;
    let url = format!("/api/sprints/{}", sprint["id"]);
    for change in [json!({ "startDate": "2028-02-21" }), json!({ "endDate": "2028-02-19" })] {
        assert_eq!(client.refused(Method::PATCH, &url, Some(change)).await, StatusCode::BAD_REQUEST);
    }

    let cleared = client.patch(&url, json!({ "endDate": "" })).await;
    assert_eq!(cleared["startDate"], "2028-02-20");
    assert!(cleared["endDate"].is_null());
    let active = client.post(&format!("{url}/start"), json!({})).await;
    assert_eq!(active["endDate"], "2028-03-05");
}

#[tokio::test(flavor = "multi_thread")]
async fn status_and_sprint_changes_commit_with_the_subtask_or_roll_back_together() {
    let mut client = fresh().await;
    let project = client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    let done = id_named(&project["statuses"], "Done");
    let sprint = client.post("/api/projects/WEB/sprints", json!({})).await;
    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Parent" })).await;
    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Part", "parentKey": "WEB-1" })).await;
    let parent = "/api/issues/WEB-1";
    let child = "/api/issues/WEB-2";
    let before = client.get(parent).await;
    let part = client.get(child).await;

    let invalid = json!({ "statusId": done, "sprintId": sprint["id"], "dueDate": "2027-02-29" });
    assert_eq!(client.refused(Method::PATCH, parent, Some(invalid)).await, StatusCode::BAD_REQUEST);
    for (path, original) in [(parent, &before), (child, &part)] {
        let issue = client.get(path).await;
        for field in ["statusId", "resolvedAt", "sprintId", "changes"] {
            assert_eq!(issue[field], original[field], "{path} {field}");
        }
    }

    client.patch(parent, json!({ "statusId": done, "sprintId": sprint["id"] })).await;
    let updated = client.get(parent).await;
    assert_eq!(updated["statusId"], done);
    assert!(updated["resolvedAt"].is_string());
    let moved = client.get(child).await;
    assert_eq!(moved["statusId"], part["statusId"]);
    for issue in [&updated, &moved] {
        assert_eq!(issue["sprintId"], sprint["id"]);
        assert_eq!(issue["changes"].as_array().unwrap().iter().filter(|change| change["field"] == "sprint").count(), 1);
    }
}
