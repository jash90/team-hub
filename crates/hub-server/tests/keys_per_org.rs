//! Two companies on one instance, each with a project WEB, an issue WEB-1 and a space WEB
//! (TEAM-61): every way in, from the web, the AI tools, the knowledge base, GitHub, end-to-end
//! tests and queries, finds the caller's own.

mod common;

use common::{other_org, test_app, Client};
use hub_app::{Actor, App};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

struct Company {
    client: Client,
    org_id: i64,
    /// WEB-1's id.
    issue: i64,
}

/// Organization 1 and organization 2, each with WEB, WEB-1 and the space WEB.
async fn scene() -> (App, Company, Company) {
    let app = test_app(modules());
    let mut first = Client::new(build_router(app.clone()));
    first.setup(false).await;
    let (mut second, _) = other_org(&app, &mut first, "Olga Other", "olga@other.example").await;

    let mut companies = Vec::new();

    for (mut client, org_id, name) in [(first, 1, "First"), (second, 2, "Second")] {
        client.post("/api/projects", json!({ "key": "WEB", "name": format!("{name} web shop") })).await;
        let issue = client.post("/api/issues", json!({ "projectKey": "WEB", "summary": format!("{name} checkout fails") })).await;
        assert_eq!(issue["key"], "WEB-1", "{issue}");
        client.post("/api/m/wiki/spaces", json!({ "key": "WEB", "name": format!("{name} notes") })).await;

        companies.push(Company { client, org_id, issue: issue["id"].as_i64().expect("an issue id") });
    }

    let second = companies.pop().unwrap();
    let first = companies.pop().unwrap();
    (app, first, second)
}

async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "machine" })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(person.router.clone());
    client.bearer = Some(token);

    client
}

async fn tool(machine: &mut Client, name: &str, arguments: Value) -> String {
    let answer = machine
        .post("/api/m/agents/mcp", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
        .await;
    assert_eq!(answer["result"]["isError"], false, "{name}: {answer}");

    answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

fn page_id(page: &Value) -> i64 {
    page["page"]["id"].as_i64().or_else(|| page["id"].as_i64()).expect("a page id")
}

/// The issues a page mentions, by id.
fn mentioned(app: &App, page: i64) -> Vec<String> {
    app.read(|connection| {
        let mut statement = connection.prepare("SELECT to_id FROM link WHERE from_kind = 'page' AND from_id = ?1 AND to_kind = 'issue' ORDER BY to_id")?;
        let ids = statement.query_map([page.to_string()], |row| row.get(0))?.collect::<Result<Vec<String>, _>>()?;

        Ok(ids)
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_company_finds_its_own_web_1_on_the_web_and_in_queries() {
    let (_app, mut first, mut second) = scene().await;

    for (company, name) in [(&mut first, "First"), (&mut second, "Second")] {
        assert_eq!(company.client.get("/api/issues/WEB-1").await["summary"], format!("{name} checkout fails"));
        assert_eq!(company.client.get("/api/issues/web-1").await["id"], company.issue, "a key in any case");
        assert_eq!(company.client.get("/api/projects/WEB").await["name"], format!("{name} web shop"));
        assert_eq!(company.client.get("/api/m/wiki/spaces/WEB").await["name"], format!("{name} notes"));

        for query in ["key = WEB-1", "project = WEB", "WEB-1"] {
            let found = company.client.get(&format!("/api/search?q={}&limit=50", query.replace(' ', "%20").replace('=', "%3D"))).await;
            let ids: Vec<&Value> = found["issues"].as_array().expect("issues").iter().map(|issue| &issue["id"]).collect();
            assert_eq!(ids, [&json!(company.issue)], "{name}: {query}");
        }
    }

    // A new issue of each WEB is numbered after its own.
    let next = second.client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Second's second" })).await;
    assert_eq!(next["key"], "WEB-2");
    assert_eq!(first.client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "First's second" })).await["key"], "WEB-2");
    assert_eq!(second.client.get("/api/issues/WEB-2").await["summary"], "Second's second");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ai_tools_work_on_the_callers_web() {
    let (_app, mut first, mut second) = scene().await;
    let mut machine = with_token(&mut second.client).await;

    assert!(tool(&mut machine, "get_issue", json!({ "key": "WEB-1" })).await.contains("Second checkout fails"));

    let created = tool(&mut machine, "create_issue", json!({ "projectKey": "WEB", "summary": "Made by a machine" })).await;
    assert!(created.contains("WEB-2"), "{created}");
    assert_eq!(second.client.get("/api/issues/WEB-2").await["summary"], "Made by a machine");
    assert_eq!(first.client.send(axum::http::Method::GET, "/api/issues/WEB-2", None).await.0, axum::http::StatusCode::NOT_FOUND);

    tool(&mut machine, "create_page", json!({ "spaceKey": "WEB", "title": "Machine notes", "body": "About WEB-1." })).await;
    let second_tree = second.client.get("/api/m/wiki/spaces/WEB/tree").await;
    let first_tree = first.client.get("/api/m/wiki/spaces/WEB/tree").await;
    assert!(second_tree.as_array().unwrap().iter().any(|node| node["title"] == "Machine notes"), "{second_tree}");
    assert!(first_tree.as_array().unwrap().iter().all(|node| node["title"] != "Machine notes"), "{first_tree}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_each_space_mentions_its_own_web_1() {
    let (app, mut first, mut second) = scene().await;

    for company in [&mut first, &mut second] {
        let page = company.client.post("/api/m/wiki/spaces/WEB/pages", json!({ "title": "Release", "body": "Ships WEB-1." })).await;
        assert_eq!(mentioned(&app, page_id(&page)), [company.issue.to_string()]);

        let panel = company.client.get("/api/issues/WEB-1").await["panels"]["wiki"]["pages"].clone();
        let ids: Vec<&Value> = panel.as_array().expect("pages").iter().map(|page| &page["pageId"]).collect();
        assert_eq!(ids, [&json!(page_id(&page))], "WEB-1 shows its own company's page alone");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_and_a_test_name_their_own_companys_web_1() {
    let (app, mut first, mut second) = scene().await;

    // A repository of each company's WEB, and a push of a branch named after WEB-1 with a commit
    // that mentions it.
    for (company, repo) in [(&first, "acme"), (&second, "other")] {
        app.write(Actor::system("test"), |tx| {
            let project: i64 = tx.query_row("SELECT id FROM project WHERE key = 'WEB' AND org_id = ?1", [company.org_id], |row| row.get(0))?;
            tx.execute("INSERT INTO gh_repo (project_id, owner, name, created_at) VALUES (?1, ?2, 'web', ?3)", (project, repo, &tx.now))?;
            let commit = json!({ "id": format!("{repo}-sha"), "message": format!("WEB-1: fix the checkout of {repo}"), "timestamp": "2026-12-01T10:00:00Z",
                                 "author": { "name": "Dev", "email": "dev@example.com" } });
            let push = json!({ "ref": format!("refs/heads/feature/WEB-1-{repo}"), "after": format!("{repo}-sha"), "created": true, "commits": [commit],
                               "repository": { "full_name": format!("{repo}/web") } });
            hub_mod_github::ingest::ingest(tx, company.org_id, "push", &push)?;

            Ok(())
        })
        .unwrap();
    }

    for (company, repo) in [(&mut first, "acme"), (&mut second, "other")] {
        let panel = company.client.get("/api/issues/WEB-1").await["panels"]["github"].clone();
        let branches: Vec<&Value> = panel["branches"].as_array().expect("branches").iter().map(|branch| &branch["name"]).collect();
        assert_eq!(branches, [&json!(format!("feature/WEB-1-{repo}"))]);
        let commits: Vec<&Value> = panel["commits"].as_array().expect("commits").iter().map(|commit| &commit["sha"]).collect();
        assert_eq!(commits, [&json!(format!("{repo}-sha"))], "{panel}");
    }

    // The second company's CI reports a test named after WEB-1.
    let mut ci = with_token(&mut second.client).await;
    let result = json!({
        "testId": "cart.e2e.ts::WEB-1 adds a product", "titlePath": ["WEB-1 adds a product"], "file": "cart.e2e.ts",
        "source": { "file": "cart.e2e.ts", "line": 5, "column": 1 }, "targetId": "chromium", "agent": "default", "repeat": 0,
        "tags": [], "selected": true, "status": "passed", "skip": null,
        "attempts": [{ "index": 0, "status": "passed", "durationMs": 1200, "steps": [], "error": null }],
    });
    let report = json!({
        "schemaVersion": "report-1",
        "run": { "id": "run-1", "runner": { "name": "e2e", "version": "0.23.0" }, "status": "passed",
                 "startedAt": "2026-12-01T10:00:00Z", "finishedAt": "2026-12-01T10:00:00Z",
                 "vcs": { "commit": "0123456789abcdef0123456789abcdef01234567", "branch": "main" },
                 "serialGroups": [], "errors": [], "results": [result] }
    });
    ci.post("/api/m/e2e/projects/WEB/runs", report).await;

    assert!(!second.client.get("/api/issues/WEB-1").await["panels"]["e2e"].is_null(), "the second company's WEB-1 has the test");
    assert!(first.client.get("/api/issues/WEB-1").await["panels"]["e2e"].is_null(), "the first company's WEB-1 has none");
}
