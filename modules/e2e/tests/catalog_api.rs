//! The tests of a branch before they run (`docs/e2e-jobs.md` → "Listing a branch's tests"):
//! the branches GitHub lists for the person, a list job only a runner that can list is handed,
//! and the catalog it leaves behind, kept per commit.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use axum::http::{Method, StatusCode};
use common::{person, project, test_app, Client};
use hub_app::app::set_setting;
use hub_app::services::personal_keys;
use hub_app::{Actor, App, Module};
use hub_core::Role;
use hub_mod_e2e::branches::API_URL_SETTING;
use hub_mod_e2e::E2eModule;
use serde_json::{json, Value};

const REAL_REPORT: &str = include_str!("fixtures/report-real.trimmed.json");
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
/// What `npx e2e list --reporter json` printed for team-hub's own suite (e2e 0.26.1).
const REAL_LISTING: &str = include_str!("fixtures/list-real.json");

struct Hub {
    app: App,
    dev: Client,
    runner: Client,
}

async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/shop", "directory": "e2e" })).await;

    Hub { app, dev, runner }
}

fn claim(kinds: Option<&[&str]>) -> Value {
    let mut body = json!({ "runnerId": "runner-1", "runnerName": "Cloud runner" });

    if let Some(kinds) = kinds {
        body["kinds"] = json!(kinds);
    }

    body
}

fn pair(file: &str, title_path: &[&str], target: &str) -> Value {
    json!({
        "id": format!("{file}{title_path:?}{target}"),
        "file": file,
        "title": title_path.last(),
        "titlePath": title_path,
        "kind": "test",
        "tags": ["smoke"],
        "source": { "file": file, "line": 12, "column": 3 },
        "sessions": [],
        "target": target,
        "agent": "default",
        "disposition": "run"
    })
}

#[tokio::test]
async fn a_runner_that_names_no_kinds_is_never_handed_a_list_job() {
    let hub = hub().await;
    let asked = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "feature/cart", "sha": SHA })).await;
    let job = &asked["job"];

    assert_eq!(job["kind"], "list");
    assert_eq!(job["ref"], SHA, "a picked branch is listed at the commit it pointed at");
    assert_eq!(job["branch"], "feature/cart");
    assert!(asked["catalog"].is_null());

    // An older runner would take a list job for a run of the whole suite.
    assert!(hub.runner.post("/jobs/claim", claim(None)).await.is_null());
    assert!(hub.runner.post("/jobs/claim", claim(Some(&["run"]))).await.is_null());

    // Nor would one that lists the settings' folder instead of finding the suites on the commit.
    assert!(hub.runner.post("/jobs/claim", claim(Some(&["run", "list"]))).await.is_null());

    let claimed = hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
    assert_eq!(claimed["job"]["id"], job["id"]);
}

#[tokio::test]
async fn asking_twice_for_a_commit_waits_for_the_same_job() {
    let hub = hub().await;
    let first = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA })).await;
    let second = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA })).await;

    assert_eq!(first["job"]["id"], second["job"]["id"]);
    assert_eq!(hub.dev.get("/projects/WEB/jobs").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_list_job_sent_to_one_runner_is_not_the_one_the_queue_waits_for() {
    let hub = hub().await;
    // The runner says it is there, a service rather than somebody's computer, so a job can be
    // sent to it by name.
    let mut service = claim(Some(&["run", "list", "suites"]));
    service["interactive"] = json!(false);
    assert!(hub.runner.post("/jobs/claim", service).await.is_null());

    let queued = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA })).await["job"].clone();
    let pinned = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA, "onRunner": "runner-1" })).await["job"].clone();
    let again = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA, "onRunner": "runner-1" })).await["job"].clone();

    assert_ne!(queued["id"], pinned["id"], "a runner picked after the list was asked for gets a job of its own");
    assert_eq!(pinned["onRunner"], "runner-1");
    assert_eq!(again["id"], pinned["id"]);
}

#[tokio::test]
async fn the_tests_a_runner_lists_are_kept_for_the_commit_with_what_reports_said() {
    let hub = hub().await;

    // A report already knows one test; the listing has it and a test only this branch has.
    let (status, _) = hub.dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), REAL_REPORT.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    let page = hub.dev.get("/projects/WEB").await;
    let known = page["tests"].as_array().unwrap().iter().find(|test| test["status"] == "passed").expect("a test that passed").clone();
    let (file, title) = (known["file"].as_str().unwrap(), known["title"].as_str().unwrap());
    let path: Vec<&str> = title.split(" > ").collect();

    let job = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "feature/cart", "sha": SHA })).await["job"]["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;

    let listing = json!({ "pairs": [
        pair(file, &path, "chromium"),
        pair(file, &path, "webkit"),
        pair("tests/cart/new.e2e.ts", &["Cart", "only on this branch"], "chromium"),
    ]});
    let (status, refused) = hub.runner.send(Method::POST, &format!("/jobs/{job}/catalog"), Some(listing.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "the commit comes first: {refused}");

    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "step": "listing", "commit": SHA })).await;
    assert_eq!(hub.runner.post(&format!("/jobs/{job}/catalog"), listing).await["tests"], 2);
    assert_eq!(hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await["state"], "succeeded");

    let state = hub.dev.get(&format!("/projects/WEB/catalog?sha={SHA}")).await;
    let tests = state["catalog"]["tests"].as_array().unwrap();
    assert_eq!(state["catalog"]["gitRef"], "feature/cart");
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["title"], title);
    assert_eq!(tests[0]["targets"], json!(["chromium", "webkit"]));
    assert_eq!(tests[0]["status"], "passed");
    assert_eq!(tests[1]["title"], "Cart > only on this branch");
    assert!(tests[1]["status"].is_null());

    // The next person who picks that commit gets the list at once, with no job.
    let again = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "feature/cart", "sha": SHA })).await;
    assert_eq!(again["catalog"]["tests"].as_array().unwrap().len(), 2);
    assert!(again["job"].is_null());
}

#[tokio::test]
async fn a_list_job_that_sends_no_tests_fails_and_a_run_takes_the_branch_name() {
    let hub = hub().await;
    let job = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA })).await["job"]["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;

    let ended = hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(ended["error"], "the runner finished without sending the tests it found");

    let run = hub.dev.post("/projects/WEB/jobs", json!({ "ref": SHA, "branch": "feature/cart", "filter": "tests/cart" })).await;
    assert_eq!(run["kind"], "run");
    assert_eq!(run["branch"], "feature/cart");
    let id = run["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;

    let (status, value) =
        hub.runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), REAL_REPORT.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let detail = hub.dev.get(&format!("/runs/{}", value["run"]["id"])).await;
    assert_eq!(detail["run"]["branch"], "feature/cart", "the run shows the branch, not the commit it was pinned to");
}

#[tokio::test]
async fn what_e2e_list_really_prints_is_taken_as_it_is() {
    let hub = hub().await;
    let job = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "main", "sha": SHA })).await["job"]["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "step": "listing", "commit": SHA })).await;

    let (status, stored) =
        hub.runner.send_raw(Method::POST, &format!("/jobs/{job}/catalog"), Some("application/json"), REAL_LISTING.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["tests"], 11);

    let tests = hub.dev.get(&format!("/projects/WEB/catalog?sha={SHA}")).await["catalog"]["tests"].as_array().unwrap().clone();
    let setup = tests.iter().find(|test| test["file"] == "tests/auth.setup.e2e.ts").expect("the setup");
    assert_eq!(setup["setup"], true);
    let agent = tests.iter().find(|test| test["title"] == "Agent example > an agent comments on an issue").expect("the agent test");
    assert_eq!(agent["skipped"], "no model is configured (set E2E_AGENT_MODEL)");
    assert_eq!(agent["line"], 9);
}

/// A stand-in for GitHub's API: answers each request with what `answer` returns for its path.
fn github(answer: impl Fn(&str) -> (u16, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();

            let mut authorized = false;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
                authorized |= header.eq_ignore_ascii_case("authorization: Bearer ghp_daria\r\n");
            }

            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, body) = match authorized {
                true => answer(&path),
                false => (401, "{}".to_string()),
            };
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    address
}

fn branch_page(names: impl Iterator<Item = String>) -> String {
    serde_json::to_string(&names.map(|name| json!({ "name": name, "commit": { "sha": format!("sha-of-{name}") } })).collect::<Vec<_>>()).unwrap()
}

#[tokio::test]
async fn branches_are_listed_with_the_persons_own_key_the_default_first() {
    let hub = hub().await;

    let without = hub.dev.get("/projects/WEB/branches").await;
    assert_eq!(without["available"], false, "no key, no list: the ref is typed");

    let api = github(|path| match path {
        "/repos/acme/shop" => (200, json!({ "default_branch": "main" }).to_string()),
        "/repos/acme/shop/branches?per_page=100&page=1" => (200, branch_page((0..100).map(|n| format!("feature/{n:03}")))),
        "/repos/acme/shop/branches?per_page=100&page=2" => (200, branch_page(["main".to_string(), "fix/a".to_string()].into_iter())),
        _ => (404, "{}".to_string()),
    });
    hub.app.write(Actor::system("test"), |tx| set_setting(tx, API_URL_SETTING, &api)).unwrap();
    // Keys are stored by a person signed in, not through an API token.
    let signed_in = hub_app::AuthUser { via_token: false, ..hub.dev.user.clone() };
    hub.app.write(Actor::system("test"), |tx| personal_keys::set(&hub.app, tx, &signed_in, "github_token", "ghp_daria")).unwrap();

    let listed = hub.dev.get("/projects/WEB/branches").await;
    let names: Vec<&str> = listed["branches"].as_array().unwrap().iter().map(|branch| branch["name"].as_str().unwrap()).collect();
    assert_eq!(listed["available"], true);
    assert_eq!(listed["defaultBranch"], "main");
    assert_eq!(names.len(), 102, "every page is read");
    assert_eq!(names[..3], ["main", "feature/000", "feature/001"]);
    assert_eq!(listed["branches"][0]["sha"], "sha-of-main");

    // Somebody else's key is theirs: the runner's person has none.
    assert_eq!(hub.runner.get("/projects/WEB/branches").await["available"], false);
}

#[tokio::test]
async fn a_run_of_one_suite_goes_only_to_a_runner_that_finds_suites() {
    let hub = hub().await;
    let one = hub.dev.post("/projects/WEB/jobs", json!({ "ref": SHA, "branch": "main", "suite": "apps/e2e/", "filter": "setup" })).await;
    let any = hub.dev.post("/projects/WEB/jobs", json!({ "ref": SHA })).await;

    assert_eq!(one["suite"], "apps/e2e");
    assert!(any["suite"].is_null());

    // An older runner takes the run that names no suite, never the one that does.
    assert_eq!(hub.runner.post("/jobs/claim", claim(Some(&["run", "list"]))).await["job"]["id"], any["id"]);
    assert!(hub.runner.post("/jobs/claim", claim(Some(&["run", "list"]))).await.is_null());

    let claimed = hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
    assert_eq!((&claimed["job"]["id"], &claimed["job"]["suite"]), (&one["id"], &json!("apps/e2e")));

    // The suite is a folder inside the repository; a list job finds every suite and names none.
    let (status, _) = hub.dev.send(Method::POST, "/projects/WEB/jobs", Some(json!({ "suite": "../elsewhere" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let root = hub.dev.post("/projects/WEB/jobs", json!({ "suite": "" })).await;
    assert_eq!(root["suite"], "", "the root of the repository is a suite's folder too");
}

#[tokio::test]
async fn only_a_runner_that_finds_suites_counts_as_ready_to_list_or_takes_a_suite_by_name() {
    let hub = hub().await;
    let mut old = claim(Some(&["run", "list"]));
    old["interactive"] = json!(false);
    assert!(hub.runner.post("/jobs/claim", old).await.is_null());

    let state = hub.dev.get(&format!("/projects/WEB/catalog?sha={SHA}")).await;
    assert_eq!(state["runnerReady"], false, "an older runner would list the settings' folder");
    let listed = hub.app.read(|connection| E2eModule.runners(connection, &hub.dev.user.through("e2e"), chrono::Utc::now())).unwrap();
    assert_eq!(listed[0].work[0].what, ["tests"], "it is not shown as one that lists tests");

    // Sent to that runner by name, a run of one suite or a list job is refused rather than left waiting.
    let (status, refused) =
        hub.dev.send(Method::POST, "/projects/WEB/jobs", Some(json!({ "ref": SHA, "suite": "apps/e2e", "onRunner": "runner-1" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (status, _) = hub.dev.send(Method::POST, "/projects/WEB/catalog", Some(json!({ "sha": SHA, "onRunner": "runner-1" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(hub.dev.post("/projects/WEB/jobs", json!({ "ref": SHA, "onRunner": "runner-1" })).await["onRunner"], "runner-1");

    let mut new = claim(Some(&["run", "list", "suites"]));
    new["interactive"] = json!(false);
    hub.runner.post("/jobs/claim", new).await;
    assert_eq!(hub.dev.get(&format!("/projects/WEB/catalog?sha={SHA}")).await["runnerReady"], true);
}

#[tokio::test]
async fn the_tests_of_each_suite_are_kept_with_their_suite_and_a_list_without_suites_still_is_taken() {
    let hub = hub().await;
    let in_suite = |suite: &str, file: &str, path: &[&str]| {
        let mut pair = pair(file, path, "dev");
        pair["suite"] = json!(suite);
        pair
    };

    let job = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "two", "sha": SHA })).await["job"]["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "commit": SHA })).await;

    let listing = json!({
        "suites": [{ "directory": "apps/a", "config": "e2e.config.ts" }, { "directory": "apps/b", "config": "e2e.config.ts" }],
        "pairs": [
            in_suite("apps/a", "setup/owner.setup.e2e.ts", &["owner"]),
            in_suite("apps/b", "setup/owner.setup.e2e.ts", &["owner"]),
            in_suite("apps/b", "modules/clients/clients.e2e.ts", &["Clients", "adds one"]),
        ],
    });
    assert_eq!(hub.runner.post(&format!("/jobs/{job}/catalog"), listing).await["tests"], 3);
    hub.runner.post(&format!("/jobs/{job}/finish"), json!({})).await;

    let catalog = hub.dev.get(&format!("/projects/WEB/catalog?sha={SHA}")).await["catalog"].clone();
    assert_eq!(catalog["suites"], json!(["apps/a", "apps/b"]));
    let suites: Vec<&str> = catalog["tests"].as_array().unwrap().iter().map(|test| test["suite"].as_str().unwrap()).collect();
    assert_eq!(suites, ["apps/a", "apps/b", "apps/b"]);

    // A list as `e2e list` printed it, from a runner that took the settings' folder: no suite.
    let other = "fedcba9876543210fedcba9876543210fedcba98";
    let job = hub.dev.post("/projects/WEB/catalog", json!({ "ref": "old", "sha": other })).await["job"]["id"].as_i64().unwrap();
    hub.runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
    hub.runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "commit": other })).await;
    hub.runner.post(&format!("/jobs/{job}/catalog"), json!({ "pairs": [pair("tests/a.e2e.ts", &["a"], "chromium")] })).await;

    let catalog = hub.dev.get(&format!("/projects/WEB/catalog?sha={other}")).await["catalog"].clone();
    assert_eq!(catalog["suites"], json!([]));
    assert!(catalog["tests"][0]["suite"].is_null());
}

#[tokio::test]
async fn the_folders_runners_found_suites_in_are_offered_with_the_newest_list_they_were_in() {
    let hub = hub().await;
    assert_eq!(hub.dev.get("/projects/WEB/suites").await["folders"], json!([]), "nothing listed yet");

    let list = |git_ref: &'static str, sha: &'static str, suites: &'static [&'static str]| {
        let (dev, runner) = (&hub.dev, &hub.runner);

        async move {
            let job = dev.post("/projects/WEB/catalog", json!({ "ref": git_ref, "sha": sha })).await["job"]["id"].as_i64().unwrap();
            runner.post("/jobs/claim", claim(Some(&["run", "list", "suites"]))).await;
            runner.patch(&format!("/jobs/{job}"), json!({ "state": "running", "commit": sha })).await;
            let pairs: Vec<Value> = suites
                .iter()
                .map(|suite| {
                    let mut pair = pair("a.e2e.ts", &["a"], "dev");
                    pair["suite"] = json!(suite);
                    pair
                })
                .collect();
            runner.post(&format!("/jobs/{job}/catalog"), json!({ "pairs": pairs })).await;
            runner.post(&format!("/jobs/{job}/finish"), json!({})).await;
        }
    };

    list("main", SHA, &["apps/b", "apps/a", ""]).await;
    list("next", "fedcba9876543210fedcba9876543210fedcba98", &["apps/b"]).await;

    // Another project's lists are its own.
    let admin = person(&hub.app, "Olga Owner", Role::Admin);
    let ops = project(&hub.app, &admin, "OPS", true);
    hub.app
        .write(Actor::system("test"), |tx| {
            tx.execute(
                "INSERT INTO e2e_catalog (project_id, commit_sha, directory, git_ref, tests, listed_at) VALUES (?1, 'abc1234', '', 'main', ?2, '2099-01-01T00:00:00Z')",
                rusqlite::params![ops, json!([{ "suite": "secret/suite", "file": "a.e2e.ts", "title": "a", "tags": [], "targets": [] }]).to_string()],
            )?;
            Ok(())
        })
        .unwrap();

    let folders = hub.dev.get("/projects/WEB/suites").await["folders"].clone();
    let shown: Vec<(&str, &str)> =
        folders.as_array().unwrap().iter().map(|folder| (folder["dir"].as_str().unwrap(), folder["gitRef"].as_str().unwrap())).collect();
    assert_eq!(shown, [("apps/a", "main"), ("apps/b", "next")], "by folder, the root left out, each with its newest list");

    let (status, _) = hub.dev.refused(Method::GET, "/projects/OPS/suites", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a private project's folders are for its members");
}
