//! What a shared runner signs in with (TEAM-221, `services::runner_credentials`): a credential for one
//! organization, which acts as one runner and as no person, reaches the work it holds alone, and can do
//! no more than whoever made it can now. Which routes it opens is in `runner_routes.rs`.

mod common;

use axum::http::{Method, StatusCode};
use common::github::{branch, Hub};
use common::identity::{identify, let_in};
use common::{join_org, other_org, Client};
use hub_app::{Actor, App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const INSTALLATION: i64 = 5;
/// What the administrator's own linked GitHub token sends with every call.
const ADMINS_OWN: &str = "Bearer ghu_user";

/// Organization 1, whose owner is the instance's administrator, linked their GitHub account and gave a model
/// key, with project WEB, issues WEB-1 and WEB-2, and acme/web, which the claimed installation reaches. Tests of
/// WEB run in acme/web.
async fn scene() -> Hub {
    let mut hub = Hub::start().await;
    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    hub.connect("WEB", "acme/web").await;
    hub.register().await;
    hub.claim(INSTALLATION).await;
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");

    for summary in ["Card form", "Receipt"] {
        hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await;
    }

    hub.admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/web" })).await;
    // A shared runner works on a run with the model key of whoever asked for it.
    hub.admin.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-admin-0001" })).await;

    hub
}

/// A runner with a credential of its own.
struct Runner {
    client: Client,
    /// The id the server gave it.
    id: String,
    token: String,
}

impl Runner {
    async fn made_by(owner: &mut Client, name: &str, agent_runs: bool) -> Self {
        let token = owner.post("/api/runner-credentials", json!({ "name": name, "agentRuns": agent_runs })).await["token"].as_str().unwrap().to_string();
        let mut client = Client { bearer: Some(token.clone()), ..Client::new(owner.router.clone()) };
        let who = client.get("/api/runner").await;
        assert_eq!((&who["name"], &who["agentRuns"]), (&json!(name), &json!(agent_runs)), "{who}");

        Self { client, id: who["id"].as_str().unwrap().to_string(), token }
    }

    /// One that has announced itself for agent runs.
    async fn ready(owner: &mut Client, name: &str) -> Self {
        let mut runner = Self::made_by(owner, name, true).await;
        let beat = beat(&runner.id);
        runner.client.post("/api/m/agents/runners/heartbeat", beat).await;

        runner
    }

    async fn claim_run(&mut self) -> Value {
        self.client.post("/api/m/agents/runs/claim", run_claim(&self.id)).await
    }

    async fn claim_job(&mut self) -> Value {
        self.client.post("/api/m/e2e/jobs/claim", job_claim(&self.id)).await
    }
}

fn beat(id: &str) -> Value {
    json!({ "runnerId": id, "name": "Cloud", "kinds": ["implement"], "version": "0.1.0", "interactive": false, "shared": true })
}

fn run_claim(id: &str) -> Value {
    json!({ "runnerId": id, "kinds": ["implement"] })
}

fn job_claim(id: &str) -> Value {
    json!({ "runnerId": id, "runnerName": "Cloud", "interactive": false, "shared": true, "version": "0.1.0" })
}

/// A run of `issue` in acme/web that whoever `asks` lets any shared runner take.
async fn ask_run(asks: &mut Client, issue: &str) -> Value {
    asks.post(&format!("/api/m/agents/issues/{issue}/runs"), json!({ "kind": "implement", "repo": "acme/web", "shared": true })).await["id"].clone()
}

async fn ask_job(asks: &mut Client) -> Value {
    asks.post("/api/m/e2e/projects/WEB/jobs", json!({})).await["id"].clone()
}

async fn with_token(person: &mut Client) -> Client {
    let token = person.post("/api/me/tokens", json!({ "name": "machine" })).await["token"].as_str().expect("a token").to_string();

    Client { bearer: Some(token), ..Client::new(person.router.clone()) }
}

async fn said(client: &mut Client, method: Method, path: &str, body: Value) -> (StatusCode, String) {
    let (status, answer) = client.send(method, path, Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

/// A tool of the agents' endpoint: whether it was refused, and what it said.
async fn tool(client: &mut Client, name: &str, arguments: Value) -> (bool, String) {
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let result = client.post("/api/m/agents/mcp", call).await["result"].clone();

    (result["isError"] == true, result["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_makes_one_in_the_browser_and_only_the_administrator_lets_it_take_agent_runs() {
    let mut hub = scene().await;
    let (mut olga, olga_id) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let (mut mia, _) = olga.member("Mia Member", "mia@other.example").await;
    let new = |agent_runs: bool| json!({ "name": "Build server", "agentRuns": agent_runs });
    let path = "/api/runner-credentials";

    assert_eq!(mia.refused(Method::POST, path, Some(new(false))).await, StatusCode::FORBIDDEN, "a member");
    assert_eq!(mia.refused(Method::GET, path, None).await, StatusCode::FORBIDDEN, "a member reads none");
    let in_browser = "Runner credentials are managed in the browser, signed in, not with an API token";
    for owner in [&mut olga, &mut hub.admin] {
        let mut script = with_token(owner).await;
        assert_eq!(said(&mut script, Method::POST, path, new(false)).await, (StatusCode::FORBIDDEN, in_browser.to_string()), "an owner's API token");
    }

    let administrators = "Only the administrator of this instance decides whether a runner's credential takes agent runs: people's own model keys reach that runner";
    assert_eq!(said(&mut olga, Method::POST, path, new(true)).await, (StatusCode::FORBIDDEN, administrators.to_string()));
    for name in ["", "  ", "two\nlines", &"ż".repeat(81)] {
        assert_eq!(olga.refused(Method::POST, path, Some(json!({ "name": name }))).await, StatusCode::BAD_REQUEST, "{name:?}");
    }
    assert_eq!(count(&hub.app, "SELECT count(*) FROM runner_credential"), 0);

    let made = olga.post(path, json!({ "name": "  Build server " })).await;
    let token = made["token"].as_str().unwrap();
    assert!(token.starts_with("thr_") && made.as_object().unwrap().len() == 1, "{made}");
    let listed = olga.get(path).await;
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    let credential = &listed[0];
    assert_eq!((&credential["name"], &credential["agentRuns"], &credential["userId"]), (&json!("Build server"), &json!(false), &json!(olga_id)));
    assert_eq!((&credential["works"], &credential["lastUsedAt"]), (&json!(true), &Value::Null));
    assert_eq!(credential["hint"], format!("…{}", &token[token.len() - 4..]));

    // Letting it take agent runs is the administrator's, in the organization they act in, and in the browser.
    let one = format!("{path}/{}", credential["id"]);
    let allow = json!({ "agentRuns": true });
    assert_eq!(said(&mut olga, Method::PATCH, &one, allow.clone()).await, (StatusCode::FORBIDDEN, administrators.to_string()));
    assert_eq!(hub.admin.refused(Method::PATCH, &one, Some(allow.clone())).await, StatusCode::NOT_FOUND, "of another organization");
    assert_eq!(hub.admin.refused(Method::DELETE, &one, None).await, StatusCode::NOT_FOUND, "of another organization");
    assert_eq!(hub.admin.get(path).await, json!([]));
    let admins = Runner::made_by(&mut hub.admin, "Cloud", true).await;
    let one = format!("{path}/{}", hub.admin.get(path).await[0]["id"]);
    let mut script = with_token(&mut hub.admin).await;
    for (method, body) in [(Method::PATCH, allow), (Method::DELETE, json!({}))] {
        assert_eq!(said(&mut script, method.clone(), &one, body.clone()).await, (StatusCode::FORBIDDEN, in_browser.to_string()));
        assert_eq!(admins.client.clone().refused(method, &one, Some(body)).await, StatusCode::UNAUTHORIZED, "nor does it change itself");
    }

    // Who a runner is, it alone asks.
    assert_eq!(hub.admin.refused(Method::GET, "/api/runner", None).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_is_told_once_and_kept_nowhere() {
    let mut hub = scene().await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    ask_run(&mut hub.admin, "WEB-1").await;
    ask_job(&mut hub.admin).await;
    assert!(runner.claim_run().await["run"].is_object() && runner.claim_job().await["job"].is_object());
    let id = hub.admin.get("/api/runner-credentials").await[0]["id"].clone();
    hub.admin.patch(&format!("/api/runner-credentials/{id}"), json!({ "agentRuns": false })).await;

    let secret = runner.token.as_str();
    // Every table of the database, so that neither the audit log nor an archive can hold it.
    let holding: Vec<String> = hub
        .app
        .read(|connection| {
            let tables: Vec<String> = connection
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE '%VIRTUAL%'")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            let mut holding = Vec::new();

            for table in tables {
                let mut statement = connection.prepare(&format!("SELECT * FROM \"{table}\""))?;
                let columns = statement.column_count();
                let mut rows = statement.query([])?;

                while let Some(row) = rows.next()? {
                    if (0..columns).any(|column| row.get_ref(column).is_ok_and(|value| format!("{value:?}").contains(secret) || value.as_str().is_ok_and(|text| text.contains(secret)))) {
                        holding.push(table.clone());
                    }
                }
            }

            Ok(holding)
        })
        .unwrap();
    assert!(holding.is_empty(), "{holding:?}");
    let stored: String = hub.app.read(|connection| Ok(connection.query_row("SELECT token_hash FROM runner_credential", [], |row| row.get(0))?)).unwrap();
    assert_eq!(stored, hub_app::auth::digest(secret));

    // Nor its hash in what an owner reads.
    for path in ["/api/runner-credentials", "/api/org/audit", "/api/runners"] {
        let answer = hub.admin.get(path).await.to_string();
        assert!(!answer.contains(secret) && !answer.contains(&stored), "{path}: {answer}");
    }

    let log = hub.admin.get("/api/org/audit").await;
    let entries: Vec<&Value> = log["entries"].as_array().unwrap().iter().filter(|entry| entry["targetType"] == "runner_credential").collect();
    let told: Vec<(&Value, &Value, &Value)> = entries.iter().map(|entry| (&entry["kind"], &entry["targetLabel"], &entry["detail"])).collect();
    assert_eq!(
        told,
        [
            (&json!("runner_credential.changed"), &json!("Cloud"), &json!({ "agentRuns": { "from": true, "to": false } })),
            (&json!("runner_credential.created"), &json!("Cloud"), &json!({ "agentRuns": true })),
        ]
    );
}

/// The Authorization header of each pull request opened on GitHub since the calls were forgotten.
fn opened_with(hub: &Hub) -> Vec<String> {
    hub.github.calls().into_iter().filter(|call| call.method == "POST" && call.path.ends_with("/pulls")).map(|call| call.authorization).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_its_maker_asked_for_is_done_as_the_app_and_never_as_the_maker() {
    let mut hub = scene().await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;

    let claimed = runner.claim_run().await;
    assert_eq!((&claimed["run"]["id"], &claimed["run"]["runnerId"]), (&run, &json!(runner.id)), "{claimed}");
    let given = claimed["credentials"]["githubToken"].as_str().unwrap().to_string();
    assert!(given.starts_with("ghs_"), "the App's, for the run's repository: {given}");
    assert_eq!(hub.github.state().token_requests.last(), Some(&json!({ "repositories": ["web"], "permissions": { "contents": "write" } })));
    let renewed = runner.client.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await;
    assert!(renewed["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_")), "{renewed}");

    // It carries the run out: nobody's name is on what it does.
    let one = format!("/api/m/agents/runs/{run}");
    runner.client.patch(&one, json!({ "state": "running" })).await;
    runner.client.post(&format!("{one}/events"), json!({ "kind": "status", "text": "Reading the code" })).await;
    let proposal = json!({ "kind": "pull_request", "payload": { "title": "Card form", "branch": "agent/web-1", "repo": "acme/web" } });
    let (status, proposed) = runner.client.send(Method::POST, &format!("{one}/proposals"), Some(proposal)).await;
    assert_eq!(status, StatusCode::OK, "{proposed}");
    assert_eq!(count(&hub.app, "SELECT count(*) FROM agent_run_event WHERE actor_id IS NOT NULL"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM agent_run WHERE runner_user_id IS NOT NULL"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM agent_runner WHERE user_id IS NOT NULL"), 0);

    // Its pull request is the App's, though whoever asked for the run made the credential and is linked.
    let repo = hub.admin.get("/api/m/github/projects/WEB").await["repos"][0]["id"].clone();
    hub.github.state().repository.branches.push(branch("agent/web-1", "sha-1"));
    hub.github.forget_calls();
    let pull = json!({ "repoId": repo, "head": "agent/web-1", "runId": run });
    runner.client.post("/api/m/github/issues/WEB-1/pull-request", pull.clone()).await;
    let opened = opened_with(&hub);
    assert!(opened.len() == 1 && opened[0].starts_with("Bearer ghs_") && opened[0] != ADMINS_OWN, "{opened:?}");

    // Only for the run it holds: not without one, for another issue, or in another repository.
    hub.connect("WEB", "acme/api").await;
    let repos = hub.admin.get("/api/m/github/projects/WEB").await["repos"].clone();
    let other = repos.as_array().unwrap().iter().find(|repo| repo["fullName"] == "acme/api").unwrap()["id"].clone();
    hub.github.forget_calls();
    let why = "A runner opens a pull request only for a run it holds, in the run's repository: name the run with \"runId\"";
    for (issue, body) in [
        ("WEB-1", json!({ "repoId": repo, "head": "agent/web-1" })),
        ("WEB-2", pull.clone()),
        ("WEB-1", json!({ "repoId": other, "head": "agent/web-1", "runId": run })),
    ] {
        let answer = said(&mut runner.client, Method::POST, &format!("/api/m/github/issues/{issue}/pull-request"), body).await;
        assert_eq!(answer, (StatusCode::FORBIDDEN, why.to_string()), "{issue}");
    }
    runner.client.patch(&one, json!({ "state": "succeeded", "summary": "Done" })).await;
    assert_eq!(said(&mut runner.client, Method::POST, "/api/m/github/issues/WEB-1/pull-request", pull).await, (StatusCode::FORBIDDEN, why.to_string()), "over");
    assert!(opened_with(&hub).is_empty());

    // A test job its maker asked for is cloned with the App's token too.
    let job = ask_job(&mut hub.admin).await;
    let claimed = runner.claim_job().await;
    assert_eq!(claimed["job"]["id"], job, "{claimed}");
    assert!(claimed["credentials"]["githubToken"].as_str().is_some_and(|token| token.starts_with("ghs_")), "{claimed}");
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_job WHERE runner_user_id IS NOT NULL"), 0);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM e2e_runner WHERE user_id IS NOT NULL"), 0);
}

/// Every way to a run or its proposals.
fn ways_to_a_run(run: &Value, proposal: &Value) -> Vec<(Method, String, Value)> {
    let one = format!("/api/m/agents/runs/{run}");
    let commit = "0123456789abcdef0123456789abcdef01234567";

    vec![
        (Method::GET, one.clone(), Value::Null),
        (Method::PATCH, one.clone(), json!({ "state": "running" })),
        (Method::POST, format!("{one}/events"), json!({ "kind": "status", "text": "Mine now" })),
        (Method::POST, format!("{one}/git-token"), json!({})),
        (Method::POST, format!("{one}/proposals"), json!({ "kind": "comment", "payload": { "body": "Mine now" } })),
        (Method::GET, format!("{one}/changes"), Value::Null),
        (Method::PUT, format!("{one}/changes"), json!({ "base": commit, "head": commit })),
        (Method::POST, format!("/api/m/agents/proposals/{proposal}/result"), json!({ "result": { "commit": commit } })),
    ]
}

/// Every way to a test job, its run `report` and its files.
fn ways_to_a_job(job: &Value, report: &Value) -> Vec<(Method, String, Value)> {
    let one = format!("/api/m/e2e/jobs/{job}");

    vec![
        (Method::PATCH, one.clone(), json!({ "state": "running" })),
        (Method::POST, format!("{one}/log"), json!({ "lines": ["Mine now"] })),
        (Method::POST, format!("{one}/finish"), json!({})),
        (Method::POST, format!("{one}/catalog"), json!({ "pairs": [] })),
        (Method::POST, format!("{one}/scenarios-report"), json!({ "run": { "results": [] } })),
        (Method::GET, format!("{one}/test-files/1"), Value::Null),
        (Method::PUT, format!("/api/m/e2e/runs/{report}/artifacts?path=trace.zip"), json!({ "bytes": 1 })),
    ]
}

const REPORT: &str = r#"<testsuite name="Login"><testcase classname="login" name="opens" time="1.0"/></testsuite>"#;

async fn send_report(client: &mut Client, query: &str) -> (StatusCode, Value) {
    client.send_raw(&format!("/api/m/e2e/projects/WEB/runs{query}"), &[("content-type", "application/xml".to_string())], REPORT.as_bytes().to_vec()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn it_reaches_only_the_work_it_holds() {
    let mut hub = scene().await;
    let mut first = Runner::ready(&mut hub.admin, "First").await;
    let mut second = Runner::ready(&mut hub.admin, "Second").await;
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let mut elsewhere = Runner::made_by(&mut olga, "Elsewhere", false).await;
    exec(&hub.app, "UPDATE runner_credential SET agent_runs_by = (SELECT user_id FROM runner_credential WHERE org_id = 1) WHERE org_id = 2");

    let run = ask_run(&mut hub.admin, "WEB-1").await;
    assert_eq!(first.claim_run().await["run"]["id"], run);
    let proposal = json!({ "kind": "push", "payload": { "branch": "agent/web-1", "commits": [{ "sha": "0123456789abcdef0123456789abcdef01234567", "message": "Card form" }] } });
    let (status, proposal) = first.client.send(Method::POST, &format!("/api/m/agents/runs/{run}/proposals"), Some(proposal)).await;
    assert_eq!(status, StatusCode::OK, "{proposal}");
    let job = ask_job(&mut hub.admin).await;
    assert_eq!(first.claim_job().await["job"]["id"], job);
    // Under the id of a run that is no job's of its own, the report would make that run the job's.
    let mut ci = with_token(&mut hub.admin).await;
    assert_eq!(send_report(&mut ci, "?runId=ci-7").await.0, StatusCode::OK);
    assert_eq!(send_report(&mut first.client, &format!("?job={job}&runId=ci-7")).await.0, StatusCode::FORBIDDEN);
    let (status, report) = send_report(&mut first.client, &format!("?job={job}&runId=its-own")).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let (status, again) = send_report(&mut first.client, &format!("?job={job}&runId=its-own")).await;
    assert_eq!((status, &again["run"]["id"]), (StatusCode::OK, &report["run"]["id"]), "sent twice, it is the same: {again}");

    // Another runner of the organization is told no; to one of another organization nothing is there.
    for (method, path, body) in ways_to_a_run(&run, &proposal["id"]).into_iter().chain(ways_to_a_job(&job, &report["run"]["id"])) {
        let body = (!body.is_null()).then_some(body);
        let (status, answer) = second.client.send(method.clone(), &path, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
        let (status, answer) = elsewhere.client.send(method.clone(), &path, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path} from another organization: {answer}");
    }

    assert_eq!(send_report(&mut second.client, &format!("?job={job}")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(elsewhere.client.refused(Method::GET, "/api/issues/WEB-1", None).await, StatusCode::NOT_FOUND);
    assert_eq!(elsewhere.client.refused(Method::GET, "/api/projects/WEB", None).await, StatusCode::NOT_FOUND);
    assert_eq!(elsewhere.client.refused(Method::GET, "/api/m/github/projects/WEB", None).await, StatusCode::NOT_FOUND);
    // A report of no job is a person's, or a CI job's with their token.
    assert_eq!(
        send_report(&mut first.client, "").await,
        (StatusCode::FORBIDDEN, json!({ "error": { "code": "forbidden", "message": "A runner sends the report of a job it holds: name the job with ?job=" } }))
    );

    // Each is shown its own runs, and nothing of those a person's runner holds.
    let mut laptop = with_token(&mut hub.admin).await;
    laptop.post("/api/m/agents/runners/heartbeat", json!({ "runnerId": "laptop", "name": "Laptop", "kinds": ["implement"], "version": "0.1.0" })).await;
    let own = hub.admin.post("/api/m/agents/issues/WEB-2/runs", json!({ "kind": "implement", "repo": "acme/web", "onRunner": "laptop" })).await["id"].clone();
    assert_eq!(laptop.post("/api/m/agents/runs/claim", run_claim("laptop")).await["run"]["id"], own);
    let ids = |list: Value| list.as_array().unwrap().iter().map(|run| run["id"].clone()).collect::<Vec<_>>();
    assert_eq!(ids(first.client.get("/api/m/agents/runs").await), std::slice::from_ref(&run));
    assert!(ids(second.client.get("/api/m/agents/runs").await).is_empty());
    assert!(ids(elsewhere.client.get("/api/m/agents/runs").await).is_empty());
    for path in [format!("/api/m/agents/runs/{own}"), format!("/api/m/agents/runs/{own}/changes")] {
        assert_eq!(first.client.refused(Method::GET, &path, None).await, StatusCode::FORBIDDEN, "{path}");
    }

    // What it holds it writes to, to its end.
    first.client.patch(&format!("/api/m/agents/runs/{run}"), json!({ "state": "running" })).await;
    first.client.post(&format!("/api/m/e2e/jobs/{job}/log"), json!({ "lines": ["Installing"] })).await;
    first.client.put(&format!("/api/m/e2e/runs/{}/artifacts?path=trace.zip", report["run"]["id"]), json!({ "bytes": 1 })).await;
    first.client.post(&format!("/api/m/e2e/jobs/{job}/finish"), json!({})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_by_its_own_id_alone_and_nobody_else_goes_by_that() {
    let mut hub = scene().await;
    let mut first = Runner::ready(&mut hub.admin, "First").await;
    let mut second = Runner::made_by(&mut hub.admin, "Second", true).await;
    let mut persons = with_token(&mut hub.admin).await;
    persons.post("/api/m/agents/runners/heartbeat", beat("cloud-1")).await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;
    let job = ask_job(&mut hub.admin).await;
    let taken = (StatusCode::CONFLICT, "That runner id belongs to somebody else's runner".to_string());

    for (who, mut client, id) in [
        ("another credential", first.client.clone(), second.id.clone()),
        ("a credential, by a person's runner's", second.client.clone(), "cloud-1".to_string()),
        ("a credential, by one nobody has", second.client.clone(), "anything".to_string()),
        ("its maker's API token", persons.clone(), first.id.clone()),
        ("its maker's API token, before it announced itself", persons, second.id.clone()),
    ] {
        for (path, body) in [("/api/m/agents/runners/heartbeat", beat(&id)), ("/api/m/agents/runs/claim", run_claim(&id)), ("/api/m/e2e/jobs/claim", job_claim(&id))] {
            assert_eq!(said(&mut client, Method::POST, path, body).await, taken, "{who}: {path}");
        }
    }

    // It is a shared runner with nobody at it, and says so.
    let shared = (StatusCode::FORBIDDEN, "A runner that signs in with a credential of its own is a shared one".to_string());
    let own = json!({ "runnerId": second.id, "name": "Mine", "kinds": ["implement"], "version": "0.1.0", "interactive": false });
    assert_eq!(said(&mut second.client, Method::POST, "/api/m/agents/runners/heartbeat", own).await, shared);
    let own = json!({ "runnerId": second.id, "runnerName": "Mine", "interactive": false });
    assert_eq!(said(&mut second.client, Method::POST, "/api/m/e2e/jobs/claim", own).await, shared);
    // One that never announced itself is handed no run, as nobody knows what it can do.
    assert_eq!(second.claim_run().await, Value::Null);

    // Nothing above took the work, which its own id still brings.
    assert_eq!(first.claim_run().await["run"]["id"], run);
    assert_eq!(first.claim_job().await["job"]["id"], job);
    // It is on the list with nobody's name, and work is sent to it by name.
    let listed = hub.admin.get("/api/runners").await;
    let shown = listed.as_array().unwrap().iter().find(|runner| runner["id"] == first.id).unwrap_or_else(|| panic!("{listed}"));
    assert_eq!((&shown["userId"], &shown["shared"], &shown["interactive"]), (&Value::Null, &json!(true), &json!(false)));
    let sent = hub.admin.post("/api/m/agents/issues/WEB-2/runs", json!({ "kind": "implement", "repo": "acme/web", "onRunner": first.id })).await;
    assert_eq!(first.claim_run().await["run"]["id"], sent["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_for_test_jobs_gets_nothing_of_agent_runs() {
    let mut hub = scene().await;
    let mut runner = Runner::made_by(&mut hub.admin, "Tests", false).await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;
    let why = "This runner's credential is for test jobs only; the administrator of this instance decides whether it takes agent runs";
    let refused = (StatusCode::FORBIDDEN, why.to_string());

    let minted = hub.github.state().tokens_minted;

    // Not either when the run is marked as its own, as it could be from before that was taken back.
    exec(&hub.app, &format!("UPDATE agent_run SET state = 'running', runner_id = '{}' WHERE id = {run}", runner.id));
    let ways = ways_to_a_run(&run, &json!(1)).into_iter().filter(|(_, path, _)| !path.contains("/proposals/"));
    for (method, path, body) in ways.chain([
        (Method::POST, "/api/m/agents/runners/heartbeat".to_string(), beat(&runner.id)),
        (Method::POST, "/api/m/agents/runs/claim".to_string(), run_claim(&runner.id)),
        (Method::GET, "/api/m/agents/runs".to_string(), Value::Null),
        (Method::GET, "/api/issues/WEB-1".to_string(), Value::Null),
        (Method::GET, "/api/projects/WEB".to_string(), Value::Null),
        (Method::GET, "/api/m/github/projects/WEB".to_string(), Value::Null),
        (Method::POST, "/api/m/github/issues/WEB-1/pull-request".to_string(), json!({ "repoId": 1, "head": "agent/web-1", "runId": run })),
    ]) {
        let (status, answer) = runner.client.send(method.clone(), &path, (!body.is_null()).then_some(body)).await;
        assert_eq!((status, answer["error"]["message"].as_str().unwrap_or_default().to_string()), refused, "{method} {path}: {answer}");
    }
    for name in ["get_issue", "list_my_runs", "search_issues"] {
        let (failed, text) = tool(&mut runner.client, name, json!({ "key": "WEB-1", "query": "project = WEB" })).await;
        assert!(failed && text.contains(why), "{name}: {text}");
    }
    assert_eq!(hub.github.state().tokens_minted, minted, "no token of the App either");

    // A test job it takes, and carries out.
    let job = ask_job(&mut hub.admin).await;
    let claimed = runner.claim_job().await;
    assert_eq!(claimed["job"]["id"], job, "{claimed}");
    assert!(!claimed.to_string().contains("sk-ant-admin-0001"), "{claimed}");
    let report = send_report(&mut runner.client, &format!("?job={job}")).await;
    assert_eq!(report.0, StatusCode::OK, "{}", report.1);
}

#[tokio::test(flavor = "multi_thread")]
async fn its_agent_reads_the_organization_and_writes_nothing() {
    let mut hub = scene().await;
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Other problem" })).await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;
    ask_run(&mut hub.admin, "WEB-2").await;
    assert_eq!(runner.claim_run().await["run"]["id"], run);

    let names = |list: &Value| list["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let asked = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let (theirs, all) = (runner.client.post("/api/m/agents/mcp", asked.clone()).await, hub.admin.post("/api/m/agents/mcp", asked).await);
    let read_only: Vec<String> =
        all["result"]["tools"].as_array().unwrap().iter().filter(|tool| tool["annotations"]["readOnlyHint"] == true).map(|tool| tool["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names(&theirs), read_only);
    assert!(read_only.len() < names(&all).len() && read_only.contains(&"get_issue".to_string()), "{read_only:?}");

    // What is not on its list is refused all the same.
    for name in names(&all).iter().filter(|name| !read_only.contains(name)) {
        let (failed, text) = tool(&mut runner.client, name, json!({ "key": "WEB-1", "runId": run })).await;
        assert!(failed && text.contains("A runner's credential only reads here"), "{name}: {text}");
    }

    let (failed, text) = tool(&mut runner.client, "get_issue", json!({ "key": "WEB-1" })).await;
    assert!(!failed && text.contains("Card form"), "{text}");
    let (failed, text) = tool(&mut runner.client, "get_issue", json!({ "key": "OTH-1" })).await;
    assert!(failed && !text.contains("Other problem"), "{text}");
    let (failed, text) = tool(&mut runner.client, "list_my_runs", json!({})).await;
    assert!(!failed && text.contains("WEB-1") && !text.contains("WEB-2"), "those it holds, not its maker's: {text}");

    assert_eq!(runner.client.get("/api/issues/WEB-1").await["summary"], "Card form");
    assert_eq!(runner.client.get("/api/projects/WEB").await["key"], "WEB");
    assert!(runner.client.get("/api/m/github/projects/WEB").await["repos"].is_array());
}

#[tokio::test(flavor = "multi_thread")]
async fn it_can_do_no_more_than_its_maker_can_now() {
    let mut hub = scene().await;
    let (mut olga, olga_id) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let (mut mia, mia_id) = olga.member("Mia Member", "mia@other.example").await;
    olga.patch(&format!("/api/users/{mia_id}"), json!({ "orgRole": "owner" })).await;
    let person = format!("/api/users/{mia_id}");
    let suspend = |address: &str| json!({ "email": address, "reason": "Unpaid" });

    // Demoted, switched off, suspended: refused from the next request on, and back with the right.
    for (case, by_olga, takes, gives_back) in [
        ("demoted", true, (Method::PATCH, person.clone(), json!({ "orgRole": "member" })), (person.clone(), json!({ "orgRole": "owner" }))),
        ("switched off", true, (Method::PATCH, person.clone(), json!({ "active": false })), (person.clone(), json!({ "active": true }))),
        ("suspended", false, (Method::POST, "/api/admin/accounts/suspend".to_string(), suspend("mia@other.example")), (format!("/api/admin/accounts/{mia_id}/restore"), json!({}))),
    ] {
        let mut runner = Runner::made_by(&mut mia, case, false).await;
        let judge = if by_olga { &mut olga } else { &mut hub.admin };
        let (method, path, body) = takes;
        let (status, answer) = judge.send(method.clone(), &path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{case}: {answer}");
        assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(runner.client.refused(Method::POST, "/api/m/e2e/jobs/claim", Some(job_claim(&runner.id))).await, StatusCode::UNAUTHORIZED, "{case}");
        let listed = olga.get("/api/runner-credentials").await;
        assert_eq!((&listed[0]["name"], &listed[0]["works"]), (&json!(case), &json!(false)), "{listed}");

        let judge = if by_olga { &mut olga } else { &mut hub.admin };
        let (status, answer) = judge.send(method, &gives_back.0, Some(gives_back.1)).await;
        assert_eq!(status, StatusCode::OK, "{case}: {answer}");
        runner.client.get("/api/runner").await;
        // A session ends with what was taken from it.
        mia = Client::new(hub.admin.router.clone());
        mia.post("/api/login", json!({ "email": "mia@other.example", "password": "long enough" })).await;
    }

    // Revoked, by another owner than its maker.
    let mut runner = Runner::made_by(&mut mia, "Revoked", false).await;
    let id = olga.get("/api/runner-credentials").await[0]["id"].clone();
    olga.delete(&format!("/api/runner-credentials/{id}")).await;
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(olga.refused(Method::DELETE, &format!("/api/runner-credentials/{id}"), None).await, StatusCode::NOT_FOUND);

    // Removed: it is gone with the membership, and does not come back with the person.
    let mut runner = Runner::made_by(&mut mia, "Removed", false).await;
    olga.delete(&format!("{person}/membership")).await;
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    join_org(&hub.app, 2, mia_id);
    exec(&hub.app, "UPDATE org_member SET role = 'owner' WHERE org_id = 2");
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM runner_credential WHERE user_id = {mia_id}")), 0);
    assert_eq!(count(&hub.app, &format!("SELECT count(*) FROM runner_credential WHERE user_id = {olga_id}")), 0);
}

/// The agents' own clean-up, which runs twice a minute.
fn sweep(app: &App) -> usize {
    app.write(Actor::system("test"), |tx| hub_mod_agents::runs::requeue_stale(tx, chrono::Utc::now())).expect("a sweep")
}

#[tokio::test(flavor = "multi_thread")]
async fn work_of_a_runner_whose_credential_is_gone_ends_with_the_reason_or_goes_back() {
    let mut hub = scene().await;

    for summary in ["Refunds", "Vouchers", "Invoices"] {
        hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await;
    }

    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    assert_eq!(runner.claim_job().await, Value::Null, "it announces itself for test jobs");
    let by_name = |runner: &Runner| json!({ "kind": "implement", "repo": "acme/web", "onRunner": runner.id });
    let run_of = |issue: &str| format!("/api/m/agents/issues/{issue}/runs");
    let job = json!({ "onRunner": runner.id });

    // A run it took from the queue; two sent to it by name that wait for an answer, one of them told to
    // stop meanwhile; and a run and a job sent to it that it has not taken yet.
    let taken = ask_run(&mut hub.admin, "WEB-1").await;
    assert_eq!(runner.claim_run().await["run"]["id"], taken);
    let mut asked = Vec::new();
    for issue in ["WEB-2", "WEB-3"] {
        let id = hub.admin.post(&run_of(issue), by_name(&runner)).await["id"].clone();
        assert_eq!(runner.claim_run().await["run"]["id"], id);
        runner.client.post(&format!("/api/m/agents/runs/{id}/events"), json!({ "kind": "question", "text": "Which one?" })).await;
        runner.client.patch(&format!("/api/m/agents/runs/{id}"), json!({ "state": "waiting" })).await;
        asked.push(id);
    }
    hub.admin.post(&format!("/api/m/agents/runs/{}/cancel", asked[1]), json!({})).await;
    let sent = hub.admin.post(&run_of("WEB-4"), by_name(&runner)).await["id"].clone();
    let sent_job = hub.admin.post("/api/m/e2e/projects/WEB/jobs", job.clone()).await["id"].clone();
    let listed = hub.admin.get("/api/runners").await.to_string();
    assert!(listed.contains(&runner.id), "{listed}");
    assert_eq!(sweep(&hub.app), 0, "nothing is wrong with it");

    // A credential that lets nobody in for now is still there, and so is its runner's work.
    exec(&hub.app, "UPDATE org_member SET role = 'member' WHERE org_id = 1");
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sweep(&hub.app), 0);
    exec(&hub.app, "UPDATE org_member SET role = 'owner' WHERE org_id = 1");

    let credential = hub.admin.get("/api/runner-credentials").await[0]["id"].clone();
    hub.admin.delete(&format!("/api/runner-credentials/{credential}")).await;

    // From now on nobody is offered it, nor can send it anything.
    let listed = hub.admin.get("/api/runners").await.to_string();
    assert!(!listed.contains(&runner.id), "{listed}");
    for (path, body) in [(run_of("WEB-5"), by_name(&runner)), ("/api/m/e2e/projects/WEB/jobs".to_string(), job)] {
        let (status, why) = said(&mut hub.admin, Method::POST, &path, body).await;
        assert_eq!((status, why.as_str()), (StatusCode::BAD_REQUEST, "The credential of that runner was revoked, so it takes no more work: choose another runner"), "{path}");
    }

    assert_eq!(sweep(&hub.app), 4);
    let why = "The credential of the runner Cloud was revoked, so it takes no more work: start the run again on another runner";
    for id in [&asked[0], &sent] {
        let run = hub.admin.get(&format!("/api/m/agents/runs/{id}")).await;
        assert_eq!((&run["run"]["state"], &run["run"]["summary"], &run["run"]["pendingQuestion"]), (&json!("failed"), &json!(why), &json!(false)), "{run}");
    }
    let stopped = hub.admin.get(&format!("/api/m/agents/runs/{}", asked[1])).await;
    assert_eq!(stopped["run"]["state"], "cancelled", "{stopped}");
    let back = hub.admin.get(&format!("/api/m/agents/runs/{taken}")).await;
    assert_eq!((&back["run"]["state"], &back["run"]["runnerId"]), (&json!("queued"), &Value::Null), "{back}");
    let ended = hub.admin.get(&format!("/api/m/e2e/jobs/{sent_job}")).await;
    assert_eq!(
        (&ended["job"]["state"], &ended["job"]["error"]),
        (&json!("failed"), &json!("the credential of its runner was revoked: start it again on another runner")),
        "{ended}"
    );
    assert_eq!(sweep(&hub.app), 0, "once");

    // Another runner takes what went back.
    let mut other = Runner::ready(&mut hub.admin, "Next").await;
    assert_eq!(other.claim_run().await["run"]["id"], taken);
}

/// Runs a scheduled task from its button and returns it once the attempt is over.
async fn run_task(client: &mut Client, id: &Value) -> Value {
    assert_eq!(client.post(&format!("/api/tasks/{id}/run"), json!({})).await["state"], "running");

    for _ in 0..400 {
        let tasks = client.get("/api/projects/WEB/tasks").await;
        let task = tasks.as_array().unwrap().iter().find(|task| &task["id"] == id).expect("the task");

        if task["state"] != "running" {
            return task.clone();
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("the attempt never ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_task_that_names_a_runner_whose_credential_is_gone_says_so() {
    let mut hub = scene().await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    assert_eq!(runner.claim_job().await, Value::Null, "it announces itself for test jobs");
    let task = |kind: &str, config: Value| json!({ "kind": kind, "name": kind, "slot": "on_demand", "config": config });
    let on_runs = task("agents.run", json!({ "query": "key = WEB-1", "kind": "implement", "repo": "acme/web", "onRunner": runner.id }));
    let on_jobs = task("e2e.job", json!({ "onRunner": runner.id }));
    let mut tasks = Vec::new();

    for task in [on_runs, on_jobs] {
        tasks.push(hub.admin.post("/api/projects/WEB/tasks", task).await["id"].clone());
    }

    let credential = hub.admin.get("/api/runner-credentials").await[0]["id"].clone();
    hub.admin.delete(&format!("/api/runner-credentials/{credential}")).await;

    for id in &tasks {
        let task = run_task(&mut hub.admin, id).await;
        assert_eq!(task["state"], "failed", "{task}");
        assert!(
            task["lastError"].as_str().unwrap_or_default().contains("The credential of that runner was revoked, so it takes no more work: choose another runner"),
            "{task}"
        );
    }

    assert_eq!(count(&hub.app, "SELECT (SELECT count(*) FROM agent_run) + (SELECT count(*) FROM e2e_job)"), 0, "nothing is left that waits for it");
}

/// Ola, an owner beside the administrator, in a session of the organization's identity provider: her model key
/// and a runner's credential she made in it, which the administrator lets take agent runs.
async fn let_in_with_a_runner(hub: &mut Hub) -> (Client, i64, Runner) {
    let provider = json!({ "issuer": "https://login.example", "clientId": "team-hub", "clientSecret": "secret" });
    hub.admin.put("/api/org/sso", provider).await;
    let (_, ola_id) = hub.admin.member("Ola Owner", "ola@example.com").await;
    hub.admin.patch(&format!("/api/users/{ola_id}"), json!({ "orgRole": "owner" })).await;
    identify(&hub.app, 1, ola_id);
    let mut inside = let_in(&hub.app, &hub.admin.router, 1, ola_id).await;
    inside.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-ola-0001" })).await;
    let mut runner = Runner::made_by(&mut inside, "Cloud", false).await;
    let credential = hub.admin.get("/api/runner-credentials").await[0]["id"].clone();
    hub.admin.patch(&format!("/api/runner-credentials/{credential}"), json!({ "agentRuns": true })).await;
    let beat = beat(&runner.id);
    runner.client.post("/api/m/agents/runners/heartbeat", beat).await;
    assert_eq!(runner.claim_job().await, Value::Null, "it announces itself for test jobs");

    (inside, ola_id, runner)
}

/// Two rules meet when the provider goes: its credentials go with it, so their runners are gone for good
/// (TEAM-230), and what was asked for in its sessions is offered to nobody (TEAM-220). What went back to the
/// queue for another runner must not reach one.
#[tokio::test(flavor = "multi_thread")]
async fn work_of_a_session_whose_provider_is_gone_leaves_its_runner_and_reaches_no_other() {
    let mut hub = scene().await;
    let (mut inside, ola_id, mut runner) = let_in_with_a_runner(&mut hub).await;
    let by_name = json!({ "kind": "implement", "repo": "acme/web", "onRunner": runner.id });

    let taken = ask_run(&mut inside, "WEB-1").await;
    assert_eq!(runner.claim_run().await["run"]["id"], taken);
    let sent = inside.post("/api/m/agents/issues/WEB-2/runs", by_name).await["id"].clone();
    let taken_job = ask_job(&mut inside).await;
    assert_eq!(runner.claim_job().await["job"]["id"], taken_job);
    let waiting_job = ask_job(&mut inside).await;
    assert_eq!(count(&hub.app, "SELECT (SELECT count(*) FROM agent_run WHERE asked_confined = 1) * 10 + (SELECT count(*) FROM e2e_job WHERE confined = 1)"), 22);
    assert_eq!(sweep(&hub.app), 0);

    hub.admin.delete("/api/org/sso").await;
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sweep(&hub.app), 2);

    let ended = hub.admin.get(&format!("/api/m/agents/runs/{sent}")).await;
    let why = "The credential of the runner Cloud was revoked, so it takes no more work: start the run again on another runner";
    assert_eq!((&ended["run"]["state"], &ended["run"]["summary"]), (&json!("failed"), &json!(why)), "{ended}");
    let failed = hub.admin.get(&format!("/api/m/e2e/jobs/{taken_job}")).await;
    assert_eq!(failed["job"]["state"], "failed", "{failed}");

    // The administrator's runner takes what was asked for with a password, and none of what was not.
    let mut other = Runner::ready(&mut hub.admin, "Next").await;
    assert_eq!((other.claim_run().await, other.claim_job().await), (Value::Null, Value::Null));
    let back = hub.admin.get(&format!("/api/m/agents/runs/{taken}")).await;
    assert_eq!((&back["run"]["state"], &back["run"]["runnerId"]), (&json!("queued"), &Value::Null), "{back}");
    let own = ask_run(&mut hub.admin, "WEB-2").await;
    assert_eq!(other.claim_run().await["run"]["id"], own);

    // A provider lets her in again, and her work goes on.
    identify(&hub.app, 1, ola_id);
    assert_eq!(other.claim_run().await["run"]["id"], taken);
    assert_eq!(other.claim_job().await["job"]["id"], waiting_job);
}

/// Single sign-on switched off refuses the credential and keeps it: its runner is not gone, only quiet, and what it
/// held goes back after ten minutes as from any other, to be offered to nobody while the switch is off.
#[tokio::test(flavor = "multi_thread")]
async fn work_of_a_confined_session_reaches_no_runner_while_single_sign_on_is_off() {
    let mut hub = scene().await;
    let (mut inside, _, mut runner) = let_in_with_a_runner(&mut hub).await;
    let taken = ask_run(&mut inside, "WEB-1").await;
    assert_eq!(runner.claim_run().await["run"]["id"], taken);
    let waiting_job = ask_job(&mut inside).await;

    // The same instance started again without `TEAM_HUB_SSO`.
    let app = App::new(Config { sso: false, ..hub.app.config.clone() }, modules()).unwrap();
    let router = build_router(app.clone());
    let mut admin = Client { router: router.clone(), ..hub.admin.clone() };
    let mut off = Client { router, ..runner.client.clone() };
    assert_eq!(off.refused(Method::POST, "/api/m/agents/runs/claim", Some(run_claim(&runner.id))).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sweep(&app), 0, "its runner may come back");
    let later = chrono::Utc::now() + chrono::Duration::minutes(11);
    assert_eq!(app.write(Actor::system("test"), |tx| hub_mod_agents::runs::requeue_stale(tx, later)).unwrap(), 1);

    let mut other = Runner::ready(&mut admin, "Next").await;
    assert_eq!((other.claim_run().await, other.claim_job().await), (Value::Null, Value::Null));
    assert_eq!(admin.get(&format!("/api/m/agents/runs/{taken}")).await["run"]["state"], "queued");
    assert_eq!(admin.get(&format!("/api/m/e2e/jobs/{waiting_job}")).await["job"]["state"], "queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_waits_or_is_suspended_gives_its_runner_nothing() {
    let mut hub = scene().await;
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    let mut runner = Runner::made_by(&mut olga, "Build server", false).await;
    let mut spare = Runner::made_by(&mut olga, "Spare", false).await;

    hub.admin.post("/api/admin/organizations/2/suspend", json!({ "reason": "Unpaid" })).await;
    assert_eq!(runner.client.refused(Method::POST, "/api/m/e2e/jobs/claim", Some(job_claim(&runner.id))).await, StatusCode::LOCKED, "suspended");
    hub.admin.post("/api/admin/organizations/2/restore", json!({})).await;
    assert_eq!(runner.claim_job().await, Value::Null, "restored: nothing is queued");

    olga.post("/api/org/deletion", json!({ "confirm": "Other company" })).await;
    assert_eq!(runner.client.refused(Method::POST, "/api/m/e2e/jobs/claim", Some(job_claim(&runner.id))).await, StatusCode::LOCKED, "to be deleted");
    // None is made then, and one is still revoked.
    assert_eq!(olga.refused(Method::POST, "/api/runner-credentials", Some(json!({ "name": "One more" }))).await, StatusCode::LOCKED);
    let id = olga.get("/api/runner-credentials").await[0]["id"].clone();
    olga.delete(&format!("/api/runner-credentials/{id}")).await;
    assert_eq!(spare.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);

    // Deleted, nothing of it signs in.
    let due = chrono::Utc::now() + chrono::Duration::days(8);
    assert!(hub_app::services::org_deletion::purge(&hub.app, 2, due).unwrap());
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM runner_credential"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_runs_are_taken_back_from_the_next_request_on() {
    let mut hub = scene().await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;
    assert_eq!(runner.claim_run().await["run"]["id"], run);
    let one = format!("/api/runner-credentials/{}", hub.admin.get("/api/runner-credentials").await[0]["id"]);
    let ways = |runner: &Runner| {
        let one = format!("/api/m/agents/runs/{run}");

        [
            ("/api/m/agents/runners/heartbeat".to_string(), beat(&runner.id)),
            ("/api/m/agents/runs/claim".to_string(), run_claim(&runner.id)),
            (format!("{one}/git-token"), json!({})),
            (format!("{one}/events"), json!({ "kind": "status", "text": "Still here" })),
        ]
    };

    hub.admin.patch(&one, json!({ "agentRuns": false })).await;
    for (path, body) in ways(&runner) {
        assert_eq!(runner.client.refused(Method::POST, &path, Some(body)).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(runner.claim_job().await, Value::Null, "test jobs it takes on");

    // Given back, it goes on with what it holds.
    hub.admin.patch(&one, json!({ "agentRuns": true })).await;
    for (path, body) in ways(&runner) {
        assert_eq!(runner.client.send(Method::POST, &path, Some(body)).await.0, StatusCode::OK, "{path}");
    }

    // Whoever let it run the instance no longer: nobody else took over what it is handed.
    let (_, ida_id) = hub.admin.member("Ida Next", "ida@example.com").await;
    hub.admin.patch(&format!("/api/users/{ida_id}"), json!({ "role": "admin" })).await;
    exec(&hub.app, "UPDATE user SET role = 'member' WHERE email = 'admin@example.com'");
    for (path, body) in ways(&runner) {
        assert_eq!(runner.client.refused(Method::POST, &path, Some(body)).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(runner.client.get("/api/runner").await["agentRuns"], false);
    assert_eq!(hub.admin.get("/api/runner-credentials").await[0]["agentRuns"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_made_in_a_session_an_identity_provider_let_in_says_so() {
    let mut hub = scene().await;
    let (mut olga, olga_id) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let mut inside = let_in(&hub.app, &hub.admin.router, 2, olga_id).await;
    Runner::made_by(&mut olga, "With the password", false).await;
    let mut runner = Runner::made_by(&mut inside, "Let in", false).await;

    assert_eq!(count(&hub.app, "SELECT count(*) FROM runner_credential WHERE confined = 1 AND name = 'Let in'"), 1);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM runner_credential WHERE confined = 0 AND name = 'With the password'"), 1);
    assert_eq!(runner.claim_job().await, Value::Null, "it works as the other does");

    // As an API token made so, it serves nobody who runs the instance.
    exec(&hub.app, &format!("UPDATE user SET role = 'admin' WHERE id = {olga_id}"));
    assert_eq!(runner.client.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_taken_by_one_made_in_such_a_session_stays_as_its_requester_asked() {
    let mut hub = scene().await;
    let mut runner = Runner::ready(&mut hub.admin, "Cloud").await;
    let run = ask_run(&mut hub.admin, "WEB-1").await;
    let (mut ola, ola_id) = hub.admin.member("Ola Owner", "ola@example.com").await;
    hub.admin.patch(&format!("/api/users/{ola_id}"), json!({ "orgRole": "owner" })).await;
    ola.get("/api/bootstrap").await;
    exec(&hub.app, &format!("UPDATE runner_credential SET confined = 1, user_id = {ola_id}"));

    assert_eq!(runner.claim_run().await["run"]["id"], run);
    assert_eq!(count(&hub.app, "SELECT count(*) FROM agent_run WHERE confined = 1"), 0);
}
