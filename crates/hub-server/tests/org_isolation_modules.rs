//! Two companies on one instance: runners and knowledge base links stay in their company
//! (TEAM-60).

mod common;

use axum::http::Method;
use common::{join_org, other_org, test_app, Client};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

/// Organization 1 with project WEB holding WEB-1, and organization 2 with project OTH.
struct Scene {
    app: hub_app::App,
    first: Client,
    second: Client,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut first = Client::new(build_router(app.clone()));
    first.setup(false).await;
    first.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    first.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;
    // No GitHub App installation reaches it here: kept for people's own runners (TEAM-96).
    first.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/shop", "ownRunnersOnly": true })).await;

    let (mut second, _) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;
    second.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;

    Scene { app, first, second }
}

/// A client that sends the person's API token instead of their session.
async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(person.router.clone());
    client.bearer = Some(token);

    client
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array().expect("a list").iter().map(|runner| runner["id"].as_str().unwrap_or("").to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_sees_and_sends_work_only_to_its_own_runners() {
    let Scene { app, mut first, mut second } = scene().await;
    let mut laptop = with_token(&mut first).await;
    let mut cloud = with_token(&mut second).await;

    // A shared runner is handed other people's keys: an owner of organization 2 does not run one,
    // the instance's administrator does, until runners belong to an organization (TEAM-62).
    let beat = json!({ "runnerId": "oth-cloud", "name": "Other cloud", "kinds": ["implement"], "version": "0.1.0", "interactive": false, "shared": true });
    assert_eq!(cloud.refused(Method::POST, "/api/m/agents/runners/heartbeat", Some(beat)).await, axum::http::StatusCode::FORBIDDEN);
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET role = 'admin' WHERE email = 'olga@other.example'", [])?)).unwrap();

    // Organization 2's runner works for anyone there, and lists tests; organization 1 has a laptop.
    cloud
        .post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "oth-cloud", "name": "Other cloud", "kinds": ["implement"], "version": "0.1.0", "interactive": false, "shared": true }))
        .await;
    let idle = cloud
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "oth-cloud", "runnerName": "Other cloud", "interactive": false, "shared": true, "kinds": ["run", "list", "suites"], "version": "0.1.0" }))
        .await;
    assert_eq!(idle, Value::Null);
    laptop.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "web-laptop", "name": "Web laptop", "kinds": ["implement"], "version": "0.1.0" })).await;
    laptop.post("/api/m/e2e/jobs/claim", json!({ "runnerId": "web-laptop", "runnerName": "Web laptop", "pinnedOnly": true, "version": "0.1.0" })).await;

    assert_eq!(ids(&first.get("/api/runners").await), ["web-laptop"]);
    assert_eq!(ids(&second.get("/api/runners").await), ["oth-cloud"]);

    // Naming the other company's runner is naming one that never connected.
    let agent_run = |runner: &str| json!({ "kind": "implement", "onRunner": runner });
    let theirs = first.send(Method::POST, "/api/m/agents/issues/WEB-1/runs", Some(agent_run("oth-cloud"))).await;
    let nowhere = first.send(Method::POST, "/api/m/agents/issues/WEB-1/runs", Some(agent_run("nowhere"))).await;
    assert_eq!(theirs, nowhere);
    assert_eq!(nowhere.0, axum::http::StatusCode::BAD_REQUEST, "{nowhere:?}");

    for kind in ["run", "list"] {
        let job = |runner: &str| json!({ "kind": kind, "onRunner": runner });
        let theirs = first.send(Method::POST, "/api/m/e2e/projects/WEB/jobs", Some(job("oth-cloud"))).await;
        let nowhere = first.send(Method::POST, "/api/m/e2e/projects/WEB/jobs", Some(job("nowhere"))).await;
        assert_eq!(theirs, nowhere, "a {kind} job");
        assert_eq!(nowhere.0, axum::http::StatusCode::BAD_REQUEST, "a {kind} job: {nowhere:?}");
    }

    // Nobody in organization 1 can list WEB's tests, though organization 2's runner could list OTH's.
    assert_eq!(first.get("/api/m/e2e/projects/WEB/catalog").await["runnerReady"], false);
    assert_eq!(second.get("/api/m/e2e/projects/OTH/catalog").await["runnerReady"], true);

    // The laptop's owner joins organization 2 and runs it there too, under the same id: a runner's
    // id is its organization's (TEAM-62), so organization 2 gets a runner of its own and
    // organization 1 keeps the one it had.
    join_org(&app, 2, 1);
    let mut elsewhere = with_token(&mut first).await;
    app.db
        .write(|tx| {
            tx.execute("UPDATE api_token SET org_id = 2 WHERE id = (SELECT max(id) FROM api_token WHERE user_id = 1)", [])?;
            Ok(())
        })
        .expect("a token of organization 2");
    elsewhere.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "web-laptop", "name": "Web laptop", "kinds": ["implement"], "version": "0.1.0" })).await;
    elsewhere.post("/api/m/e2e/jobs/claim", json!({ "runnerId": "web-laptop", "runnerName": "Web laptop", "pinnedOnly": true, "version": "0.1.0" })).await;
    assert_eq!(ids(&first.get("/api/runners").await), ["web-laptop"]);
    let mut moved = ids(&second.get("/api/runners").await);
    moved.sort();
    assert_eq!(moved, ["oth-cloud", "web-laptop"]);
}

fn links_from(app: &hub_app::App, page_id: i64) -> Vec<(String, String)> {
    app.read(|connection| {
        let mut statement = connection.prepare("SELECT to_kind, relation FROM link WHERE from_kind = 'page' AND from_id = ?1 ORDER BY to_kind, relation")?;
        let rows = statement.query_map([page_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;

        Ok(rows)
    })
    .expect("a read")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_does_not_link_to_the_issues_and_pages_of_another_company() {
    let Scene { app, mut first, mut second } = scene().await;

    // Organization 2 writes of WEB-1 and of a page "Plan" in a space ENG before either exists there.
    second.post("/api/m/wiki/spaces", json!({ "key": "NOTE", "name": "Notes" })).await;
    let notes = second.post("/api/m/wiki/spaces/NOTE/pages", json!({ "title": "Ideas", "body": "See WEB-1, [[ENG:Plan]] and [[Plan]]." })).await;
    let notes = notes["page"]["id"].as_i64().or_else(|| notes["id"].as_i64()).expect("a page id");

    // Organization 1 has them: its own page links to both.
    first.post("/api/m/wiki/spaces", json!({ "key": "ENG", "name": "Engineering" })).await;
    first.post("/api/m/wiki/spaces/ENG/pages", json!({ "title": "Plan", "body": "The plan." })).await;
    let index = first.post("/api/m/wiki/spaces/ENG/pages", json!({ "title": "Index", "body": "WEB-1 and [[Plan]]." })).await;
    let index = index["page"]["id"].as_i64().or_else(|| index["id"].as_i64()).expect("a page id");
    assert_eq!(links_from(&app, index), [("issue".to_string(), "mentions".to_string()), ("page".to_string(), "links".to_string())]);

    // Organization 2's page links to nothing, neither after organization 1 made "Plan" nor once saved again.
    assert_eq!(links_from(&app, notes), []);
    let current = second.get(&format!("/api/m/wiki/pages/{notes}")).await;
    let version = current["page"]["version"].as_i64().or_else(|| current["version"].as_i64()).expect("a version");
    second
        .send(Method::PATCH, &format!("/api/m/wiki/pages/{notes}"), Some(json!({ "body": "Again: WEB-1, [[ENG:Plan]] and [[Plan]].", "baseVersion": version })))
        .await;
    assert_eq!(links_from(&app, notes), []);

    // Nor can organization 1 hang a page under organization 2's: it is a page that does not exist.
    let under = |parent: i64| json!({ "title": "Child", "body": "", "parentId": parent });
    let theirs = first.send(Method::POST, "/api/m/wiki/spaces/ENG/pages", Some(under(notes))).await;
    let nowhere = first.send(Method::POST, "/api/m/wiki/spaces/ENG/pages", Some(under(999_999))).await;
    assert_eq!(theirs, nowhere);
    assert_eq!(nowhere.0, axum::http::StatusCode::BAD_REQUEST, "{nowhere:?}");
}

/// What an AI tool answers: whether it is an error, and its text with `key` written as `KEY`,
/// so that an answer about another company's key can be compared with one about no key at all.
async fn tool_answer(machine: &mut Client, name: &str, arguments: Value, key: &str) -> (bool, String) {
    let answer = machine
        .post("/api/m/agents/mcp", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
        .await;
    let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_default().replace(key, "KEY");

    (answer["result"]["isError"] == true, text)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ai_tools_of_one_company_find_nothing_of_the_other_by_its_key() {
    let Scene { mut first, mut second, .. } = scene().await;
    first.post("/api/m/wiki/spaces", json!({ "key": "ENG", "name": "Engineering" })).await;
    let mut machine = with_token(&mut second).await;

    for (name, theirs, nowhere, key, other) in [
        ("get_issue", json!({ "key": "WEB-1" }), json!({ "key": "NONE-1" }), "WEB-1", "NONE-1"),
        ("add_comment", json!({ "key": "WEB-1", "body": "Hi" }), json!({ "key": "NONE-1", "body": "Hi" }), "WEB-1", "NONE-1"),
        (
            "create_issue",
            json!({ "projectKey": "WEB", "summary": "Sneaked in" }),
            json!({ "projectKey": "NONE", "summary": "Sneaked in" }),
            "WEB",
            "NONE",
        ),
        (
            "create_page",
            json!({ "spaceKey": "ENG", "title": "Sneaked in", "body": "" }),
            json!({ "spaceKey": "NONE", "title": "Sneaked in", "body": "" }),
            "ENG",
            "NONE",
        ),
    ] {
        let answer = tool_answer(&mut machine, name, theirs, key).await;
        assert!(answer.0, "{name} reached the other company: {answer:?}");
        assert_eq!(answer, tool_answer(&mut machine, name, nowhere, other).await, "{name} tells that {key} exists");
    }

    let issue = first.get("/api/issues/WEB-1").await;
    assert_eq!(issue["comments"].as_array().map(Vec::len), Some(0), "nobody commented on WEB-1: {issue}");
}
