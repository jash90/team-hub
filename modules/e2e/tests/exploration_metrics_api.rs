//! How explorations of a project improve from run to run (TEAM-29, `docs/e2e-jobs.md` → "Exploration
//! metrics"): each exploration in the list, in the trend and in the MCP tools shows its steps,
//! duration, model cost, and how many of its findings are new and how many an earlier exploration
//! of the project reported already (by title and path, earlier by when it started). The trend is
//! the project's newest explorations, oldest first, for whoever sees the project, and no other's.

mod common;

use axum::http::{Method, StatusCode};
use common::{connect_repo, member, person, person_in, project, test_app, with_suite, Client};
use hub_app::{App, Module};
use hub_core::{ProjectRole, Role};
use hub_mod_e2e::metrics::{project_findings, RunFindings, MAX_TREND, TREND_SHOWN};
use hub_mod_e2e::E2eModule;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// An exploration of five steps and six findings, `finding-1` to `finding-6`.
const EXPLORATION: &str = include_str!("fixtures/report-explore-findings.json");
const APP_URL: &str = "http://127.0.0.1:4173/shop";

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    viewer: Client,
}

/// Projects WEB and APP with an app to explore, an administrator, a member and a viewer of WEB.
async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);

    for key in ["WEB", "APP"] {
        project(&app, &admin, key, false);
        connect_repo(&app, key, &format!("acme/{}", key.to_lowercase()));
        admin.put_json(&format!("/projects/{key}/settings"), json!({ "repo": format!("acme/{}", key.to_lowercase()), "appUrl": APP_URL })).await;
        with_suite(&app, key);
    }
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);

    Hub { app, admin, dev, viewer }
}

/// `EXPLORATION` as run `id` of the project at `path`, started at `started_at`, with `findings`
/// when given.
async fn exploration(who: &Client, path: &str, id: &str, started_at: &str, findings: Option<Value>) -> i64 {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!(id);
    report["run"]["startedAt"] = json!(started_at);
    if let Some(findings) = findings {
        report["run"]["explore"]["findings"] = findings;
    }
    let (status, posted) = who.send_raw(Method::POST, path, Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    posted["run"]["id"].as_i64().expect("a run")
}

fn finding(id: &str, kind: &str, title: &str, path: Option<&str>) -> Value {
    let mut finding = json!({ "id": id, "kind": kind, "severity": 3, "title": title, "expected": "e", "actual": "a", "reproduction": ["r"], "step": 1 });
    if let Some(path) = path {
        finding["path"] = json!(path);
    }

    finding
}

/// Each listed exploration's run id with its new and repeated findings.
fn counts(list: &Value, field: &str, id_field: &str) -> Vec<(i64, i64, i64)> {
    list[field].as_array().expect("a list").iter().map(|item| (item[id_field].as_i64().unwrap(), item["newFindings"].as_i64().unwrap(), item["repeatedFindings"].as_i64().unwrap())).collect()
}

fn mcp(app: &App, who: &Client, tool: &str, arguments: Value) -> Value {
    E2eModule.call_tool(app, &who.user.through("e2e"), tool, &arguments).expect("the e2e module answers the tool").expect("the tool's answer")
}

#[tokio::test(flavor = "multi_thread")]
async fn each_exploration_counts_its_findings_new_or_repeated_by_when_the_runs_started() {
    let Hub { app, dev, viewer, .. } = hub().await;
    // The first exploration's six findings are all new.
    let first = exploration(&dev, "/projects/WEB/runs", "first", "2026-12-08T10:00:00.000Z", None).await;
    // The second reports two of them again (another case and spacing is the same finding), one at
    // another path (a new one) and one new.
    let second_findings = json!([
        finding("s-1", "issue", "cart total does NOT  update", Some("/cart")),
        finding("s-2", "issue", "The quantity field accepts letters", None),
        finding("s-3", "warning", "Cart badge overlaps the logo", Some("/checkout")),
        finding("s-4", "issue", "Search ignores accents", Some("/search")),
    ]);
    let second = exploration(&dev, "/projects/WEB/runs", "second", "2026-12-08T11:00:00.000Z", Some(second_findings)).await;
    // Another project's exploration reports "Search ignores accents" first: no earlier run of WEB.
    exploration(&dev, "/projects/APP/runs", "app", "2026-12-08T09:00:00.000Z", Some(json!([finding("a-1", "issue", "Search ignores accents", Some("/search"))]))).await;

    let list = viewer.get("/projects/WEB/explorations").await;
    assert_eq!(counts(&list, "explorations", "id"), vec![(second, 2, 2), (first, 6, 0)]);
    // The counts add up to the kept findings.
    for item in list["explorations"].as_array().unwrap() {
        assert_eq!(item["newFindings"].as_i64().unwrap() + item["repeatedFindings"].as_i64().unwrap(), item["issues"].as_i64().unwrap() + item["warnings"].as_i64().unwrap(), "{item}");
    }

    // Posted last but started before both: it is the earliest, so the first one's finding it shares
    // is repeated there now, and its own are new.
    let earliest = exploration(&dev, "/projects/WEB/runs", "earliest", "2026-12-08T08:00:00.000Z", Some(json!([finding("e-1", "issue", "Cart total does not update", Some("/cart"))]))).await;
    let list = viewer.get("/projects/WEB/explorations").await;
    assert_eq!(counts(&list, "explorations", "id"), vec![(second, 2, 2), (first, 5, 1), (earliest, 1, 0)]);
    // The steps and the time it ran are there too, as the run says.
    let newest = &list["explorations"][0];
    let run = dev.get(&format!("/runs/{second}")).await;
    assert_eq!(newest["steps"], json!(5));
    assert!(newest["durationMs"].is_i64(), "{newest}");
    assert_eq!(newest["durationMs"], run["run"]["durationMs"], "{run}");

    // An older page counts from every earlier run, not only those on it.
    let older = viewer.get(&format!("/projects/WEB/explorations?before={second}&limit=1")).await;
    assert_eq!(counts(&older, "explorations", "id"), vec![(first, 5, 1)]);

    // The MCP tools say the same, and which findings are repeated.
    let tools = mcp(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB" }));
    assert_eq!(counts(&tools, "explorations", "runId"), vec![(second, 2, 2), (first, 5, 1), (earliest, 1, 0)]);
    assert_eq!(tools["explorations"][0]["durationMs"], run["run"]["durationMs"]);
    let detail = mcp(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": second }));
    assert_eq!((detail["newFindings"].as_i64(), detail["repeatedFindings"].as_i64()), (Some(2), Some(2)));
    let mut repeated: Vec<(String, bool)> = detail["findings"].as_array().unwrap().iter().map(|finding| (finding["key"].as_str().unwrap().to_string(), finding["repeated"].as_bool().unwrap())).collect();
    repeated.sort();
    assert_eq!(repeated, [("s-1".to_string(), true), ("s-2".to_string(), true), ("s-3".to_string(), false), ("s-4".to_string(), false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_costs_what_its_job_was_charged_else_what_its_report_says() {
    let Hub { app, dev, viewer, .. } = hub().await;
    let charged = exploration(&dev, "/projects/WEB/runs", "charged", "2026-12-08T10:00:00.000Z", None).await;
    let reported = exploration(&dev, "/projects/WEB/runs", "reported", "2026-12-08T11:00:00.000Z", None).await;
    let own_model = exploration(&dev, "/projects/WEB/runs", "own-model", "2026-12-08T07:00:00.000Z", None).await;
    let unknown = exploration(&dev, "/projects/WEB/runs", "unknown", "2026-12-08T06:00:00.000Z", None).await;
    // The job's charge, at the model's prices, is what the organization paid; the report's own
    // figure (which can leave out the provider's charge of a call with the customer's own key at
    // OpenRouter) is used only without one. A charge of nothing (no step on the organization's
    // model) gives way to the report's figure, and stays when there is none.
    let job_of = |tx: &rusqlite::Transaction, run: i64, charge: f64| -> rusqlite::Result<usize> {
        tx.execute(
            "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind, run_id, model_cost_usd)
             SELECT project_id, 'succeeded', 'acme/web', 'main', 'on', 'on', 1, '2026-12-08T00:00:00.000Z', 'explore', id, ?2 FROM e2e_run WHERE id = ?1",
            (run, charge),
        )
    };
    app.db
        .write(|tx| {
            job_of(tx, charged, 0.42)?;
            job_of(tx, own_model, 0.0)?;
            job_of(tx, unknown, 0.0)?;
            tx.execute("UPDATE e2e_run SET cost_usd = 0.01 WHERE id IN (?1, ?2)", (charged, reported))?;
            tx.execute("UPDATE e2e_run SET cost_usd = 0.03 WHERE id = ?1", [own_model])?;
            tx.execute("UPDATE e2e_run SET cost_usd = NULL WHERE id = ?1", [unknown])?;
            Ok(())
        })
        .unwrap();

    let list = viewer.get("/projects/WEB/explorations").await;
    let cost = |id: i64| list["explorations"].as_array().unwrap().iter().find(|item| item["id"] == json!(id)).unwrap()["costUsd"].as_f64();
    assert_eq!((cost(charged), cost(reported), cost(own_model), cost(unknown)), (Some(0.42), Some(0.01), Some(0.03), Some(0.0)));
    let trend = viewer.get("/projects/WEB/explorations/trend").await;
    let costs: Vec<Option<f64>> = trend["explorations"].as_array().unwrap().iter().map(|item| item["costUsd"].as_f64()).collect();
    assert_eq!(costs, [Some(0.0), Some(0.03), Some(0.42), Some(0.01)]);
    let tools = mcp(&app, &viewer, "list_explorations", json!({ "projectKey": "WEB" }));
    let costs: Vec<Option<f64>> = tools["explorations"].as_array().unwrap().iter().map(|item| item["costUsd"].as_f64()).collect();
    assert_eq!(costs, [Some(0.01), Some(0.42), Some(0.03), Some(0.0)]);
    assert_eq!(mcp(&app, &viewer, "get_exploration", json!({ "projectKey": "WEB", "runId": charged }))["costUsd"], json!(0.42));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trend_is_the_newest_explorations_oldest_first_for_whoever_sees_the_project() {
    let Hub { app, admin, dev, viewer } = hub().await;
    let mut ids = Vec::new();
    for hour in 0..12 {
        ids.push(exploration(&dev, "/projects/WEB/runs", &format!("run-{hour}"), &format!("2026-12-08T{:02}:00:00.000Z", hour + 8), None).await);
    }
    // Another project's are never in it.
    exploration(&dev, "/projects/APP/runs", "app-run", "2026-12-09T08:00:00.000Z", None).await;

    let ids_of = |trend: &Value| trend["explorations"].as_array().unwrap().iter().map(|item| item["id"].as_i64().unwrap()).collect::<Vec<_>>();
    let trend = viewer.get("/projects/WEB/explorations/trend").await;
    assert_eq!(ids_of(&trend), ids[12 - TREND_SHOWN as usize..].to_vec());
    // The oldest shown has two earlier runs before it, which reported its six findings: all repeated.
    assert_eq!(counts(&trend, "explorations", "id")[0], (ids[2], 0, 6));
    assert_eq!(ids_of(&viewer.get("/projects/WEB/explorations/trend?limit=3").await), ids[9..].to_vec());
    assert_eq!(ids_of(&viewer.get("/projects/WEB/explorations/trend?limit=500").await).len(), 12.min(MAX_TREND as usize));
    assert_eq!(ids_of(&viewer.get("/projects/WEB/explorations/trend?limit=0").await), ids[11..].to_vec());
    assert_eq!(viewer.get("/projects/APP/explorations/trend").await["explorations"].as_array().unwrap().len(), 1);

    // A project without explorations has an empty trend.
    project(&app, &admin, "NEW", false);
    assert_eq!(admin.get("/projects/NEW/explorations/trend").await, json!({ "explorations": [] }));

    // Another organization, also one with a project of the same key, never reaches WEB's.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    assert_eq!(olga.send(Method::GET, "/projects/WEB/explorations/trend", None).await.0, StatusCode::NOT_FOUND);
    project(&app, &olga, "WEB", false);
    assert_eq!(olga.get("/projects/WEB/explorations/trend").await, json!({ "explorations": [] }));

    // A private project's is there only for its members.
    project(&app, &admin, "SEC", true);
    exploration(&admin, "/projects/SEC/runs", "sec-run", "2026-12-08T12:00:00.000Z", None).await;
    assert_eq!(viewer.send(Method::GET, "/projects/SEC/explorations/trend", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(admin.get("/projects/SEC/explorations/trend").await["explorations"].as_array().unwrap().len(), 1);
}

/// Counted once and kept (TEAM-101): read again, the counts are those kept, until the project's
/// explorations or its secrets change: a run posted, posted late or deleted, a run stored again
/// under a deleted one's id, a secret set. Another project's stay kept.
#[tokio::test(flavor = "multi_thread")]
async fn counts_are_kept_until_the_projects_explorations_or_secrets_change() {
    let Hub { app, admin, dev, viewer } = hub().await;
    let project_id = |key: &str| -> i64 { app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = ?1", [key], |row| row.get(0))?)).unwrap() };
    let (web, other) = (project_id("WEB"), project_id("APP"));
    let counted = |project: i64| -> Arc<HashMap<i64, RunFindings>> { app.read(|connection| project_findings(&app, connection, project)).unwrap() };
    let of = |counts: &Arc<HashMap<i64, RunFindings>>, run: i64| (counts[&run].new, counts[&run].repeated);

    let first = exploration(&dev, "/projects/WEB/runs", "first", "2026-12-08T10:00:00.000Z", None).await;
    let second =
        exploration(&dev, "/projects/WEB/runs", "second", "2026-12-08T11:00:00.000Z", Some(json!([finding("s-1", "issue", "Login fails with Tajne-Haslo-42", None)]))).await;
    exploration(&dev, "/projects/APP/runs", "app", "2026-12-08T09:00:00.000Z", None).await;

    let kept = counted(web);
    assert_eq!((of(&kept, first), of(&kept, second)), ((6, 0), (1, 0)));
    assert!(Arc::ptr_eq(&kept, &counted(web)), "read again, the counts are those kept");
    // The list and the trend read them from what is kept too.
    viewer.get("/projects/WEB/explorations").await;
    viewer.get("/projects/WEB/explorations/trend").await;
    assert!(Arc::ptr_eq(&kept, &counted(web)));
    let other_kept = counted(other);

    // A new exploration is counted.
    let third = exploration(
        &dev,
        "/projects/WEB/runs",
        "third",
        "2026-12-08T12:00:00.000Z",
        Some(json!([finding("t-1", "issue", "Login fails with {{SHOP_PASSWORD}}", None), finding("t-2", "issue", "Cart total does not update", Some("/cart"))])),
    )
    .await;
    let after_new = counted(web);
    assert!(!Arc::ptr_eq(&kept, &after_new));
    assert_eq!(of(&after_new, third), (1, 1));
    // Another project's stay kept.
    assert!(Arc::ptr_eq(&other_kept, &counted(other)));

    // A secret set: the value and its name are one finding now.
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/web", "appUrl": APP_URL, "secrets": { "SHOP_PASSWORD": "Tajne-Haslo-42" } })).await;
    let with_secret = counted(web);
    assert!(!Arc::ptr_eq(&after_new, &with_secret));
    assert_eq!(of(&with_secret, third), (0, 2));
    assert!(Arc::ptr_eq(&with_secret, &counted(web)));

    // A run posted late, started before all: the first one's finding it shares is repeated there.
    let earliest =
        exploration(&dev, "/projects/WEB/runs", "earliest", "2026-12-08T08:00:00.000Z", Some(json!([finding("e-1", "issue", "Cart total does not update", Some("/cart"))]))).await;
    let late = counted(web);
    assert_eq!((of(&late, earliest), of(&late, first)), ((1, 0), (5, 1)));

    // Deleted, and another run stored under its id, started when it did, before the counts are read
    // again: that run is not taken for the deleted one.
    admin.delete(&format!("/runs/{earliest}")).await;
    let again = exploration(&dev, "/projects/WEB/runs", "again", "2026-12-08T08:00:00.000Z", Some(json!([finding("a-1", "issue", "Search ignores accents", None)]))).await;
    assert_eq!(again, earliest, "the id of the newest run is given again once it is deleted");
    let stored_again = counted(web);
    assert!(!Arc::ptr_eq(&late, &stored_again));
    assert_eq!((of(&stored_again, again), of(&stored_again, first)), ((1, 0), (6, 0)));

    // Deleted, it no longer counts.
    admin.delete(&format!("/runs/{again}")).await;
    let deleted = counted(web);
    assert!(!deleted.contains_key(&again));
    assert_eq!(of(&deleted, first), (6, 0));
    assert_eq!(counts(&viewer.get("/projects/WEB/explorations").await, "explorations", "id"), vec![(third, 0, 2), (second, 1, 0), (first, 6, 0)]);
}
