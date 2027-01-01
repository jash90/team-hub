mod common;
use axum::http::{Method, StatusCode};
use common::{test_app, Client};
use hub_server::build_router;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn planning_is_scoped_and_decisions_are_persistent() {
    let app = test_app(Vec::new());
    let mut c = Client::new(build_router(app.clone()));
    c.setup(false).await;
    let project = c.post("/api/projects", json!({"key":"APP","name":"App"})).await;
    let id = project["id"].clone();
    for summary in ["A", "B"] {
        c.post("/api/issues", json!({"projectKey":"APP","summary":summary})).await;
    }
    let item = "/api/planning/issues/APP-1";
    let view = "/api/planning/issues";
    let plan = format!("/api/planning/projects/{id}");
    assert_eq!(c.refused(Method::POST, view, Some(json!(["APP-1", "NO-2"]))).await, StatusCode::NOT_FOUND);
    assert_eq!(c.refused(Method::POST, item, Some(json!({"kind":"snooze","until":"2000-01-01T00:00:00Z"}))).await, StatusCode::BAD_REQUEST);
    c.post(item, json!({"kind":"snooze","until":"2099-01-01T00:00:00Z"})).await;
    assert_eq!(c.post(view, json!(["APP-1"])).await["rows"][0]["decision"], "snoozed");
    c.post(item, json!({"kind":"duplicate","target":"APP-2"})).await;
    for source in ["mail", "call", "mail"] {
        c.post(item, json!({"kind":"request","customer":"Acme","source":source})).await;
    }
    for kind in ["pause", "pause", "resume"] {
        c.post(item, json!({"kind":kind})).await;
    }
    c.put(&plan, json!({"opens":9,"closes":17,"holidays":["2027-01-01"],"responseMinutes":60,"capacityMinutes":120})).await;
    c.post("/api/issues/APP-1/worklogs", json!({"minutes":30})).await;
    let data = c.post(view, json!(["APP-1"])).await;
    let row = &data["rows"][0];
    assert_eq!(row["decision"], "duplicate");
    assert!(row["resume"].is_null());
    assert_eq!(row["requests"].as_array().unwrap().len(), 2);
    assert_eq!(row["pauses"].as_array().unwrap().len(), 1);
    assert!(row["pauses"][0][1].is_string());
    assert_eq!(row["work"][0]["minutes"], 30);
    assert_eq!(data["plans"][0]["responseMinutes"], 60);
    let initiatives = "/api/planning/initiatives";
    c.post(initiatives, json!({"name":"Launch","projects":[id],"health":"green","summary":"Ready","nextAt":"2099-01-01T00:00:00Z"})).await;
    assert_eq!(c.get(initiatives).await[0]["name"], "Launch");
    for _ in 0..2 {
        hub_app::services::planning::remind(&app, "2099-01-02T00:00:00Z".parse().unwrap()).unwrap();
    }
    assert_eq!(app.read(|db| Ok(db.query_row("SELECT count(*) FROM notification WHERE kind='initiative'", [], |r| r.get::<_, i64>(0))?)).unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn restricted_tasks_are_opt_in_and_never_appear_in_standard_issue_queries() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app));
    admin.setup(false).await;
    let (mut viewer, person) = admin.member("Reader", "reader@example.com").await;
    let project = admin.post("/api/projects", json!({"key":"APP","name":"App"})).await;
    let url = format!("/api/restricted/{}", project["id"]);
    let mut task = json!({"summary":"ConfidentialTitle","description":"ConfidentialBody","state":"todo","readers":[]});
    let id = admin.post(&url, task.clone()).await;
    task["id"] = id.clone();
    assert_eq!(viewer.get(&url).await, json!([]));
    assert_eq!(viewer.refused(Method::POST, &url, Some(task.clone())).await, StatusCode::NOT_FOUND);
    task["readers"] = json!([person]);
    admin.post(&url, task.clone()).await;
    assert_eq!(viewer.get(&url).await[0]["summary"], "ConfidentialTitle");
    assert_eq!(viewer.refused(Method::DELETE, &format!("{url}/{id}"), None).await, StatusCode::NOT_FOUND);
    for path in ["/api/search?q=", "/api/dashboard", "/api/projects/APP/board", "/api/projects/APP/backlog", "/api/activity", "/api/notifications"] {
        assert!(!viewer.get(path).await.to_string().contains("Confidential"), "{path}");
    }
    task["readers"] = json!([]);
    admin.post(&url, task).await;
    assert_eq!(viewer.get(&url).await, json!([]));
    admin.delete(&format!("{url}/{id}")).await;
    assert_eq!(admin.get(&url).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn planning_respects_project_rights_and_the_selected_scope() {
    let app = test_app(Vec::new());
    let mut admin = Client::new(build_router(app));
    admin.setup(false).await;
    let (mut member, _) = admin.member("Reader", "reader@example.com").await;
    let project = admin.post("/api/projects", json!({"key":"APP","name":"App"})).await;
    let url = format!("/api/planning/projects/{}", project["id"]);
    let settings = json!({"opens":9,"closes":17,"holidays":[],"responseMinutes":60});
    assert_eq!(member.refused(Method::PUT, &url, Some(settings)).await, StatusCode::FORBIDDEN);
    for title in ["Start", "Finish"] {
        admin.post("/api/issues", json!({"projectKey":"APP","summary":title})).await;
    }
    admin.post("/api/issues/APP-1/links", json!({"type":"blocks","targetKey":"APP-2"})).await;
    let view = "/api/planning/issues";
    admin.post("/api/issues/APP-1/comments", json!({"body":"Reporter follow-up"})).await;
    let first = admin.post(view, json!(["APP-1"])).await;
    assert_eq!(first["rows"][0]["blocks"], json!([]));
    assert!(first["rows"][0]["response"].is_null());
    member.post("/api/issues/APP-1/comments", json!({"body":"Investigating"})).await;
    let both = admin.post(view, json!(["APP-1", "APP-2"])).await;
    assert!(both["rows"][0]["response"].is_string());
    assert_eq!(both["rows"][0]["blocks"][0], both["rows"][1]["id"]);
    let initiatives = "/api/planning/initiatives";
    admin
        .post(initiatives, json!({"name":"Launch","projects":[project["id"]],"health":"green","summary":"Ready","nextAt":"2099-01-01T00:00:00Z"}))
        .await;
    admin.delete("/api/projects/APP?confirm=APP").await;
    admin.post("/api/projects", json!({"key":"NEW","name":"Replacement"})).await;
    assert_eq!(admin.get(initiatives).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn worklogs_reconcile_with_the_timesheet_and_only_the_author_or_admin_can_remove_them() {
    let mut admin = Client::new(build_router(test_app(Vec::new())));
    admin.setup(false).await;
    admin.post("/api/projects", json!({"key":"APP","name":"App"})).await;
    let (mut author, _) = admin.member("Author", "author@example.com").await;
    let (mut colleague, _) = admin.member("Colleague", "colleague@example.com").await;
    admin.post("/api/issues", json!({"projectKey":"APP","summary":"Verify time"})).await;
    let work = "/api/issues/APP-1/worklogs";
    let view = "/api/planning/issues";
    let start = "2027-01-03T23:30:00Z";
    let entry = author.post(work, json!({"spent":"1h 17m","startedAt":start,"note":"Verification"})).await;
    let url = format!("/api/worklogs/{}", entry["id"]);
    assert_eq!(colleague.refused(Method::DELETE, &url, None).await, StatusCode::FORBIDDEN);
    assert_eq!(author.refused(Method::POST, work, Some(json!({"minutes":0}))).await, StatusCode::BAD_REQUEST);
    let logged = admin.post(view, json!(["APP-1"])).await;
    assert_eq!(logged["rows"][0]["work"], json!([{"minutes":77,"startedAt":start,"userId":entry["userId"]}]));
    assert_eq!(admin.get("/api/issues/APP-1").await["spentMinutes"], 77);
    author.delete(&url).await;
    let replacement = author.post(work, json!({"minutes":30,"startedAt":"2027-01-04"})).await;
    assert_eq!(admin.get("/api/issues/APP-1").await["spentMinutes"], 30);
    admin.delete(&format!("/api/worklogs/{}", replacement["id"])).await;
    assert_eq!(admin.post(view, json!(["APP-1"])).await["rows"][0]["work"], json!([]));
}
