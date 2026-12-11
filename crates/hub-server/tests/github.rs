//! The GitHub module through the instance's GitHub App: what its webhook brings to issues,
//! synchronisation, pull requests and drift, against a stand-in GitHub that takes installation
//! tokens.

mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::github::{branch, signature, Hub, Throttle, APP_EVENTS, WEBHOOK_SECRET};
use common::{keys, test_app, Client};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

/// The installation of the app organization 1 claims; it reaches acme/web.
const INSTALLATION: i64 = 5;

impl Hub {
    /// A project WEB with the default workflow and the repository acme/web connected, the app
    /// registered but not installed: nothing reaches GitHub yet.
    async fn unclaimed() -> Self {
        let mut hub = Hub::start().await;
        hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
        hub.connect("WEB", "acme/web").await;
        hub.register().await;

        hub
    }

    /// The same, with the app installed for organization 1: its webhook reads acme/web, and
    /// GitHub is called with its installation tokens.
    async fn new() -> Self {
        let mut hub = Self::unclaimed().await;
        hub.claim(INSTALLATION).await;

        hub
    }

    async fn deliver(&mut self, event: &str, payload: Value) -> Value {
        self.deliveries += 1;
        let id = format!("delivery-{}", self.deliveries);
        let (status, value) = self.deliver_as(event, &payload, &id, None).await;
        assert_eq!(status, StatusCode::OK, "{event}: {value}");

        value
    }

    /// Delivers to the app's webhook as the installation, signed with the app's secret unless a
    /// signature is given.
    async fn deliver_as(&mut self, event: &str, payload: &Value, id: &str, signature: Option<String>) -> (StatusCode, Value) {
        let mut payload = payload.clone();
        payload["installation"] = json!({ "id": INSTALLATION });
        let signature = signature.unwrap_or_else(|| self::signature(WEBHOOK_SECRET, payload.to_string().as_bytes()));

        self.send_event(APP_EVENTS, event, &payload, id, &signature).await
    }

    async fn issue(&mut self, summary: &str) -> String {
        self.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await["key"].as_str().unwrap().to_string()
    }

    async fn drift(&mut self, key: &str) -> Value {
        self.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["drift"].clone()
    }

    /// The issue page's drift, there also for an issue with no code at all.
    async fn panel_drift(&mut self, key: &str) -> Value {
        self.admin.get(&format!("/api/issues/{key}")).await["panels"]["github"]["drift"].clone()
    }

    async fn status(&mut self, key: &str) -> String {
        let issue = self.admin.get(&format!("/api/issues/{key}")).await;
        let project = self.admin.get("/api/projects/WEB").await;
        let status = project["statuses"].as_array().unwrap().iter().find(|status| status["id"] == issue["statusId"]).unwrap();

        status["name"].as_str().unwrap().to_string()
    }

    async fn web_repo(&mut self) -> i64 {
        self.admin.get("/api/m/github/projects/WEB").await["repos"][0]["id"].as_i64().unwrap()
    }
}

/// A moment by today's clock: a pull request is stale a week after its last change, so one with
/// a date written down becomes so some day.
fn days_ago(days: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn pull(number: i64, title: &str, branch: &str, action: &str, extra: Value) -> Value {
    let mut pr = json!({
        "number": number,
        "title": title,
        "body": "",
        "state": "open",
        "draft": false,
        "merged": false,
        "user": { "login": "octocat" },
        "head": { "ref": branch, "sha": format!("sha-{number}") },
        "base": { "ref": "main" },
        "html_url": format!("https://github.com/acme/web/pull/{number}"),
        "updated_at": days_ago(0),
    });

    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        pr[key] = value;
    }

    json!({ "action": action, "repository": { "full_name": "acme/web" }, "pull_request": pr })
}

fn push(branch: &str, created: bool, messages: &[&str]) -> Value {
    let commits: Vec<Value> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            json!({
                "id": format!("{branch}-{index}"),
                "message": message,
                "timestamp": "2026-11-12T11:00:00+01:00",
                "url": format!("https://github.com/acme/web/commit/{branch}-{index}"),
                "author": { "name": "Mona", "username": "octocat", "email": "admin@example.com" },
            })
        })
        .collect();

    json!({ "ref": format!("refs/heads/{branch}"), "created": created, "deleted": false, "after": "abc", "repository": { "full_name": "acme/web" }, "commits": commits })
}

#[tokio::test(flavor = "multi_thread")]
async fn only_signed_deliveries_are_read_and_each_once() {
    let mut hub = Hub::new().await;
    hub.issue("Login").await;
    let payload = pull(1, "WEB-1 Login", "feature/login", "opened", json!({}));

    assert_eq!(hub.deliver_as("pull_request", &payload, "a", Some("sha256=00".into())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(hub.deliver_as("pull_request", &payload, "a", Some("nonsense".into())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(hub.admin.get("/api/issues/WEB-1").await["ext"], json!({}));

    assert_eq!(hub.deliver_as("pull_request", &payload, "a", None).await.0, StatusCode::OK);
    assert_eq!(hub.deliver_as("pull_request", &payload, "a", None).await.1["outcome"], "duplicate");
    assert_eq!(hub.deliver("ping", json!({ "zen": "Keep it logically awesome." })).await["outcome"], "pong");

    let unknown = pull(2, "WEB-1 again", "x", "opened", json!({}));
    let mut elsewhere = unknown.clone();
    elsewhere["repository"]["full_name"] = json!("someone/else");
    assert!(hub.deliver("pull_request", elsewhere).await["outcome"].as_str().unwrap().starts_with("ignored"));
}

#[tokio::test(flavor = "multi_thread")]
async fn code_moves_the_issue_through_the_workflow() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Card payments").await;
    // A pull request that names no issue comes first, so #7's id differs from the ids of the
    // repository and of the issue, which are all 1.
    hub.deliver("pull_request", pull(6, "Tidy the readme", "chore/readme", "opened", json!({}))).await;

    hub.deliver("push", push("feature/web-1-card-payments", true, &["WEB-1 Card form"])).await;
    assert_eq!(hub.status(&key).await, "In Progress", "a new branch starts the work");

    hub.deliver("pull_request", pull(7, "WEB-1 Card payments", "feature/web-1-card-payments", "opened", json!({ "draft": true }))).await;
    assert_eq!(hub.status(&key).await, "In Progress", "a draft is not yet up for review");

    hub.deliver("pull_request", pull(7, "WEB-1 Card payments", "feature/web-1-card-payments", "ready_for_review", json!({}))).await;
    assert_eq!(hub.status(&key).await, "In Review");

    let mut review = pull(7, "WEB-1 Card payments", "feature/web-1-card-payments", "submitted", json!({}));
    review["review"] = json!({ "state": "changes_requested" });
    hub.deliver("pull_request_review", review).await;
    hub.deliver(
        "check_suite",
        json!({ "repository": { "full_name": "acme/web" }, "check_suite": { "head_sha": "sha-7", "status": "completed", "conclusion": "failure" } }),
    )
    .await;

    let issue = hub.admin.get(&format!("/api/issues/{key}")).await;
    let dev = &issue["ext"]["github"];

    assert_eq!((dev["branches"].as_i64(), dev["commits"].as_i64()), (Some(1), Some(1)));
    assert_eq!(dev["prs"][0]["review"], "changes_requested");
    assert_eq!(dev["prs"][0]["checks"], "failing");
    assert_eq!(dev["drift"], json!(["changes_requested", "checks_failing"]));

    // The chip on cards and rows opens the pull request's page here: it carries the page's id and
    // the key of the project its repository is in.
    assert_eq!(dev["prs"][0]["projectKey"], "WEB");
    let page = hub.admin.get(&format!("/api/m/github/pulls/{}", dev["prs"][0]["id"].as_i64().unwrap())).await;
    assert_eq!((page["pr"]["number"].as_i64(), page["pr"]["projectKey"].as_str()), (Some(7), Some("WEB")), "{page}");
    assert_eq!(page["pr"]["id"], dev["prs"][0]["id"]);
    assert_eq!(issue["panels"]["github"]["suggestedBranch"], "feature/WEB-1-card-payments");
    assert_eq!(issue["panels"]["github"]["commits"][0]["committedAt"], "2026-11-12T10:00:00.000Z");

    hub.deliver(
        "pull_request",
        pull(
            7,
            "WEB-1 Card payments",
            "feature/web-1-card-payments",
            "closed",
            json!({ "state": "closed", "merged": true, "merged_at": "2026-11-12T12:00:00Z" }),
        ),
    )
    .await;

    assert_eq!(hub.status(&key).await, "Done");
    assert!(hub.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["drift"].as_array().unwrap().is_empty());

    let history = hub.admin.get(&format!("/api/issues/{key}")).await["changes"].clone();
    assert!(history.as_array().unwrap().iter().all(|change| change["actorLabel"] == "GitHub"), "the history says who moved it");
}

/// A delivery of pull request #`number`'s review `id` in `state`, submitted at `at`.
fn review_of(number: i64, title: &str, id: i64, state: &str, at: &str) -> Value {
    let mut delivery = pull(number, title, &format!("feature/{number}"), "submitted", json!({}));
    delivery["review"] = json!({ "id": id, "state": state, "submitted_at": at, "user": { "login": "pullfrog" } });

    delivery
}

/// The review state of the first pull request of `key`.
async fn review_on(hub: &mut Hub, key: &str) -> Value {
    hub.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["prs"][0]["review"].clone()
}

/// What the agents' `get_issue_development` tool answers for `key`.
async fn development(hub: &mut Hub, key: &str) -> Value {
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "get_issue_development", "arguments": { "key": key } } });
    let answer = hub.admin.post("/api/m/agents/mcp", call).await;
    assert_eq!(answer["result"]["isError"], false, "{answer}");

    serde_json::from_str(answer["result"]["content"][0]["text"].as_str().expect("text content")).expect("the tool answers with JSON")
}

/// A review that only comments, as Pullfrog posts its findings, shows on the pull request while
/// no verdict stands; it never hides a verdict, before or after it, and never runs a rule (TEAM-127).
#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_only_comments_shows_until_a_verdict_and_runs_no_rule() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Card payments").await;
    let other = hub.issue("Refunds").await;
    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone();
    let (in_review, done, in_progress) = (status("In Review"), status("Done"), status("In Progress"));
    hub.admin
        .put(
            "/api/m/github/projects/WEB/rules",
            json!([{ "trigger": "pr_opened", "statusId": in_review }, { "trigger": "pr_approved", "statusId": done },
                   { "trigger": "changes_requested", "statusId": in_progress }]),
        )
        .await;
    let title = "WEB-1 Card payments";
    hub.deliver("pull_request", pull(7, title, "feature/7", "opened", json!({}))).await;
    assert_eq!(hub.status(&key).await, "In Review");

    // Reviewed with comments alone: stored and shown, on the issue, to agents and in queries; no rule runs.
    assert_eq!(hub.deliver("pull_request_review", review_of(7, title, 1, "commented", "2026-12-11T10:01:00Z")).await["outcome"], "review recorded");
    assert_eq!(review_on(&mut hub, &key).await, "commented");
    assert_eq!(hub.status(&key).await, "In Review", "a comment is no verdict");
    let shown = development(&mut hub, &key).await;
    assert_eq!((shown["prs"][0]["number"].as_i64(), shown["prs"][0]["review"].as_str()), (Some(7), Some("commented")), "{shown}");
    assert_eq!(hub.admin.search_keys("review = commented").await, [key.clone()]);

    // A verdict replaces it ...
    hub.deliver("pull_request_review", review_of(7, title, 2, "changes_requested", "2026-12-11T10:02:00Z")).await;
    assert_eq!((review_on(&mut hub, &key).await, hub.status(&key).await), (json!("changes_requested"), "In Progress".to_string()));

    // ... and a later comment does not hide it, nor runs any rule: the issue moved by hand stays.
    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": in_review })).await;
    hub.deliver("pull_request_review", review_of(7, title, 3, "commented", "2026-12-11T10:03:00Z")).await;
    assert_eq!((review_on(&mut hub, &key).await, hub.status(&key).await), (json!("changes_requested"), "In Review".to_string()));
    assert_eq!(development(&mut hub, &key).await["prs"][0]["review"], "changes_requested");

    hub.deliver("pull_request_review", review_of(7, title, 4, "approved", "2026-12-11T10:04:00Z")).await;
    assert_eq!((review_on(&mut hub, &key).await, hub.status(&key).await), (json!("approved"), "Done".to_string()));
    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": in_review })).await;
    hub.deliver("pull_request_review", review_of(7, title, 5, "commented", "2026-12-11T10:05:00Z")).await;
    assert_eq!((review_on(&mut hub, &key).await, hub.status(&key).await), (json!("approved"), "In Review".to_string()), "approved, then commented: approved");

    // Out of order: an approval submitted before a comment but delivered after it still applies.
    let refunds = "WEB-2 Refunds";
    hub.deliver("pull_request", pull(8, refunds, "feature/8", "opened", json!({}))).await;
    hub.deliver("pull_request_review", review_of(8, refunds, 21, "commented", "2026-12-11T11:00:00Z")).await;
    assert_eq!(review_on(&mut hub, &other).await, "commented");

    // A dismissal takes only a verdict away; there is none here, so the comment review stays.
    let mut dismissal = review_of(8, refunds, 99, "dismissed", "2026-12-11T11:01:00Z");
    dismissal["action"] = json!("dismissed");
    hub.deliver("pull_request_review", dismissal).await;
    assert_eq!(review_on(&mut hub, &other).await, "commented");

    hub.deliver("pull_request_review", review_of(8, refunds, 20, "approved", "2026-12-11T10:30:00Z")).await;
    assert_eq!((review_on(&mut hub, &other).await, hub.status(&other).await), (json!("approved"), "Done".to_string()));

    // The author commenting on their own pull request is no review; a comment under a verdict
    // shows once that verdict is dismissed, as the sync would show it.
    let third = hub.issue("Invoices").await;
    let invoices = "WEB-3 Invoices";
    hub.deliver("pull_request", pull(9, invoices, "feature/9", "opened", json!({}))).await;
    let mut own = review_of(9, invoices, 30, "commented", "2026-12-11T12:00:00Z");
    own["review"]["user"]["login"] = json!("OctoCat");
    assert_eq!(hub.deliver("pull_request_review", own).await["outcome"], "the author's own comments");
    assert_eq!(review_on(&mut hub, &third).await, Value::Null, "no review yet");

    hub.deliver("pull_request_review", review_of(9, invoices, 31, "approved", "2026-12-11T12:01:00Z")).await;
    hub.deliver("pull_request_review", review_of(9, invoices, 32, "commented", "2026-12-11T12:02:00Z")).await;
    assert_eq!(review_on(&mut hub, &third).await, "approved");
    let mut dismissal = review_of(9, invoices, 31, "dismissed", "2026-12-11T12:03:00Z");
    dismissal["action"] = json!("dismissed");
    hub.deliver("pull_request_review", dismissal).await;
    assert_eq!(review_on(&mut hub, &third).await, "commented", "approved, then commented, then the approval dismissed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_that_names_an_issue_of_another_project_has_its_page_under_its_repository() {
    let mut hub = Hub::new().await;
    hub.admin.post("/api/projects", json!({ "key": "APP", "name": "App" })).await;
    let key = hub.admin.post("/api/issues", json!({ "projectKey": "APP", "summary": "Card payments" })).await["key"].as_str().unwrap().to_string();
    assert_eq!(key, "APP-1");

    // acme/web is connected to WEB; its pull request names APP-1. One that names no issue comes
    // first, so #7's id differs from the ids of the repository and of APP-1, which are both 1.
    hub.deliver("pull_request", pull(6, "Tidy the readme", "chore/readme", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(7, "APP-1 Card payments", "feature/app-1-card-payments", "opened", json!({}))).await;

    let pr = hub.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["prs"][0].clone();
    assert_eq!(pr["projectKey"], "WEB", "{pr}");
    let page = hub.admin.get(&format!("/api/m/github/pulls/{}", pr["id"].as_i64().unwrap())).await;
    assert_eq!((page["pr"]["number"].as_i64(), page["pr"]["projectKey"].as_str()), (Some(7), Some("WEB")), "{page}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_nobody_touched_for_a_week_is_stale() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Card payments").await;

    for (days, drift) in [(8, json!(["stale_pr"])), (6, json!([]))] {
        hub.deliver("pull_request", pull(7, "WEB-1 Card payments", "a", "opened", json!({ "updated_at": days_ago(days) }))).await;
        assert_eq!(hub.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["drift"], drift, "{days} days");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_switched_the_module_off_takes_no_deliveries() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Card payments").await;

    hub.admin.put("/api/projects/WEB/modules/github", json!({ "enabled": false })).await;
    let answer = hub.deliver("push", push("feature/web-1-card-payments", true, &["WEB-1 Card form"])).await;
    assert!(answer["outcome"].as_str().is_some_and(|outcome| outcome.starts_with("ignored")), "{answer}");
    assert_eq!(hub.status(&key).await, "To Do", "the code does not move the issue");

    hub.admin.put("/api/projects/WEB/modules/github", json!({ "enabled": true })).await;
    hub.deliver("push", push("feature/web-1-card-payments", true, &["WEB-1 Card form"])).await;
    assert_eq!(hub.status(&key).await, "In Progress");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_finishes_an_issue_only_when_no_pull_request_is_left_open() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Two parts").await;

    hub.deliver("pull_request", pull(1, "WEB-1 part one", "a", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(2, "WEB-1 part two", "b", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(1, "WEB-1 part one", "a", "closed", json!({ "state": "closed", "merged": true }))).await;
    assert_eq!(hub.status(&key).await, "In Review");

    hub.deliver("pull_request", pull(2, "WEB-1 part two", "b", "closed", json!({ "state": "closed", "merged": true }))).await;
    assert_eq!(hub.status(&key).await, "Done");

    hub.deliver("pull_request", pull(3, "WEB-1 follow-up", "c", "opened", json!({}))).await;
    assert_eq!(hub.status(&key).await, "Done", "finished work is not reopened by new code");
    assert_eq!(hub.admin.get(&format!("/api/issues/{key}")).await["ext"]["github"]["drift"], json!(["done_with_open_pr"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn merged_work_waiting_in_a_review_status_is_not_drift() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Search").await;
    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    hub.deliver("pull_request", pull(1, "WEB-1 Search", "search", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(1, "WEB-1 Search", "search", "closed", json!({ "state": "closed", "merged": true }))).await;

    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap().clone();
    let (review, in_progress) = (status("In Review"), status("In Progress"));
    assert_eq!(
        (review["reviewAfterMerge"].as_bool(), in_progress["reviewAfterMerge"].as_bool()),
        (Some(true), Some(false)),
        "guessed from the names"
    );

    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": review["id"] })).await;
    assert_eq!(hub.drift(&key).await, json!([]));

    hub.admin.patch(&format!("/api/projects/WEB/statuses/{}", review["id"]), json!({ "reviewAfterMerge": false })).await;
    assert_eq!(hub.drift(&key).await, json!(["merged_not_done"]), "the status no longer waits for review");

    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": review["id"] })).await;
    let done = status("Done");
    hub.admin.delete(&format!("/api/projects/WEB/statuses/{}?moveTo={}", review["id"], done["id"])).await;
    assert_eq!(hub.drift(&key).await, json!([]), "deleting the status moved the issue to Done");

    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": in_progress["id"] })).await;
    assert_eq!(hub.drift(&key).await, json!(["merged_not_done"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_that_delivers_part_of_an_issue_says_what_is_left() {
    let mut hub = Hub::new().await;
    let search = hub.issue("Search").await;
    let export = hub.issue("Export").await;
    let docs = hub.issue("Docs").await;
    let body = json!({ "body": "Adds search.\n\nPartial: WEB-2 — the CSV export is left" });

    hub.deliver("pull_request", pull(1, "WEB-1 WEB-2 search", "search", "opened", body.clone())).await;
    assert_eq!((hub.status(&search).await, hub.status(&export).await), ("In Review".into(), "In Review".into()));

    let mut merged = body.clone();
    merged["state"] = json!("closed");
    merged["merged"] = json!(true);
    hub.deliver("pull_request", pull(1, "WEB-1 WEB-2 search", "search", "closed", merged)).await;
    assert_eq!(hub.status(&search).await, "Done", "the same pull request delivers its other key in full");
    assert_eq!(hub.status(&export).await, "In Review", "merging part of the work does not finish the issue");

    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone();
    let (to_do, in_progress) = (status("To Do"), status("In Progress"));
    hub.admin.patch(&format!("/api/issues/{export}"), json!({ "statusId": in_progress })).await;
    assert_eq!(hub.drift(&export).await, json!([]), "in progress with part of it merged: status and code agree");

    let panel = hub.admin.get(&format!("/api/issues/{export}")).await["panels"]["github"].clone();
    assert_eq!(panel["remaining"], json!(["#1: the CSV export is left"]));

    hub.admin.patch(&format!("/api/issues/{export}"), json!({ "statusId": to_do })).await;
    assert_eq!(hub.drift(&export).await, json!(["partially_delivered"]), "not \"code exists, not started\"");

    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    let item = code["drift"].as_array().unwrap().iter().find(|item| item["issue"]["key"] == export).unwrap().clone();
    assert_eq!((item["kinds"].clone(), item["remaining"].clone()), (json!(["partially_delivered"]), json!(["#1: the CSV export is left"])));

    // A later pull request that does not say it is partial delivers the rest.
    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    hub.deliver("pull_request", pull(2, "WEB-2 export", "export", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(2, "WEB-2 export", "export", "closed", json!({ "state": "closed", "merged": true }))).await;
    assert_eq!(hub.drift(&export).await, json!(["todo_with_code"]));

    // A closing phrase does not close an issue the same description calls partial.
    let typos = json!({ "body": "Fixes WEB-3\n- **Częściowo:** WEB-3: zostaje README", "state": "closed", "merged": true });
    hub.deliver("pull_request", pull(3, "Typos", "typos", "closed", typos)).await;
    assert_eq!(hub.status(&docs).await, "To Do");
    assert_eq!(hub.drift(&docs).await, json!(["partially_delivered"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disagreement_offers_the_status_that_ends_it() {
    let mut hub = Hub::new().await;
    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    let login = hub.issue("Login").await;
    let search = hub.issue("Search").await;
    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone();
    let fix = |panel: &Value| (panel["fix"]["name"].clone(), panel["fix"]["statusId"].clone());

    hub.deliver("pull_request", pull(1, "WEB-1 login", "login", "opened", json!({}))).await;
    let panel = hub.admin.get(&format!("/api/issues/{login}")).await["panels"]["github"].clone();
    assert_eq!(fix(&panel), (json!("In Progress"), status("In Progress")), "code exists, not started: start it");

    hub.deliver("pull_request", pull(1, "WEB-1 login", "login", "closed", json!({ "state": "closed", "merged": true }))).await;
    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    let item = code["drift"].as_array().unwrap().iter().find(|item| item["issue"]["key"] == login).unwrap().clone();
    assert_eq!(fix(&item), (json!("Done"), status("Done")), "everything that delivers it is merged");

    hub.admin.patch(&format!("/api/issues/{login}"), json!({ "statusId": item["fix"]["statusId"] })).await;
    let panel = hub.admin.get(&format!("/api/issues/{login}")).await["panels"]["github"].clone();
    assert_eq!((panel["drift"].clone(), panel["fix"].clone()), (json!([]), Value::Null), "the disagreement is gone, and so is the button");

    hub.admin.patch(&format!("/api/issues/{search}"), json!({ "statusId": status("In Progress") })).await;
    hub.deliver("pull_request", pull(2, "WEB-2 search", "search", "closed", json!({ "state": "closed", "merged": true }))).await;
    let panel = hub.admin.get(&format!("/api/issues/{search}")).await["panels"]["github"].clone();
    assert_eq!((panel["drift"].clone(), fix(&panel).0), (json!(["merged_not_done"]), json!("Done")));

    hub.admin.patch(&format!("/api/issues/{search}"), json!({ "statusId": status("Done") })).await;
    hub.deliver("pull_request", pull(3, "WEB-2 follow-up", "more", "opened", json!({}))).await;
    let panel = hub.admin.get(&format!("/api/issues/{search}")).await["panels"]["github"].clone();
    assert_eq!(
        (panel["drift"].clone(), fix(&panel).0),
        (json!(["done_with_open_pr"]), json!("In Progress")),
        "a to-do status would only trade it for \"code exists, not started\""
    );
    hub.admin.patch(&format!("/api/issues/{search}"), json!({ "statusId": panel["fix"]["statusId"] })).await;
    assert_eq!(hub.drift(&search).await, json!([]), "the offered status ends the disagreement");

    // Merged in full, but a partial pull request is still open: Done would leave it open.
    let export = hub.issue("Export").await;
    hub.deliver("pull_request", pull(5, &format!("{export} export"), "export", "closed", json!({ "state": "closed", "merged": true }))).await;
    hub.deliver("pull_request", pull(6, "More export", "export-2", "opened", json!({ "body": format!("Partial: {export} — the PDF") }))).await;
    let panel = hub.admin.get(&format!("/api/issues/{export}")).await["panels"]["github"].clone();
    assert_eq!((panel["drift"].clone(), fix(&panel).0), (json!(["todo_with_code"]), json!("In Progress")));

    // Drift about the code itself is not fixed by a status.
    let stale = json!({ "updated_at": days_ago(10) });
    hub.deliver("pull_request", pull(3, "WEB-2 follow-up", "more", "synchronize", stale)).await;
    let panel = hub.admin.get(&format!("/api/issues/{search}")).await["panels"]["github"].clone();
    assert_eq!((panel["drift"].clone(), panel["fix"].clone()), (json!(["stale_pr"]), Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_in_review_without_a_pull_request_says_so_at_once() {
    let mut hub = Hub::new().await;
    let lonely = hub.issue("Lonely").await;
    let reviewed = hub.issue("Reviewed").await;
    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone();

    // In Review is where the default "pull request opened" rule moves issues.
    hub.admin.patch(&format!("/api/issues/{lonely}"), json!({ "statusId": status("In Review") })).await;
    let panel = hub.admin.get(&format!("/api/issues/{lonely}")).await["panels"]["github"].clone();
    assert_eq!((panel["drift"].clone(), panel["fix"]["name"].clone()), (json!(["review_without_pr"]), json!("In Progress")));
    assert_eq!(hub.admin.search_keys("project = WEB AND drift = review_without_pr").await, [lonely.clone()]);

    hub.admin.patch(&format!("/api/issues/{lonely}"), json!({ "statusId": panel["fix"]["statusId"] })).await;
    assert_eq!(hub.panel_drift(&lonely).await, json!([]), "freshly in progress, the usual few days apply");

    // A pull request to review ends it.
    hub.admin.patch(&format!("/api/issues/{reviewed}"), json!({ "statusId": status("In Review") })).await;
    assert_eq!(hub.panel_drift(&reviewed).await, json!(["review_without_pr"]));
    hub.deliver("pull_request", pull(7, &format!("{reviewed} review me"), "review-me", "opened", json!({}))).await;
    assert_eq!(hub.panel_drift(&reviewed).await, json!([]));

    // Without the rule no status is for review, and the drift goes with it.
    hub.admin.patch(&format!("/api/issues/{lonely}"), json!({ "statusId": status("In Review") })).await;
    assert_eq!(hub.panel_drift(&lonely).await, json!(["review_without_pr"]));
    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    assert_eq!(hub.panel_drift(&lonely).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_can_be_changed_and_a_closing_phrase_works_without_one() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Typos").await;

    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    let triggers: Vec<&str> =
        code["rules"].as_array().unwrap().iter().filter(|rule| !rule["statusId"].is_null()).map(|rule| rule["trigger"].as_str().unwrap()).collect();
    assert_eq!(triggers, ["branch_created", "pr_opened", "pr_merged"], "sensible defaults when the first repository is connected");

    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    hub.deliver("pull_request", pull(1, "Fix typos", "typos", "opened", json!({ "body": "Fixes WEB-1" }))).await;
    assert_eq!(hub.status(&key).await, "To Do", "without rules, opening a pull request moves nothing");

    hub.deliver("pull_request", pull(1, "Fix typos", "typos", "closed", json!({ "body": "Fixes WEB-1", "state": "closed", "merged": true }))).await;
    assert_eq!(hub.status(&key).await, "Done");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_messages_can_comment_log_time_and_move() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Search").await;

    hub.deliver("push", push("main", false, &["WEB-1 #comment Index rebuilt nightly #time 1h 30m #in-review", "no key here"])).await;

    let issue = hub.admin.get(&format!("/api/issues/{key}")).await;

    assert_eq!(issue["comments"][0]["body"], "Index rebuilt nightly");
    assert_eq!(issue["comments"][0]["authorId"], issue["reporterId"], "the commit's e-mail matched a user");
    assert_eq!(issue["spentMinutes"], 90);
    assert_eq!(hub.status(&key).await, "In Review");
    assert_eq!(issue["panels"]["github"]["commits"].as_array().unwrap().len(), 1);

    hub.deliver("push", push("main", false, &["WEB-1 #comment Index rebuilt nightly #time 1h 30m #in-review"])).await;
    assert_eq!(hub.admin.get(&format!("/api/issues/{key}")).await["spentMinutes"], 90, "a commit seen again does nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_see_code() {
    let mut hub = Hub::new().await;

    for summary in ["Open", "Merged", "Plain", "Failing"] {
        hub.issue(summary).await;
    }

    hub.admin.put("/api/m/github/projects/WEB/rules", json!([])).await;
    hub.deliver("pull_request", pull(1, "WEB-1 open", "a", "opened", json!({}))).await;
    hub.deliver("pull_request", pull(2, "WEB-2 merged", "b", "closed", json!({ "state": "closed", "merged": true }))).await;
    hub.deliver("pull_request", pull(4, "WEB-4 failing", "d", "opened", json!({}))).await;
    hub.deliver("status", json!({ "repository": { "full_name": "acme/web" }, "sha": "sha-4", "state": "failure" })).await;

    assert_eq!(hub.admin.search_keys("pr = open ORDER BY key").await, ["WEB-1", "WEB-4"]);
    assert_eq!(hub.admin.search_keys("pr = merged").await, ["WEB-2"]);
    assert_eq!(hub.admin.search_keys("pr is empty").await, ["WEB-3"]);
    assert_eq!(hub.admin.search_keys("pr = none OR checks = failing ORDER BY key").await, ["WEB-3", "WEB-4"]);
    assert_eq!(hub.admin.search_keys("drift = todo_with_code ORDER BY key").await, ["WEB-1", "WEB-2", "WEB-4"]);
    assert_eq!(hub.admin.search_keys("drift = checks_failing").await, ["WEB-4"]);
    assert_eq!(hub.admin.search_keys("drift is empty").await, ["WEB-3"]);
    assert_eq!(hub.admin.get("/api/search?q=pr%20%3D%20sideways").await["error"]["message"], "\"sideways\" is not one of: open, merged, closed");

    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    assert_eq!(code["pulls"].as_array().unwrap().len(), 3);
    assert_eq!(keys(&Value::Array(code["drift"].as_array().unwrap().iter().map(|item| item["issue"].clone()).collect())).len(), 3);
    assert!(hub.admin.get("/api/search/fields").await.as_array().unwrap().iter().any(|field| field["name"] == "drift"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_module_is_gone() {
    let mut hub = Hub::new().await;
    hub.issue("Quiet").await;
    hub.deliver("pull_request", pull(1, "WEB-1 quiet", "a", "opened", json!({}))).await;
    hub.admin.put("/api/admin/modules/github", json!({ "enabled": false })).await;

    assert_eq!(hub.admin.refused(Method::GET, "/api/m/github/projects/WEB", None).await, StatusCode::NOT_FOUND);
    assert_eq!(hub.deliver_as("ping", &json!({}), "z", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(hub.admin.get("/api/issues/WEB-1").await["ext"], json!({}));
    assert_eq!(hub.admin.get("/api/search?q=pr%20%3D%20open").await["error"]["message"], "Unknown field \"pr\"");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_is_merged_closed_and_reopened_from_the_app() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Sync me").await;
    // The other pull requests belong to another issue: one still open keeps a merge from finishing an issue.
    let other = hub.issue("Other").await;
    // 9's head is in a fork; 10's repository deletes head branches on merge by itself; 12's
    // branch is protected; GitHub is down for 11 once it is merged.
    let pull_json = |number: i64| {
        json!({ "number": number, "title": format!("WEB-{} change {number}", if number == 5 { 1 } else { 2 }), "state": "open", "merged": false, "draft": false,
                "mergeable": true, "mergeable_state": if number == 8 { "dirty" } else { "clean" }, "user": { "login": "octocat" },
                "head": { "ref": format!("feature/{number}"), "sha": format!("sha-{number}"), "repo": { "full_name": if number == 9 { "fork/web" } else { "acme/web" } } },
                "base": { "ref": "main" }, "html_url": format!("https://github.com/acme/web/pull/{number}"), "updated_at": "2026-11-12T08:00:00Z" })
    };
    {
        let mut github = hub.github.state();
        github.repository.info =
            json!({ "default_branch": "main", "allow_squash_merge": true, "allow_merge_commit": false, "allow_rebase_merge": true });
        github.repository.pulls = (5..=12).map(pull_json).collect();
        github.repository.branches =
            [5, 6, 7, 8, 11, 12].iter().map(|number| branch(&format!("feature/{number}"), &format!("sha-{number}"))).collect();
        github.repository.protected = vec!["feature/12".to_string()];
        github.repository.pull_commits = json!([]);
        github.repository.check_runs = json!({ "check_runs": [] });
        github.down = vec!["GET /repos/acme/web/pulls/11".to_string()];
    }
    let changes = |hub: &Hub| -> Vec<String> { hub.github.calls().iter().filter(|call| call.method != "GET").map(|call| call.line()).collect() };
    for number in 5..=12 {
        let owner = if number == 5 { &key } else { &other };
        hub.deliver("pull_request", pull(number, &format!("{owner} change {number}"), &format!("feature/{number}"), "opened", json!({}))).await;
    }
    let pulls = hub.admin.get("/api/m/github/projects/WEB").await["pulls"].clone();
    let id = |number: i64| pulls.as_array().unwrap().iter().find(|pull| pull["number"] == number).unwrap()["id"].as_i64().unwrap();

    // The page says what can be done: the repository's methods, squash first, and what blocks a merge.
    let detail = hub.admin.get(&format!("/api/m/github/pulls/{}", id(5))).await;
    assert_eq!(detail["actions"], json!({ "allowed": true, "methods": ["squash", "rebase"], "blocked": null }));
    let conflicted = hub.admin.get(&format!("/api/m/github/pulls/{}", id(8))).await;
    assert_eq!(conflicted["actions"]["blocked"], "It conflicts with the branch it merges into");

    assert_eq!(detail["headSha"], "sha-5", "the head the page shows, which the merge sends back");

    // Merged as squash, only if the head is the one the page showed, then the branch goes.
    let merged = hub
        .admin
        .post(&format!("/api/m/github/pulls/{}/merge", id(5)), json!({ "method": "squash", "deleteBranch": true, "headSha": "sha-5" }))
        .await;
    assert_eq!(merged, json!({ "sha": "m3rg3d", "branchDeleted": true, "branchError": null }));
    assert_eq!(
        changes(&hub)[..2],
        [
            format!(
                "PUT /repos/acme/web/pulls/5/merge {}",
                json!({ "merge_method": "squash", "commit_title": format!("{key} change 5 (#5)"), "sha": "sha-5" })
            ),
            "DELETE /repos/acme/web/git/refs/heads/feature/5".to_string()
        ]
    );
    assert!(hub.github.calls().iter().all(|call| call.authorization.starts_with("Bearer ghs_")), "through the app");
    assert_eq!(hub.status(&key).await, "Done", "the merge rule ran at once");
    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    assert_eq!(code["pulls"].as_array().unwrap().iter().find(|pull| pull["number"] == 5).unwrap()["state"], "merged");
    assert!(hub.admin.get(&format!("/api/m/github/pulls/{}", id(5))).await["actions"].is_null(), "nothing left to do");

    // GitHub's own webhook about the same merge does not run the rule a second time.
    let project = hub.admin.get("/api/projects/WEB").await;
    let in_progress = project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == "In Progress").unwrap()["id"].clone();
    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": in_progress })).await;
    hub.deliver("pull_request", pull(5, &format!("{key} change 5"), "feature/5", "closed", json!({ "state": "closed", "merged": true }))).await;
    assert_eq!(hub.status(&key).await, "In Progress");

    // A merged one cannot be merged again; a stale head is refused by GitHub and said so.
    assert_eq!(
        hub.admin.refused(Method::POST, &format!("/api/m/github/pulls/{}/merge", id(5)), Some(json!({ "method": "squash" }))).await,
        StatusCode::BAD_REQUEST
    );
    // A push after the page was loaded: the stored head may have caught up with GitHub, the page has not.
    let stale = json!({ "method": "rebase", "headSha": "sha-7-before-the-push" });
    assert_eq!(hub.admin.refused(Method::POST, &format!("/api/m/github/pulls/{}/merge", id(7)), Some(stale)).await, StatusCode::CONFLICT);

    // A branch in a fork is left alone, and the merge says why.
    let fork = hub
        .admin
        .post(&format!("/api/m/github/pulls/{}/merge", id(9)), json!({ "method": "squash", "deleteBranch": true, "headSha": "sha-9" }))
        .await;
    assert_eq!(
        (fork["branchDeleted"].clone(), fork["branchError"].clone()),
        (json!(false), json!("The branch is in a fork, which team-hub does not touch"))
    );

    // A branch GitHub already deleted on its own counts as deleted.
    let gone = hub
        .admin
        .post(&format!("/api/m/github/pulls/{}/merge", id(10)), json!({ "method": "squash", "deleteBranch": true, "headSha": "sha-10" }))
        .await;
    assert_eq!((gone["branchDeleted"].clone(), gone["branchError"].clone()), (json!(true), Value::Null));

    // A protected branch GitHub refuses to delete is said to be kept.
    let kept = hub
        .admin
        .post(&format!("/api/m/github/pulls/{}/merge", id(12)), json!({ "method": "squash", "deleteBranch": true, "headSha": "sha-12" }))
        .await;
    assert_eq!(kept["branchDeleted"], false);
    assert!(kept["branchError"].as_str().unwrap().contains("Cannot delete protected branch"), "{kept}");

    // GitHub merged it, then did not answer: still merged, recorded from what is stored, branch kept.
    let quiet = hub
        .admin
        .post(&format!("/api/m/github/pulls/{}/merge", id(11)), json!({ "method": "squash", "deleteBranch": true, "headSha": "sha-11" }))
        .await;
    assert_eq!((quiet["sha"].clone(), quiet["branchDeleted"].clone()), (json!("m3rg3d"), json!(false)));
    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    assert_eq!(code["pulls"].as_array().unwrap().iter().find(|pull| pull["number"] == 11).unwrap()["state"], "merged");

    // Someone who only views the project sees the pull request but may not act on it.
    let (mut viewer, viewer_id) = hub.admin.member("Vera Viewer", "vera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    assert_eq!(viewer.get(&format!("/api/m/github/pulls/{}", id(6))).await["actions"]["allowed"], false);
    assert_eq!(
        viewer.refused(Method::POST, &format!("/api/m/github/pulls/{}/merge", id(6)), Some(json!({ "method": "squash" }))).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        viewer.refused(Method::POST, &format!("/api/m/github/pulls/{}/state", id(6)), Some(json!({ "open": false }))).await,
        StatusCode::FORBIDDEN
    );

    // Closed without merging, then reopened.
    assert_eq!(hub.admin.post(&format!("/api/m/github/pulls/{}/state", id(6)), json!({ "open": false })).await, json!({ "state": "closed" }));
    let state = |code: &Value| code["pulls"].as_array().unwrap().iter().find(|pull| pull["number"] == 6).unwrap()["state"].clone();
    assert_eq!(state(&hub.admin.get("/api/m/github/projects/WEB").await), "closed");
    hub.admin.post(&format!("/api/m/github/pulls/{}/state", id(6)), json!({ "open": true })).await;
    assert_eq!(state(&hub.admin.get("/api/m/github/projects/WEB").await), "open");
    assert!(changes(&hub).contains(&format!("PATCH /repos/acme/web/pulls/6 {}", json!({ "state": "closed" }))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_a_sync_stored_first_still_runs_the_rule() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Synced").await;
    hub.deliver("pull_request", pull(3, &format!("{key} synced"), "synced", "opened", json!({}))).await;
    assert_eq!(hub.status(&key).await, "In Review");

    // A sync stores the merge without running rules (here: a delivery that runs none), then the late webhook comes.
    let merged = json!({ "state": "closed", "merged": true, "merged_at": days_ago(0) });
    hub.deliver("pull_request", pull(3, &format!("{key} synced"), "synced", "edited", merged.clone())).await;
    assert_eq!(hub.status(&key).await, "In Review");
    hub.deliver("pull_request", pull(3, &format!("{key} synced"), "synced", "closed", merged.clone())).await;
    assert_eq!(hub.status(&key).await, "Done", "the webhook still runs the merge rule");

    // Its repetition does not.
    let project = hub.admin.get("/api/projects/WEB").await;
    let status = |name: &str| project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone();
    hub.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": status("In Review") })).await;
    hub.deliver("pull_request", pull(3, &format!("{key} synced"), "synced", "closed", merged)).await;
    assert_eq!(hub.status(&key).await, "In Review");

    // Closed unmerged as only a sync learned it, then reopened: the opening rule runs again.
    let other = hub.issue("Reopened").await;
    hub.deliver("pull_request", pull(4, &format!("{other} reopened"), "reopened", "opened", json!({}))).await;
    hub.admin.patch(&format!("/api/issues/{other}"), json!({ "statusId": status("In Progress") })).await;
    hub.deliver("pull_request", pull(4, &format!("{other} reopened"), "reopened", "edited", json!({ "state": "closed" }))).await;
    hub.deliver("pull_request", pull(4, &format!("{other} reopened"), "reopened", "reopened", json!({}))).await;
    assert_eq!(hub.status(&other).await, "In Review");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_api_backfills_what_webhooks_missed_and_creates_branches() {
    let mut hub = Hub::unclaimed().await;
    hub.issue("Sync me").await;
    hub.issue("Old work").await;
    let repo = hub.web_repo().await;

    assert_eq!(
        hub.admin.refused(Method::POST, &format!("/api/m/github/repos/{repo}/sync"), Some(json!({}))).await,
        StatusCode::CONFLICT,
        "no installation reaches it yet"
    );
    assert_eq!(
        hub.admin.refused(Method::PUT, "/api/m/github/settings", Some(json!({ "apiUrl": "http://evil.example.com" }))).await,
        StatusCode::BAD_REQUEST,
        "the token only ever goes to https or to this machine"
    );

    hub.github.state().reject_tokens = true;
    hub.claim(INSTALLATION).await;
    assert_eq!(hub.admin.refused(Method::POST, &format!("/api/m/github/repos/{repo}/sync"), Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["repos"][0]["syncError"], "GitHub rejected the token");

    hub.github.state().reject_tokens = false;
    let report = hub.admin.post(&format!("/api/m/github/repos/{repo}/sync"), json!({})).await;
    assert_eq!(report, json!({ "pulls": 2, "branches": 2, "commits": 1, "linkedIssues": 2 }));

    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    assert_eq!(code["repos"][0]["defaultBranch"], "trunk");
    assert!(code["repos"][0]["syncError"].is_null());

    let first = hub.admin.get("/api/issues/WEB-1").await;
    let pr = &first["panels"]["github"]["prs"][0];

    assert_eq!((pr["review"].as_str(), pr["checks"].as_str()), (Some("approved"), Some("running")), "the latest review of each person counts");
    assert_eq!(first["panels"]["github"]["branches"][0]["name"], "feature/WEB-1-sync");
    assert_eq!(hub.status("WEB-1").await, "To Do", "a backfill links; it does not replay commands or rules");
    assert_eq!(hub.admin.get("/api/issues/WEB-2").await["ext"]["github"]["prs"][0]["state"], "merged");

    let panel = hub.admin.post("/api/m/github/issues/WEB-2/branch", json!({ "repoId": repo })).await;
    assert_eq!(panel["branches"][0]["name"], "feature/WEB-2-old-work");
    assert_eq!(hub.status("WEB-2").await, "In Progress");
    assert_eq!(
        hub.admin.refused(Method::POST, "/api/m/github/issues/WEB-2/branch", Some(json!({ "repoId": repo, "name": "bad name" }))).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_connected_where_github_can_be_called_is_read_at_once() {
    let mut hub = Hub::start().await;
    let client = &mut hub.admin;
    client.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    client.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Sync me" })).await;

    // Nothing to call GitHub with: connected as typed, nothing tried, nothing failed.
    let code = client.post("/api/m/github/projects/WEB/repos", json!({ "fullName": "acme/web" })).await;
    assert_eq!((code["repos"][0]["defaultBranch"].as_str(), code["repos"][0]["syncError"].is_null()), (Some("main"), true));
    assert_eq!(code["pulls"], json!([]));
    client.delete(&format!("/api/m/github/repos/{}", code["repos"][0]["id"])).await;

    // A token GitHub rejects: still connected, with the reason.
    hub.register().await;
    hub.github.state().reject_tokens = true;
    hub.claim(INSTALLATION).await;
    let code = hub.connect("WEB", "acme/web").await;
    assert_eq!(code["repos"][0]["syncError"], "GitHub rejected the token");
    let client = &mut hub.admin;
    client.delete(&format!("/api/m/github/repos/{}", code["repos"][0]["id"])).await;

    hub.github.state().reject_tokens = false;
    let client = &mut hub.admin;
    let code = client.post("/api/m/github/projects/WEB/repos", json!({ "fullName": "acme/web" })).await;

    assert_eq!(code["repos"][0]["defaultBranch"], "trunk", "the default branch, without waiting for a poll");
    assert!(code["repos"][0]["syncError"].is_null());
    assert_eq!(code["pulls"].as_array().unwrap().iter().map(|pull| pull["number"].as_i64().unwrap()).collect::<Vec<_>>(), [5]);
    assert_eq!(client.get("/api/issues/WEB-1").await["ext"]["github"]["prs"][0]["number"], 5);
    assert_eq!(
        client.get("/api/projects/WEB/repositories").await,
        json!([{ "fullName": "acme/web", "defaultBranch": "trunk", "gitBase": hub.github.url.trim_end_matches('/') }]),
        "what forms offer to work in, and where it is cloned from: the GitHub the app was made on"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_repository_names_the_other_project_only_to_who_may_open_it() {
    let mut admin = Client::new(build_router(test_app(modules())));
    admin.setup(false).await;
    let (mut anna, anna_id) = admin.member("Anna Nowak", "anna@example.com").await;
    admin.post("/api/projects", json!({ "key": "SEC", "name": "Secret", "isPrivate": true })).await;
    admin.post("/api/projects", json!({ "key": "OPS", "name": "Ops", "isPrivate": true })).await;
    admin.put(&format!("/api/projects/OPS/members/{anna_id}"), json!({ "role": "admin" })).await;
    admin.post("/api/m/github/projects/SEC/repos", json!({ "fullName": "acme/web" })).await;

    let (status, refused) = anna.send(Method::POST, "/api/m/github/projects/OPS/repos", Some(json!({ "fullName": "Acme/Web" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"]["message"], "Acme/Web is already connected to another project");

    let (_, refused) = admin.send(Method::POST, "/api/m/github/projects/OPS/repos", Some(json!({ "fullName": "acme/web" }))).await;
    assert_eq!(refused["error"]["message"], "acme/web is already connected to project SEC");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_names_the_branches_of_its_issues_its_own_way() {
    let mut hub = Hub::new().await;
    let key = hub.issue("Login form").await;
    let suggested = |issue: &Value| issue["panels"]["github"]["suggestedBranch"].as_str().unwrap().to_string();

    assert_eq!(suggested(&hub.admin.get(&format!("/api/issues/{key}")).await), "feature/WEB-1-login-form");

    for bad in ["feature/{summary}", "{key} {summary}", "{key}/{who}"] {
        assert_eq!(
            hub.admin.refused(Method::PATCH, "/api/projects/WEB", Some(json!({ "branchPattern": bad }))).await,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }

    hub.admin.patch("/api/projects/WEB", json!({ "branchPattern": " dev/{key}_{summary} " })).await;
    assert_eq!(hub.admin.get("/api/projects/WEB").await["branchPattern"], "dev/{key}_{summary}");
    assert_eq!(suggested(&hub.admin.get(&format!("/api/issues/{key}")).await), "dev/WEB-1_login-form");

    hub.admin.patch("/api/projects/WEB", json!({ "branchPattern": "{type}/{key}-{summary}" })).await;
    assert_eq!(hub.admin.get("/api/projects/WEB").await["branchPattern"], "", "the default is kept as the default");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_shows_code_next_to_issues() {
    let mut client = Client::new(build_router(test_app(modules())));
    client.setup(true).await;

    let code = client.get("/api/m/github/projects/WEB").await;
    let open: Vec<i64> =
        code["pulls"].as_array().unwrap().iter().filter(|pull| pull["state"] == "open").map(|pull| pull["number"].as_i64().unwrap()).collect();

    assert_eq!(code["repos"][0]["fullName"], "acme/sklep-web");
    assert_eq!(open.len(), 5);
    assert_eq!(client.search_keys("project = WEB AND drift = changes_requested").await, ["WEB-9"]);
    assert_eq!(client.search_keys("project = WEB AND drift = checks_failing").await, ["WEB-15"]);
    assert_eq!(client.search_keys("project = WEB AND drift = no_code_yet").await, ["WEB-17"]);
    assert_eq!(client.search_keys("project = WEB AND drift = todo_with_code").await, ["WEB-13"]);

    let dashboard = client.get("/api/dashboard").await;
    assert_eq!(dashboard["ext"]["github"]["pulls"][0]["number"], 57);
    assert_eq!(client.get("/api/issues/WEB-10").await["panels"]["github"]["branches"][0]["name"], "feature/WEB-10-platnosc-blik");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_can_be_opened_for_an_issue_through_the_app() {
    let mut hub = Hub::unclaimed().await;
    let key = hub.issue("Card payments").await;
    let repo = hub.web_repo().await;
    let path = format!("/api/m/github/issues/{key}/pull-request");

    assert_eq!(
        hub.admin.refused(Method::POST, &path, Some(json!({ "repoId": repo, "head": "feature/cards" }))).await,
        StatusCode::CONFLICT,
        "no installation"
    );
    hub.claim(INSTALLATION).await;
    // GitHub opens one only from a branch it has.
    hub.github.state().repository.branches.push(branch("feature/cards", "s-cards"));

    for refused in [
        json!({ "repoId": repo, "head": "bad name" }),
        json!({ "repoId": repo, "head": "main", "base": "main" }),
        json!({ "repoId": 999, "head": "x" }),
    ] {
        assert_eq!(hub.admin.refused(Method::POST, &path, Some(refused.clone())).await, StatusCode::BAD_REQUEST, "{refused}");
    }

    assert_eq!(hub.admin.refused(Method::POST, &path, Some(json!({ "repoId": repo, "head": "nowhere" }))).await, StatusCode::BAD_GATEWAY);
    assert_eq!(hub.status(&key).await, "To Do");

    // Neither the title nor the branch names the issue, so the title gets its key. GitHub numbers
    // it after the pull requests it already has.
    let opened = hub.admin.post(&path, json!({ "repoId": repo, "head": "feature/cards", "title": "Card form", "body": "Adds the form." })).await;
    assert_eq!(
        (&opened["number"], &opened["url"], &opened["title"]),
        (&json!(6), &json!("https://github.com/acme/web/pull/6"), &json!("WEB-1 Card form"))
    );
    assert_eq!(hub.github.calls().last().map(|call| call.authorization.starts_with("Bearer ghs_")), Some(true), "through the app");
    assert_eq!(opened["panel"]["prs"][0]["number"], 6, "{opened}");
    assert_eq!(opened["panel"]["prs"][0]["baseRef"], "main", "the repository's default branch: {opened}");
    assert_eq!(hub.status(&key).await, "In Review", "the project's rule for an opened pull request has run");

    // The webhook that follows says the same and changes nothing.
    hub.deliver("pull_request", pull(6, "WEB-1 Card form", "feature/cards", "opened", json!({}))).await;
    assert_eq!(hub.admin.get(&format!("/api/issues/{key}")).await["panels"]["github"]["prs"].as_array().map(Vec::len), Some(1));

    let (mut viewer, viewer_id) = hub.admin.member("Vera Viewer", "vera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    assert_eq!(viewer.refused(Method::POST, &path, Some(json!({ "repoId": repo, "head": "feature/other" }))).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_sync_reads_every_pull_request_and_later_ones_only_the_new() {
    let mut hub = Hub::new().await;
    hub.issue("Card payments").await;
    // 350 pull requests, newest update first: the oldest, merged two months ago, is on the fourth
    // page. 230 branches, the one of WEB-1 on the last page.
    {
        let mut github = hub.github.state();
        github.repository.pulls = (1..=350)
            .rev()
            .map(|number: i64| {
                let updated = days_ago(if number == 1 { 60 } else { (350 - number) / 24 });
                let title = if number == 1 { "WEB-1 Card payments".to_string() } else { format!("Chore {number}") };

                json!({ "number": number, "title": title, "state": "closed", "merged_at": updated, "user": { "login": "octocat" },
                        "head": { "ref": format!("chore-{number}"), "sha": format!("s{number}") }, "base": { "ref": "trunk" },
                        "html_url": format!("https://github.com/acme/web/pull/{number}"), "updated_at": updated })
            })
            .collect();
        github.repository.branches = (1..=229)
            .map(|n| format!("chore/{n:03}"))
            .chain(["feature/WEB-1-cards".to_string()])
            .map(|name| branch(&name, &format!("b-{name}")))
            .collect();
        github.repository.commits = Vec::new();
    }
    let pages = |hub: &Hub| hub.github.calls().iter().filter(|call| call.method == "GET" && call.path == "/repos/acme/web/pulls").count();
    let repo = hub.web_repo().await;

    let report = hub.admin.post(&format!("/api/m/github/repos/{repo}/sync"), json!({})).await;

    assert_eq!(report["pulls"], 350);
    assert_eq!(report["branches"], 230, "every page of branches");
    assert_eq!(
        hub.admin.get("/api/issues/WEB-1").await["panels"]["github"]["branches"][0]["name"],
        "feature/WEB-1-cards",
        "one past the first hundred is linked"
    );
    assert_eq!(pages(&hub), 4, "every page, the last one short");
    assert_eq!(
        hub.admin.get("/api/issues/WEB-1").await["ext"]["github"]["prs"][0]["state"],
        "merged",
        "a merged pull request two months old is linked"
    );

    hub.github.forget_calls();
    hub.admin.post(&format!("/api/m/github/repos/{repo}/sync"), json!({})).await;

    assert_eq!(pages(&hub), 1, "the first page already reaches back past the previous sync");
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_check_out_the_repository_connected_in_the_github_settings() {
    let mut hub = Hub::new().await;
    let settings = hub.admin.get("/api/m/e2e/projects/WEB/settings").await;
    assert_eq!((settings["repo"].clone(), settings["projectRepo"].clone()), (json!(null), json!("acme/web")));

    let job = hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({})).await;
    assert_eq!((job["repo"].as_str(), job["ref"].as_str()), (Some("acme/web"), Some("main")), "an empty test repository follows the GitHub settings");

    // The repository's own default branch, once known, until the test settings are saved.
    let repo = hub.web_repo().await;
    hub.admin.post(&format!("/api/m/github/repos/{repo}/sync"), json!({})).await;
    assert_eq!(hub.admin.get("/api/m/e2e/projects/WEB/settings").await["ref"], "trunk");
    assert_eq!(hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({})).await["ref"], "trunk");

    // No GitHub App installation reaches it here: kept for people's own runners (TEAM-96).
    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/e2e-suite", "ownRunnersOnly": true })).await;
    assert_eq!(hub.admin.post("/api/m/e2e/projects/WEB/jobs", json!({})).await["repo"], "acme/e2e-suite", "one typed here wins");

    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": null })).await;
    hub.admin.put("/api/projects/WEB/modules/github", json!({ "enabled": false })).await;
    assert_eq!(hub.admin.get("/api/m/e2e/projects/WEB/settings").await["projectRepo"], json!(null), "not from a module switched off here");
    assert_eq!(hub.admin.refused(Method::POST, "/api/m/e2e/projects/WEB/jobs", Some(json!({}))).await, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_has_a_page_of_its_own() {
    let mut hub = Hub::new().await;
    hub.issue("Sync me").await;
    hub.deliver("pull_request", pull(5, "WEB-1 Sync me", "feature/sync", "opened", json!({ "body": "Reads the catalog." }))).await;
    let id = hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["id"].as_i64().unwrap();
    let path = format!("/api/m/github/pulls/{id}");

    // Without an installation reaching the repository, what is stored is shown without GitHub.
    hub.admin.delete(&format!("/api/m/github/app/installations/{INSTALLATION}")).await;
    let offline = hub.admin.get(&path).await;
    assert_eq!(
        (offline["pr"]["number"].as_i64(), offline["body"].as_str(), offline["pr"]["projectKey"].as_str()),
        (Some(5), Some("Reads the catalog."), Some("WEB"))
    );
    assert_eq!(offline["pr"]["issueKeys"], json!(["WEB-1"]));
    assert!(offline["commitsError"].is_string() && offline["commitsError"] == offline["checksError"], "{offline}");
    assert_eq!(offline["commits"], json!([]));

    hub.claim(INSTALLATION).await;
    let live = hub.admin.get(&path).await;
    assert!(live["commitsError"].is_null() && live["checksError"].is_null(), "{live}");
    assert_eq!(live["commits"][0]["sha"], "c5a");
    assert_eq!(live["commits"][0]["message"], "WEB-1 Sync the catalog");
    assert_eq!(live["commits"][0]["authorLogin"], "octocat");
    let runs: Vec<(&str, &str)> =
        live["checkRuns"].as_array().unwrap().iter().map(|run| (run["name"].as_str().unwrap(), run["state"].as_str().unwrap())).collect();
    assert_eq!(runs, [("test", "passing"), ("lint", "running")]);

    let files = hub.admin.get(&format!("{path}/files")).await;
    assert_eq!(files["truncated"], false);
    assert_eq!(files["files"][0]["path"], "src/catalog.rs");
    assert_eq!((files["files"][0]["additions"].as_i64(), files["files"][0]["deletions"].as_i64()), (Some(2), Some(1)));
    assert!(files["files"][0]["patch"].as_str().unwrap().starts_with("@@ -1,2 +1,3 @@"));
    assert_eq!(
        (&files["files"][1]["change"], &files["files"][1]["previousPath"], &files["files"][1]["omitted"]),
        (&json!("renamed"), &json!("old.png"), &json!("no_content_change"))
    );

    assert_eq!(hub.admin.refused(Method::GET, "/api/m/github/pulls/999999", None).await, StatusCode::NOT_FOUND);
    assert_eq!(hub.admin.refused(Method::GET, "/api/m/github/pulls/999999/files", None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_requests_page_shows_its_comments_and_reviews_read_from_github() {
    let mut hub = Hub::new().await;
    hub.issue("Sync me").await;
    hub.deliver("pull_request", pull(5, "WEB-1 Sync me", "feature/sync", "opened", json!({}))).await;
    let id = hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["id"].as_i64().unwrap();
    let path = format!("/api/m/github/pulls/{id}/conversation");
    let said = |read: &Value| -> Vec<(String, String, String)> {
        read["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let text = |field: &str| entry[field].as_str().unwrap_or_default().to_string();
                (text("kind"), text("author"), text("body"))
            })
            .collect()
    };
    let line = |kind: &str, author: &str, body: &str| (kind.to_string(), author.to_string(), body.to_string());

    // Read live with the installation's token: the comments and the reviews, oldest first, as one list.
    hub.github.forget_calls();
    let read = hub.admin.get(&path).await;
    assert_eq!((read["error"].clone(), read["truncated"].clone()), (Value::Null, json!(false)), "{read}");
    assert_eq!(
        said(&read),
        [
            line("comment", "octocat", "Ready for a look."),
            line("changes_requested", "a", "The cache is never cleared."),
            line("comment", "octocat", "Cleared on **every** sync now."),
            line("approved", "a", ""),
        ],
        "a review holding only comments on lines of the diff is not part of the conversation"
    );
    assert_eq!(read["entries"][1]["at"], "2026-11-12T09:00:00.000Z");
    assert_eq!(read["entries"][0]["avatarUrl"], "https://avatars.example/octocat");
    assert_eq!(read["entries"][1]["url"], "https://github.com/acme/web/pull/5#pullrequestreview-1");
    let asked: Vec<String> = hub.github.calls().iter().map(|call| format!("{} {}?{}", call.method, call.path, call.query)).collect();
    assert_eq!(asked, ["GET /repos/acme/web/issues/5/comments?per_page=100&page=1", "GET /repos/acme/web/pulls/5/reviews?per_page=100&page=1"]);
    assert!(hub.github.calls().iter().all(|call| call.authorization.starts_with("Bearer ghs_")), "through the app");

    // Whoever sees the project sees it, also with no right to act on the pull request.
    let (mut viewer, viewer_id) = hub.admin.member("Vera Viewer", "vera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    assert_eq!(said(&viewer.get(&path).await), said(&read));

    // Somebody who does not see the project gets what a pull request that does not exist gets.
    hub.admin.patch("/api/projects/WEB", json!({ "isPrivate": true })).await;
    let (mut outsider, _) = hub.admin.member("Olaf Outsider", "olaf@example.com").await;
    assert_eq!(outsider.refused(Method::GET, &path, None).await, StatusCode::NOT_FOUND);
    assert_eq!(said(&viewer.get(&path).await).len(), 4, "a member of the private project still does");
    assert_eq!(hub.admin.refused(Method::GET, "/api/m/github/pulls/999999/conversation", None).await, StatusCode::NOT_FOUND);

    // A review with a summary but no verdict is part of it.
    let reviews = hub.github.state().repository.reviews.clone();
    hub.github.state().repository.reviews = json!([{ "user": { "login": "b" }, "state": "COMMENTED", "body": "Looks fine overall", "submitted_at": "2026-11-12T09:30:00Z" }]);
    assert_eq!(
        said(&hub.admin.get(&path).await),
        [
            line("comment", "octocat", "Ready for a look."),
            line("commented", "b", "Looks fine overall"),
            line("comment", "octocat", "Cleared on **every** sync now."),
        ]
    );
    hub.github.state().repository.reviews = reviews;

    // GitHub failing on the reviews: the comments are shown, and the page is told why the rest is not.
    hub.github.state().down.push("GET /repos/acme/web/pulls/5/reviews".to_string());
    let half = hub.admin.get(&path).await;
    assert_eq!(said(&half), [line("comment", "octocat", "Ready for a look."), line("comment", "octocat", "Cleared on **every** sync now.")]);
    assert!(half["error"].as_str().unwrap().starts_with("GitHub answered 502 to GET /repos/acme/web/pulls/5/reviews"), "{half}");
    hub.github.state().down.clear();

    // GitHub failing on the comments: the reviews are shown, and the page is told why the rest is not.
    hub.github.state().down.push("GET /repos/acme/web/issues/5/comments".to_string());
    let half = hub.admin.get(&path).await;
    assert_eq!(said(&half), [line("changes_requested", "a", "The cache is never cleared."), line("approved", "a", "")]);
    assert!(half["error"].as_str().unwrap().starts_with("GitHub answered 502 to GET /repos/acme/web/issues/5/comments"), "{half}");
    hub.github.state().down.clear();

    // Without an installation reaching the repository nothing is asked, and the answer says why.
    hub.admin.delete(&format!("/api/m/github/app/installations/{INSTALLATION}")).await;
    hub.github.forget_calls();
    let offline = hub.admin.get(&path).await;
    assert_eq!(
        (offline["entries"].clone(), offline["error"].clone()),
        (json!([]), json!("No GitHub App installation of this organization reaches acme/web"))
    );
    assert!(hub.github.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_conversation_is_read_page_by_page_up_to_300_comments() {
    let mut hub = Hub::new().await;
    hub.issue("Sync me").await;
    hub.deliver("pull_request", pull(5, "WEB-1 Sync me", "feature/sync", "opened", json!({}))).await;
    let id = hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["id"].as_i64().unwrap();
    let path = format!("/api/m/github/pulls/{id}/conversation");
    // Comment n is written n × 20 s after 08:00, so comment 300 at 09:40 comes after the request for
    // changes at 09:00 and before the approval at 11:00.
    let comments = |count: usize| -> Value {
        json!((1..=count)
            .map(|n| {
                let at = n * 20;
                json!({ "user": { "login": "octocat" }, "body": format!("comment {n}"), "created_at": format!("2026-11-12T{:02}:{:02}:{:02}Z", 8 + at / 3600, at % 3600 / 60, at % 60) })
            })
            .collect::<Vec<_>>())
    };
    let comments_asked = |hub: &Hub| -> Vec<String> {
        hub.github.calls().iter().filter(|call| call.path.ends_with("/comments")).map(|call| call.query.clone()).collect()
    };
    let kinds = |read: &Value| -> Vec<String> { read["entries"].as_array().unwrap().iter().map(|entry| entry["kind"].as_str().unwrap().to_string()).collect() };

    // More than 300: three pages and one item past them; nothing said after comment 300 is shown.
    hub.github.state().repository.issue_comments = comments(301);
    hub.github.forget_calls();
    let read = hub.admin.get(&path).await;
    assert_eq!(comments_asked(&hub), ["per_page=100&page=1", "per_page=100&page=2", "per_page=100&page=3", "per_page=1&page=301"]);
    assert_eq!(read["truncated"], json!(true));
    let said = kinds(&read);
    assert_eq!((said.len(), said.iter().filter(|kind| *kind == "comment").count()), (301, 300), "{said:?}");
    assert!(said.contains(&"changes_requested".to_string()));
    assert!(!said.contains(&"approved".to_string()), "the approval came after comments that were not read");
    assert_eq!(read["entries"][300]["body"], "comment 300");

    // Exactly 300: nothing past them, so all of it is shown.
    hub.github.state().repository.issue_comments = comments(300);
    hub.github.forget_calls();
    let read = hub.admin.get(&path).await;
    assert_eq!(comments_asked(&hub).len(), 4);
    assert_eq!(read["truncated"], json!(false));
    assert_eq!(kinds(&read).last().map(String::as_str), Some("approved"));

    // 150: a full page and a half, then the reading stops.
    hub.github.state().repository.issue_comments = comments(150);
    hub.github.forget_calls();
    let read = hub.admin.get(&path).await;
    assert_eq!(comments_asked(&hub), ["per_page=100&page=1", "per_page=100&page=2"]);
    assert_eq!((read["truncated"].clone(), kinds(&read).len()), (json!(false), 152));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_names_only_issues_and_people_of_its_own_organization() {
    let mut hub = Hub::new().await;
    let app = hub.app.clone();
    let (mut other, _) = common::other_org(&app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    other.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let theirs = other.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Secret plan" })).await["key"].as_str().unwrap().to_string();
    let ours = hub.issue("Search").await;

    // A commit in organization 1's repository by somebody whose e-mail is organization 2's.
    let commit = |id: &str, message: &str| {
        json!({
            "id": id, "message": message, "timestamp": "2026-11-12T11:00:00+01:00", "url": format!("https://github.com/acme/web/commit/{id}"),
            "author": { "name": "Olga", "email": "olga@other.example" },
        })
    };
    let payload = json!({
        "ref": "refs/heads/main", "created": false, "deleted": false, "after": "abc", "repository": { "full_name": "acme/web" },
        "commits": [commit("c1", &format!("{theirs} #comment Moved by A #done")), commit("c2", &format!("{ours} #comment Written by Olga"))],
    });
    hub.deliver("push", payload).await;

    let their_issue = other.get(&format!("/api/issues/{theirs}")).await;
    assert_eq!(their_issue["comments"], json!([]), "another company's key in a commit is just text");
    assert_eq!(their_issue["panels"]["github"]["commits"].as_array().map(Vec::len).unwrap_or(0), 0);
    assert!(their_issue["resolvedAt"].is_null(), "nor does it finish the issue");

    let our_issue = hub.admin.get(&format!("/api/issues/{ours}")).await;
    assert_eq!(our_issue["comments"][0]["body"], "Written by Olga");
    assert_eq!(our_issue["comments"][0]["authorId"], Value::Null, "an e-mail of another company's person matches nobody here");

    // Organization 1's repository and pull request, asked about from organization 2, answer like
    // ones that do not exist.
    hub.deliver("pull_request", pull(7, &format!("{ours} search"), "feature/search", "opened", json!({}))).await;
    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    let (repo, pr) = (code["repos"][0]["id"].as_i64().unwrap(), code["pulls"][0]["id"].as_i64().unwrap());
    for (method, path) in [
        (Method::POST, format!("/api/m/github/repos/{repo}/sync")),
        (Method::DELETE, format!("/api/m/github/repos/{repo}")),
        (Method::GET, format!("/api/m/github/pulls/{pr}")),
        (Method::GET, format!("/api/m/github/pulls/{pr}/files")),
        (Method::GET, format!("/api/m/github/pulls/{pr}/conversation")),
        (Method::POST, format!("/api/m/github/pulls/{pr}/state")),
    ] {
        let body = (method != Method::GET).then(|| json!({ "state": "closed" }));
        let theirs = other.send(method.clone(), &path, body.clone()).await;
        let nowhere = other.send(method, &path.replace(&format!("/{repo}"), "/9999").replace(&format!("/{pr}"), "/9999"), body).await;
        assert_eq!(theirs, nowhere, "{path}");
    }

    // A person in both companies sees in organization 1 only organization 1's pull requests.
    let admin = hub.admin.get("/api/bootstrap").await["user"]["id"].as_i64().unwrap();
    common::join_org(&app, 2, admin);
    other.post("/api/m/github/projects/OTH/repos", json!({ "fullName": "acme/other" })).await;
    app.db
        .write(|tx| {
            tx.execute("UPDATE user SET github_login = 'octocat' WHERE id = ?1", [admin])?;
            tx.execute(
                "INSERT INTO gh_pr (repo_id, number, title, state, author, head_ref, base_ref, url, updated_at)
                 SELECT id, 99, 'Their plan', 'open', 'octocat', 'x', 'main', 'https://github.com/acme/other/pull/99', '2026-12-01' FROM gh_repo WHERE name = 'other'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let numbers: Vec<Value> =
        hub.admin.get("/api/dashboard").await["ext"]["github"]["pulls"].as_array().unwrap().iter().map(|pull| pull["number"].clone()).collect();
    assert_eq!(numbers, vec![json!(7)]);
}

/// Each call of the last sync as "METHOD path status", with "?" after the path when it was
/// conditional.
fn answered(hub: &Hub) -> Vec<String> {
    hub.github
        .calls()
        .iter()
        .map(|call| format!("{} {}{} {}", call.method, call.path, if call.if_none_match.is_empty() { "" } else { "?" }, call.status))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_after_the_first_asks_github_only_for_what_changed() {
    let mut hub = Hub::new().await;
    hub.issue("Sync me").await;
    let repo = hub.web_repo().await;
    let sync = format!("/api/m/github/repos/{repo}/sync");

    hub.github.forget_calls();
    let first = hub.admin.post(&sync, json!({})).await;
    assert_eq!(
        answered(&hub),
        [
            "GET /repos/acme/web 200",
            "GET /repos/acme/web/pulls 200",
            "GET /repos/acme/web/commits/s5/check-runs 200",
            "GET /repos/acme/web/pulls/5/reviews 200",
            "GET /repos/acme/web/branches 200",
            "GET /repos/acme/web/commits 200",
        ],
        "nothing is held before the first sync"
    );
    let code = hub.admin.get("/api/issues/WEB-1").await["ext"]["github"].clone();

    hub.github.forget_calls();
    let second = hub.admin.post(&sync, json!({})).await;
    assert_eq!(
        answered(&hub),
        [
            "GET /repos/acme/web? 304",
            "GET /repos/acme/web/pulls? 304",
            "GET /repos/acme/web/commits/s5/check-runs? 304",
            "GET /repos/acme/web/pulls/5/reviews? 304",
            "GET /repos/acme/web/branches? 304",
            "GET /repos/acme/web/commits 200",
        ],
        "commits are read since the last sync, an address no answer is held for"
    );
    assert_eq!((&second["pulls"], &second["branches"]), (&first["pulls"], &first["branches"]), "the held answers are read again");
    assert_eq!(hub.admin.get("/api/issues/WEB-1").await["ext"]["github"], code, "and nothing changes");
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["repos"][0]["defaultBranch"], "trunk");

    // A new review changes that answer alone; it is read in full and taken in.
    hub.github.state().repository.reviews = json!([{ "user": { "login": "b" }, "state": "CHANGES_REQUESTED" }]);
    hub.github.forget_calls();
    hub.admin.post(&sync, json!({})).await;
    assert!(answered(&hub).contains(&"GET /repos/acme/web/pulls/5/reviews? 200".to_string()), "{:?}", answered(&hub));
    assert_eq!(answered(&hub).iter().filter(|call| call.ends_with(" 304")).count(), 4);
    assert_eq!(hub.admin.get("/api/issues/WEB-1").await["ext"]["github"]["prs"][0]["review"], "changes_requested");

    // A pull request updated on GitHub changes the first page of the list.
    hub.github.state().repository.pulls[0]["title"] = json!("WEB-1 Sync me again");
    hub.github.state().repository.pulls[0]["updated_at"] = json!(chrono::Utc::now().to_rfc3339());
    hub.github.forget_calls();
    hub.admin.post(&sync, json!({})).await;
    assert!(answered(&hub).contains(&"GET /repos/acme/web/pulls? 200".to_string()), "{:?}", answered(&hub));
    assert_eq!(hub.admin.get("/api/issues/WEB-1").await["ext"]["github"]["prs"][0]["title"], "WEB-1 Sync me again");
}

/// The sync reads a review that only comments as GitHub lists it: shown while no verdict stands,
/// never over one, also when the same reviewer commented after approving (TEAM-127).
#[tokio::test(flavor = "multi_thread")]
async fn a_sync_shows_a_review_that_only_comments_but_keeps_a_verdict_over_it() {
    let mut hub = Hub::new().await;
    hub.issue("Sync me").await;
    let repo = hub.web_repo().await;
    let sync = format!("/api/m/github/repos/{repo}/sync");
    let review = |login: &str, state: &str, at: &str| json!({ "user": { "login": login }, "state": state, "body": "", "submitted_at": at });

    hub.github.state().repository.reviews = json!([review("pullfrog", "COMMENTED", "2026-12-11T10:00:00Z")]);
    hub.admin.post(&sync, json!({})).await;
    assert_eq!(review_on(&mut hub, "WEB-1").await, "commented");
    assert_eq!(development(&mut hub, "WEB-1").await["prs"][0]["review"], "commented");

    hub.github.state().repository.reviews =
        json!([review("a", "APPROVED", "2026-12-11T10:00:00Z"), review("a", "COMMENTED", "2026-12-11T10:05:00Z"), review("pullfrog", "COMMENTED", "2026-12-11T10:06:00Z")]);
    hub.admin.post(&sync, json!({})).await;
    assert_eq!(review_on(&mut hub, "WEB-1").await, "approved", "approved, then commented: approved");

    hub.github.state().repository.reviews = json!([review("pullfrog", "COMMENTED", "2026-12-11T10:00:00Z"), review("a", "CHANGES_REQUESTED", "2026-12-11T10:05:00Z")]);
    hub.admin.post(&sync, json!({})).await;
    assert_eq!(review_on(&mut hub, "WEB-1").await, "changes_requested");

    hub.github.state().repository.reviews = json!([review("octocat", "COMMENTED", "2026-12-11T10:00:00Z")]);
    hub.admin.post(&sync, json!({})).await;
    assert_eq!(review_on(&mut hub, "WEB-1").await, "pending", "the author's own comments are no review");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_used_up_rate_limit_stops_the_sync_and_nothing_is_called_until_it_fills_up() {
    let mut hub = Hub::new().await;
    let repo = hub.web_repo().await;
    let sync = format!("/api/m/github/repos/{repo}/sync");
    hub.github.state().throttled = vec![("GET /repos/acme/web/pulls".to_string(), Throttle::Exhausted)];

    hub.github.forget_calls();
    assert_eq!(hub.admin.refused(Method::POST, &sync, Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert_eq!(answered(&hub), ["GET /repos/acme/web 200", "GET /repos/acme/web/pulls 403"], "nothing after the refusal");
    let error = hub.admin.get("/api/m/github/projects/WEB").await["repos"][0]["syncError"].as_str().unwrap().to_string();
    assert!(error.starts_with("GitHub's rate limit is used up until "), "said as a rate limit, not a permission: {error}");

    // GitHub would answer now, but its limit has not filled up yet.
    hub.github.state().throttled.clear();
    hub.github.forget_calls();
    assert_eq!(hub.admin.refused(Method::POST, &sync, Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert!(hub.github.calls().is_empty(), "{:?}", answered(&hub));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_secondary_rate_limit_is_waited_out_and_a_long_one_given_up_on() {
    let mut hub = Hub::new().await;
    let repo = hub.web_repo().await;
    let sync = format!("/api/m/github/repos/{repo}/sync");
    hub.github.state().throttled = vec![("GET /repos/acme/web/branches".to_string(), Throttle::RetryAfter(1))];

    hub.github.forget_calls();
    let started = Instant::now();
    let report = hub.admin.post(&sync, json!({})).await;
    assert!(started.elapsed() >= Duration::from_secs(1), "waited as long as GitHub asked");
    assert_eq!(report["branches"], 2);
    let branches: Vec<String> = answered(&hub).into_iter().filter(|call| call.contains("/branches")).collect();
    assert_eq!(branches, ["GET /repos/acme/web/branches 429", "GET /repos/acme/web/branches 200"]);

    hub.github.state().throttled = vec![("GET /repos/acme/web/branches".to_string(), Throttle::RetryAfter(3600))];
    hub.github.forget_calls();
    let started = Instant::now();
    assert_eq!(hub.admin.refused(Method::POST, &sync, Some(json!({}))).await, StatusCode::BAD_GATEWAY);
    assert!(started.elapsed() < Duration::from_secs(10), "an hour is not waited out");
    assert_eq!(answered(&hub).iter().filter(|call| call.contains("/branches")).count(), 1, "nor asked again");
    let error = hub.admin.get("/api/m/github/projects/WEB").await["repos"][0]["syncError"].as_str().unwrap().to_string();
    assert!(error.starts_with("GitHub's rate limit is used up until "), "{error}");
}
