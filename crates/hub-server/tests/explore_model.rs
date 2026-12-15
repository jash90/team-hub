//! An exploration with the organization's model (TEAM-27, `docs/e2e-jobs.md` → "Exploring the
//! app"): the model and key an owner set in Settings → AI agents go to the runner that claims an
//! exploration, and nowhere else; what the model cost counts toward the organization's monthly
//! cap. The agents module keeps the setting, the e2e module hands it on: both are switched on here.

mod common;

use axum::http::{Method, StatusCode};
use common::{other_org, test_app, Client};
use hub_app::App;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const KEY: &str = "sk-ant-org-model-key-0123456789";
const OPENAI_KEY: &str = "sk-openai-org-model-key-0123456789";
const ZAI_KEY: &str = "zai-org-model-key.0123456789";
const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";

struct Scene {
    app: App,
    admin: Client,
    /// A member who asks for explorations.
    dev: Client,
    /// The member's own runner, signed in with their API token.
    runner: Client,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    // No GitHub App installation reaches it here: kept for people's own runners (TEAM-96).
    admin.put("/api/m/e2e/projects/WEB/settings", json!({ "repo": "acme/shop", "ref": "main", "appUrl": "http://127.0.0.1:4173/shop", "ownRunnersOnly": true })).await;
    // A listing of the repository's tests by a list job of it: its explorations go to any runner that
    // explores, not only to one that makes a suite of its own (TEAM-24).
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind)
                 SELECT id, 'failed', 'acme/shop', 'main', 'on', 'on', 1, '2026-12-01T00:00:00.000Z', 'list' FROM project WHERE key = 'WEB'",
                [],
            )?;
            Ok(tx.execute(
                "INSERT INTO e2e_catalog (project_id, commit_sha, directory, git_ref, job_id, tests, listed_at)
                 SELECT id, 'feedfacefeedfacefeedfacefeedfacefeedface', '', 'main', ?1, '[]', '2026-12-01T00:00:00.000Z' FROM project WHERE key = 'WEB'",
                [tx.last_insert_rowid()],
            )?)
        })
        .unwrap();
    // A member of the organization, so of its open project.
    let (mut dev, _) = admin.member("Daria Dev", "daria@example.com").await;
    let token = dev.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut runner = Client::new(admin.router.clone());
    runner.bearer = Some(token);

    Scene { app, admin, dev, runner }
}

/// A claim from the runner on somebody's computer, which explores with the organization's model.
fn claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model"] })
}

/// A claim from a runner from before the organization's model (TEAM-25): it explores, but drops a
/// model, a key and a session it is handed.
fn older_claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's old laptop", "kinds": ["run", "list", "suites", "explore"] })
}

async fn explore(who: &mut Client, extra: Value) -> Value {
    let mut body = json!({ "kind": "explore", "goal": GOAL });
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());

    who.post("/api/m/e2e/projects/WEB/jobs", body).await
}

async fn refused(who: &mut Client, body: Value) -> (StatusCode, String) {
    let (status, answer) = who.send(Method::POST, "/api/m/e2e/projects/WEB/jobs", Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

/// Every text the database holds, in every table: where a key that was handed out must not be.
fn every_text(app: &App) -> Vec<String> {
    app.read(|connection| {
        let tables: Vec<String> = hub_app::db::query_all(connection, "SELECT name FROM sqlite_master WHERE type = 'table'", [], |row| row.get(0))?;
        let mut texts = Vec::new();

        for table in tables {
            let mut statement = connection.prepare(&format!("SELECT * FROM \"{table}\""))?;
            let columns = statement.column_count();
            let mut rows = statement.query([])?;

            while let Some(row) = rows.next()? {
                for column in 0..columns {
                    if let Ok(rusqlite::types::ValueRef::Text(text)) = row.get_ref(column) {
                        texts.push(format!("{table}: {}", String::from_utf8_lossy(text)));
                    }
                }
            }
        }

        Ok(texts)
    })
    .unwrap()
}

fn audited(app: &App, kind: &str) -> Vec<(String, Option<String>, Value)> {
    app.read(|connection| {
        hub_app::db::query_all(connection, "SELECT target_label, project, detail FROM org_audit WHERE kind = ?1 ORDER BY id", [kind], |row| {
            Ok((row.get(0)?, row.get(1)?, serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or(Value::Null)))
        })
    })
    .unwrap()
}

/// What `e2e explore` writes (`schema/report-v1.schema.json` of the e2e package), in the shape an
/// exploration on a direct provider really reports (seen with e2e 0.26.1 and `createAnthropic`):
/// the steps' model with its tokens, cache reads among the input tokens, and no estimated cost,
/// which e2e reads only from a gateway's or OpenRouter's answer.
fn report(steps: &[(&str, i64, i64, i64)]) -> String {
    let steps: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(index, (model, input, output, cached))| {
            json!({ "index": index, "kind": "agent", "label": "Survey the app", "status": "passed",
                    "model": { "provider": "anthropic.messages", "model": model, "endpoint": "provider-default", "adapterVersion": "executor/e2e-default-agent@2",
                               "policyVersion": "e2e-default-agent/2", "calls": 4, "tokenAccounting": "adapter-upper-bound",
                               "inputTokens": input, "outputTokens": output, "peakTokensPerCall": 1050, "cacheReadTokens": cached, "cacheWriteTokens": 0 } })
        })
        .collect();

    json!({ "schemaVersion": "report-1", "run": {
        "id": "explore-1", "status": "passed", "startedAt": "2026-12-08T10:00:00.000Z", "finishedAt": "2026-12-08T10:04:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "usage": { "modelTokens": 41000, "modelCachedTokens": 0 },
        "results": [{ "id": "0123456789abcdef0123456789abcdef", "titlePath": [GOAL], "file": "explore", "targetId": "web", "status": "passed",
                      "attempts": [{ "index": 0, "status": "passed", "steps": steps }] }],
        "explore": { "goal": GOAL, "budgets": { "maxSteps": 8, "timeoutMs": 600000 }, "ended": "finished", "steps": [], "findings": [] },
    } })
    .to_string()
}

/// The runner posts the report of job `id` and finishes it.
async fn deliver(runner: &mut Client, id: i64, report: &str) -> Value {
    let (status, stored) =
        runner.send_raw(&format!("/api/m/e2e/projects/WEB/runs?job={id}"), &[("content-type", "application/json".to_string())], report.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await;

    stored
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runner_that_claims_an_exploration_gets_the_organizations_model_and_key_and_nothing_else_shows_the_key() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "defaultModel": "claude-haiku-5-5", "exploreKeyToRunners": true })).await;

    let job = explore(&mut dev, json!({})).await;
    let id = job["id"].as_i64().unwrap();
    assert_eq!((&job["model"], &job["modelProvider"]), (&Value::Null, &Value::Null), "nothing is handed before a runner claims it");

    // Another organization's runner is offered nothing of this one's.
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let olgas = olga.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut olgas_runner = Client::new(admin.router.clone());
    olgas_runner.bearer = Some(olgas);
    assert_eq!(olgas_runner.post("/api/m/e2e/jobs/claim", claim("olgas-laptop")).await, Value::Null);

    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    assert_eq!(
        claimed["model"],
        json!({ "provider": "anthropic", "providerName": "Anthropic", "wire": "messages", "apiUrl": "https://api.anthropic.com",
                "model": "claude-haiku-5-5", "apiKey": KEY })
    );
    // The job shows which model went with it, and whose key.
    assert_eq!((&claimed["job"]["model"], &claimed["job"]["modelProvider"]), (&json!("claude-haiku-5-5"), &json!("anthropic")));

    // Handing it out is in the audit log, with the job and the runner: the key named, never shown.
    let handed = audited(&app, "secret.handed");
    assert_eq!(handed.len(), 1, "{handed:#?}");
    let (label, project, detail) = &handed[0];
    assert_eq!((label.as_str(), project.as_deref()), ("Anthropic model key → Daria's laptop", Some("WEB")));
    assert_eq!((&detail["jobId"], &detail["runner"], &detail["model"]), (&json!(id), &json!("Daria's laptop"), &json!("claude-haiku-5-5")));

    // The key is in no answer but the claim's, and stored nowhere as it is.
    runner.post(&format!("/api/m/e2e/jobs/{id}/log"), json!({ "lines": ["[runner] Model: Anthropic / claude-haiku-5-5 (the organization's key)"] })).await;
    let shown = [
        dev.get(&format!("/api/m/e2e/jobs/{id}")).await,
        dev.get("/api/m/e2e/projects/WEB/jobs").await,
        admin.get("/api/org/audit").await,
        dev.get("/api/m/agents/settings").await,
    ];
    for answer in shown {
        assert!(!answer.to_string().contains(KEY), "{answer}");
    }
    let stored: Vec<String> = every_text(&app).into_iter().filter(|text| text.contains(KEY)).collect();
    assert!(stored.is_empty(), "{stored:#?}");

    // A run job is handed no model at all.
    dev.post("/api/m/e2e/projects/WEB/jobs", json!({})).await;
    let run = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(run["job"]["kind"], "run");
    assert!(run.get("model").is_none(), "{run}");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_key_the_runner_gets_no_model_and_a_job_cannot_name_one() {
    let Scene { app, mut dev, mut runner, .. } = scene().await;

    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "model": "claude-sonnet-5-5" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("has no model key for explorations in Settings → AI agents"), "{message}");

    let id = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    // Present and null: the runner leaves the model to the suite.
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert_eq!(claimed["job"]["modelProvider"], Value::Null);
    assert!(audited(&app, "secret.handed").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_goes_to_runners_only_once_an_owner_lets_it() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    // A key set for the server's own runs, as before explorations took it.
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY })).await;
    assert_eq!(dev.get("/api/m/agents/settings").await["exploreKeyToRunners"], false);

    // A member who can edit the project asks for an exploration and claims it with their own
    // token: they get no key, and cannot name a model it would be asked with.
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "model": "claude-sonnet-5-5" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("has no model key for explorations"), "{message}");
    explore(&mut dev, json!({})).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert_eq!(claimed["job"]["modelProvider"], Value::Null);
    assert!(!claimed.to_string().contains(KEY), "{claimed}");
    assert!(audited(&app, "secret.handed").is_empty());

    // Once an owner lets it, the next exploration's runner gets it; the change is in the audit log.
    let changes = audited(&app, "settings.changed").len();
    let saved = admin.put("/api/m/agents/settings", json!({ "exploreKeyToRunners": true })).await;
    assert_eq!(saved["exploreKeyToRunners"], true);
    assert_eq!(audited(&app, "settings.changed").len(), changes + 1);
    explore(&mut dev, json!({})).await;
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["model"]["apiKey"], KEY);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_from_before_the_organizations_model_gets_no_key_is_charged_nothing_and_no_session() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 100.0, "exploreKeyToRunners": true })).await;

    // An exploration that names a session or a model waits for a runner that takes them, and
    // cannot be sent to an older one by name.
    let signed_in = explore(&mut dev, json!({ "session": "owner" })).await["id"].as_i64().unwrap();
    let named = explore(&mut dev, json!({ "model": "claude-opus-5-5" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", older_claim("darias-old-laptop")).await, Value::Null);
    for extra in [json!({ "session": "owner" }), json!({ "model": "claude-opus-5-5" })] {
        let mut body = json!({ "kind": "explore", "goal": GOAL, "onRunner": "darias-old-laptop" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (status, message) = refused(&mut dev, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}");
        assert!(message.contains("it cannot start signed in or use the organization's model"), "{message}");
    }
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], signed_in);
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], named);

    // One that names neither is the older runner's, with the suite's own model: no key goes, so
    // nothing is in the audit log, and failing while exploring charges nothing.
    let id = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", older_claim("darias-old-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert_eq!((&claimed["job"]["model"], &claimed["job"]["modelProvider"]), (&Value::Null, &Value::Null));
    assert!(audited(&app, "secret.handed").iter().all(|(_, _, detail)| detail["jobId"] != json!(id)));
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({ "error": "MODEL_UNAVAILABLE: agents.default has none" })).await;
    assert_eq!(admin.get("/api/m/agents/settings").await["spentThisMonthUsd"], 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_names_a_model_of_the_chosen_provider_and_the_runner_speaks_that_providers_wire() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;

    // A scheduled exploration's form offers the provider's models by name, as the explore dialog
    // does, their ids as the values (TEAM-26).
    let offered = dev.get("/api/projects/WEB/task-kinds/e2e.explore/fields/model/options").await;
    let opus = offered.as_array().expect("the options").iter().find(|option| option["value"] == "claude-opus-5-5").expect("Opus is offered").clone();
    assert_eq!(opus, json!({ "value": "claude-opus-5-5", "label": "Claude Opus 5.5" }));

    // A model of another provider than the one the organization chose is refused.
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "model": "gpt-6.2-sol" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.starts_with("gpt-6.2-sol is not one of the models of Anthropic, the organization's provider"), "{message}");

    let opus = explore(&mut dev, json!({ "model": "claude-opus-5-5" })).await;
    assert_eq!(opus["model"], "claude-opus-5-5");
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!((&claimed["model"]["model"], &claimed["model"]["wire"]), (&json!("claude-opus-5-5"), &json!("messages")));

    // A job asked for before the owner chose another provider gets that provider's default.
    let before = explore(&mut dev, json!({ "model": "claude-opus-5-5" })).await;
    admin
        .put("/api/m/agents/settings", json!({ "provider": "openai", "providers": [{ "id": "openai", "apiKey": OPENAI_KEY, "defaultModel": "gpt-6-luna" }] }))
        .await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], before["id"]);
    assert_eq!(
        claimed["model"],
        json!({ "provider": "openai", "providerName": "OpenAI", "wire": "chat", "apiUrl": "https://api.openai.com/v1", "model": "gpt-6-luna",
                "apiKey": OPENAI_KEY, "systemRole": "developer", "maxTokensField": "max_completion_tokens" })
    );

    // Z.AI (TEAM-10) speaks plain Chat Completions at its own address, with its GLM models.
    admin.put("/api/m/agents/settings", json!({ "provider": "zai", "providers": [{ "id": "zai", "apiKey": ZAI_KEY }] })).await;
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "model": "gpt-6-luna" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.starts_with("gpt-6-luna is not one of the models of Z.AI, the organization's provider"), "{message}");
    explore(&mut dev, json!({ "model": "glm-5.3" })).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(
        claimed["model"],
        json!({ "provider": "zai", "providerName": "Z.AI", "wire": "chat", "apiUrl": "https://api.z.ai/api/paas/v4", "model": "glm-5.3",
                "apiKey": ZAI_KEY, "systemRole": "system", "maxTokensField": "max_tokens" })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_starts_signed_in_as_a_session_it_names() {
    let Scene { mut dev, mut runner, .. } = scene().await;

    let job = explore(&mut dev, json!({ "session": " owner " })).await;
    assert_eq!(job["session"], "owner");
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["session"], "owner");

    for wrong in ["-owner", "--config=evil.ts", "two words", "owner;rm", ".hidden"] {
        let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "session": wrong })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(message.starts_with("A session is the name a setup test of the suite saves it under"), "{wrong}: {message}");
    }

    // Only an exploration takes one.
    assert_eq!(dev.post("/api/m/e2e/projects/WEB/jobs", json!({ "session": "owner" })).await["session"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_organizations_model_cost_an_exploration_counts_toward_the_monthly_cap() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 0.05, "exploreKeyToRunners": true })).await;

    let first = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    // Asked for while there is budget left; claimed once there is none.
    let waiting = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], first);

    // Claude Sonnet 5.5 at $2 in, $10 out, $0.20 cached in, per million tokens: 30,000 in, of them
    // 10,000 read from the cache, and 1,000 out are $0.052 (the report counts what was read from the
    // cache among the input tokens). The steps on a model of the suite's own cost the
    // organization's key nothing.
    let stored = deliver(&mut runner, first, &report(&[("claude-sonnet-5-5", 30_000, 1_000, 10_000), ("suites-own-model", 500_000, 50_000, 0)])).await;
    let spent = admin.get("/api/m/agents/settings").await;
    assert!((spent["spentThisMonthUsd"].as_f64().unwrap() - 0.052).abs() < 1e-9, "{spent}");
    assert_eq!(spent["serverStatus"], "cap_reached");
    // The run shows the cost its report did not give.
    let run = dev.get(&format!("/api/m/e2e/runs/{}", stored["run"]["id"])).await;
    assert!((run["run"]["costUsd"].as_f64().unwrap() - 0.052).abs() < 1e-9, "{}", run["run"]);

    // No new exploration starts with the key, and the one that waited fails with why.
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(message, "The organization has spent this month's budget for the model, so an exploration cannot use its key: an owner raises the monthly cap in Settings → AI agents");
    let (status, _) = runner.send(Method::POST, "/api/m/e2e/jobs/claim", Some(claim("darias-laptop"))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let ended = dev.get(&format!("/api/m/e2e/jobs/{waiting}")).await;
    assert_eq!(ended["job"]["state"], "failed");
    assert!(ended["job"]["error"].as_str().unwrap().contains("spent this month's budget"), "{ended}");
    assert_eq!(audited(&app, "secret.handed").len(), 1, "only the key that went out is in the log");

    // Raising the cap lets explorations start again.
    admin.put("/api/m/agents/settings", json!({ "monthlyCapUsd": 10.0 })).await;
    let next = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], next);

    // A run on the suite's own model, which won over the organization's, costs the key nothing.
    deliver(&mut runner, next, &report(&[("suites-own-model", 900_000, 90_000, 0)])).await;
    let spent = admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64().unwrap();
    assert!((spent - 0.052).abs() < 1e-9, "{spent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_ends_without_a_report_is_charged_an_estimate_and_one_on_the_suites_own_model_costs_nothing() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 100.0, "exploreKeyToRunners": true })).await;

    async fn next(dev: &mut Client, runner: &mut Client) -> i64 {
        let id = explore(dev, json!({})).await["id"].as_i64().unwrap();
        assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], id);

        id
    }
    async fn spent(admin: &mut Client) -> f64 {
        admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64().unwrap()
    }
    async fn cancelled(dev: &mut Client, runner: &mut Client, id: i64) {
        dev.post(&format!("/api/m/e2e/jobs/{id}/cancel"), json!({})).await;
        // The runner learns of it with its next word, which ends the job.
        assert_eq!(runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "step": "exploring" })).await["state"], "cancelled");
    }

    // A job that failed before exploring never ran the model.
    let id = next(&mut dev, &mut runner).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "cloning" })).await;
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({ "error": "acme/shop could not be checked out" })).await;
    assert_eq!(spent(&mut admin).await, 0.0);

    // Cancelled while exploring, with no report: 400,000 tokens in and 20,000 out of Claude Sonnet
    // 5.5, at $2 and $10 per million, are $1.
    let id = next(&mut dev, &mut runner).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    cancelled(&mut dev, &mut runner, id).await;
    assert!((spent(&mut admin).await - 1.0).abs() < 1e-9);

    // One that sent its report is charged for that alone ($0.052), not the estimate as well.
    let id = next(&mut dev, &mut runner).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "step": "uploading" })).await;
    deliver(&mut runner, id, &report(&[("claude-sonnet-5-5", 30_000, 1_000, 10_000)])).await;
    assert!((spent(&mut admin).await - 1.052).abs() < 1e-9);

    // The runner says the suite's own model ran: its steps cost the key nothing, though the
    // suite's model has the same id, and the job shows the suite's own.
    let id = next(&mut dev, &mut runner).await;
    let told = runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring", "suiteModel": true })).await;
    assert_eq!(told["modelProvider"], Value::Null, "{told}");
    deliver(&mut runner, id, &report(&[("claude-sonnet-5-5", 30_000, 1_000, 10_000)])).await;
    assert!((spent(&mut admin).await - 1.052).abs() < 1e-9);

    // Nor when it is cancelled.
    let id = next(&mut dev, &mut runner).await;
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring", "suiteModel": true })).await;
    cancelled(&mut dev, &mut runner, id).await;
    assert!((spent(&mut admin).await - 1.052).abs() < 1e-9);

    // An exploration of 16 steps (TEAM-133) is estimated at 50,000 tokens in and 2,500 out a step:
    // twice the 8 steps of e2e's default, $2.
    let id = explore(&mut dev, json!({ "maxSteps": 16 })).await["id"].as_i64().unwrap();
    let budgeted = json!({ "runnerId": "darias-laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "explore-budgets"] });
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", budgeted).await["job"]["id"], id);
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    cancelled(&mut dev, &mut runner, id).await;
    assert!((spent(&mut admin).await - 3.052).abs() < 1e-9);
}

/// A runner of today: it also verifies the tests made from an exploration (TEAM-30).
fn scenarios_claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "scenarios"] })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tests_made_from_an_exploration_are_verified_with_the_organizations_model_and_count_toward_the_cap() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 100.0, "exploreKeyToRunners": true })).await;

    // An exploration whose one step worked, which cost the key nothing (no steps on its model).
    let explored = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], explored);
    let mut record: Value = serde_json::from_str(&report(&[])).unwrap();
    record["run"]["explore"]["steps"] = json!([{ "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                                                 "startedAt": "2026-12-08T10:00:10.000Z", "durationMs": 19000 }]);
    let run = deliver(&mut runner, explored, &record.to_string()).await["run"]["id"].as_i64().unwrap();

    // Its tests take agent steps: their runner is handed the organization's model as the exploration's was.
    let job = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", scenarios_claim("darias-laptop")).await;
    assert_eq!((claimed["job"]["id"].as_i64(), claimed["job"]["kind"].as_str()), (Some(job), Some("scenarios")));
    assert_eq!((claimed["model"]["apiKey"].as_str(), claimed["model"]["wire"].as_str()), (Some(KEY), Some("messages")));
    assert_eq!(claimed["scenarios"]["files"].as_array().map(Vec::len), Some(1));
    let handed = audited(&app, "secret.handed");
    assert_eq!(handed.len(), 2, "{handed:#?}");
    assert_eq!(handed[1].2["jobId"], json!(job));
    runner.patch(&format!("/api/m/e2e/jobs/{job}"), json!({ "state": "running", "step": "verifying", "commit": "0123456789abcdef0123456789abcdef01234567" })).await;

    // What the verification's steps cost on that model counts toward the cap, as an exploration's
    // does: 30,000 in, of them 10,000 read from the cache, and 1,000 out of Claude Sonnet 5.5 are $0.052.
    let steps = json!([{ "index": 0, "kind": "agent", "label": "Change the quantities", "status": "passed",
                         "model": { "provider": "anthropic.messages", "model": "claude-sonnet-5-5", "calls": 4, "inputTokens": 30000, "outputTokens": 1000,
                                    "cacheReadTokens": 10000, "cacheWriteTokens": 0 } }]);
    let verified = json!({ "schemaVersion": "report-1", "run": {
        "id": "verify-1", "status": "passed", "startedAt": "2026-12-09T10:00:00.000Z", "finishedAt": "2026-12-09T10:01:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [{ "id": "0123456789abcdef0123456789abcdef", "titlePath": ["Cart quantities"], "file": format!("tests/exploration-{run}.e2e.ts"), "targetId": "web",
                      "status": "passed", "attempts": [{ "index": 0, "status": "passed", "steps": steps }] }]
    } });
    let (status, answer) = runner
        .send_raw(&format!("/api/m/e2e/jobs/{job}/scenarios-report?suite=e2e"), &[("content-type", "application/json".to_string())], verified.to_string().into_bytes())
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({ "verified": 1, "rejected": 0 }));
    let done = runner.post(&format!("/api/m/e2e/jobs/{job}/finish"), json!({})).await;
    assert_eq!(done["state"], "succeeded");
    let spent = admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64().unwrap();
    assert!((spent - 0.052).abs() < 1e-9, "{spent}");
    // No GitHub App reaches the repository here: the job says why no pull request was opened, once
    // the background of `finish` has asked (TEAM-63).
    let mut shown = dev.get(&format!("/api/m/e2e/jobs/{job}/scenarios")).await;
    for _ in 0..200 {
        if shown["pullRequestState"] != "opening" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        shown = dev.get(&format!("/api/m/e2e/jobs/{job}/scenarios")).await;
    }
    assert_eq!(shown["pullRequestState"], "failed");
    assert!(shown["pullRequestError"].as_str().unwrap().contains("acme/shop"), "{shown}");

    // Cancelled while verifying, with no report: charged the estimate, $1, so a cancel does not get around the cap.
    let job = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", scenarios_claim("darias-laptop")).await["job"]["id"], job);
    runner.patch(&format!("/api/m/e2e/jobs/{job}"), json!({ "state": "running", "step": "verifying" })).await;
    dev.post(&format!("/api/m/e2e/jobs/{job}/cancel"), json!({})).await;
    assert_eq!(runner.patch(&format!("/api/m/e2e/jobs/{job}"), json!({ "step": "verifying" })).await["state"], "cancelled");
    let spent = admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64().unwrap();
    assert!((spent - 1.052).abs() < 1e-9, "{spent}");
    assert!(every_text(&app).iter().all(|text| !text.contains(KEY)), "the key is stored nowhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn explorations_may_have_a_provider_and_model_of_their_own_charged_at_its_prices_and_fall_back_when_its_key_goes() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    // Anthropic stays the organization's default; explorations are given OpenAI's GPT-6.2 Sol (TEAM-12).
    let saved = admin
        .put(
            "/api/m/agents/settings",
            json!({ "apiKey": KEY, "exploreKeyToRunners": true, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }],
                    "activityModels": [{ "activity": "explore", "provider": "openai", "model": "gpt-6.2-sol" }] }),
        )
        .await;
    let explore_entry = |settings: &Value| settings["activityModels"].as_array().unwrap().iter().find(|entry| entry["activity"] == "explore").cloned().unwrap();
    assert_eq!(saved["provider"], "anthropic");
    assert_eq!(
        (explore_entry(&saved)["effectiveProvider"].clone(), explore_entry(&saved)["effectiveModel"].clone(), explore_entry(&saved)["fallsBack"].clone()),
        (json!("openai"), json!("gpt-6.2-sol"), json!(false))
    );

    // A job is checked against the models of the provider of explorations, not the default's.
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "model": "claude-opus-5-5" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.starts_with("claude-opus-5-5 is not one of the models of OpenAI"), "{message}");

    // The job's own choice wins over the activity's model; without one the activity's model goes.
    let named = explore(&mut dev, json!({ "model": "gpt-6-luna" })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!((&claimed["job"]["id"], &claimed["model"]["model"], &claimed["model"]["apiKey"]), (&json!(named), &json!("gpt-6-luna"), &json!(OPENAI_KEY)));
    runner.post(&format!("/api/m/e2e/jobs/{named}/finish"), json!({ "error": "stopped" })).await;

    let id = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    assert_eq!(
        claimed["model"],
        json!({ "provider": "openai", "providerName": "OpenAI", "wire": "chat", "apiUrl": "https://api.openai.com/v1", "model": "gpt-6.2-sol",
                "apiKey": OPENAI_KEY, "systemRole": "developer", "maxTokensField": "max_completion_tokens" })
    );
    assert_eq!(claimed["job"]["modelProvider"], "openai");
    let handed = audited(&app, "secret.handed");
    assert_eq!(handed.last().unwrap().0, "OpenAI model key → Daria's laptop");

    // Charged at OpenAI's prices for Sol ($2 in, $0.10 cached, $10 out): 20,000 plain in, 10,000
    // cached and 1,000 out are $0.051, where Claude Sonnet's prices would make $0.052.
    deliver(&mut runner, id, &report(&[("gpt-6.2-sol", 30_000, 1_000, 10_000)])).await;
    let spent = admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64().unwrap();
    assert!((spent - 0.051).abs() < 1e-9, "{spent}");

    // OpenAI's key is removed: explorations fall back to the organization's default, and say so.
    let cleared = admin.put("/api/m/agents/settings", json!({ "providers": [{ "id": "openai", "clearApiKey": true }] })).await;
    let entry = explore_entry(&cleared);
    assert_eq!(
        (&entry["provider"], &entry["effectiveProvider"], &entry["effectiveModel"], &entry["fallsBack"], &entry["ready"]),
        (&json!("openai"), &json!("anthropic"), &json!("claude-sonnet-5-5"), &json!(true), &json!(true))
    );
    // The owner agreed to hand OpenAI's key, not Anthropic's: none goes until they agree again.
    assert_eq!(cleared["exploreKeyToRunners"], false);
    explore(&mut dev, json!({})).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert!(!claimed.to_string().contains(KEY), "{claimed}");

    assert_eq!(admin.put("/api/m/agents/settings", json!({ "exploreKeyToRunners": true })).await["exploreKeyToRunners"], true);
    explore(&mut dev, json!({})).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!((&claimed["model"]["provider"], &claimed["model"]["model"], &claimed["model"]["apiKey"]), (&json!("anthropic"), &json!("claude-sonnet-5-5"), &json!(KEY)));
}

/// The consent to hand runners a key is for the key of the provider explorations asked when it was
/// given (TEAM-12): giving explorations another provider does not hand that one's key unasked.
#[tokio::test(flavor = "multi_thread")]
async fn giving_explorations_another_provider_withholds_its_key_until_an_owner_agrees_again() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    // Agreed while explorations ask the default, Anthropic; OpenAI has a key for other activities.
    let agreed = admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }] })).await;
    assert_eq!(agreed["exploreKeyToRunners"], true);

    // Explorations are given OpenAI: the consent reads off, and the runner gets no key at all.
    let assigned = admin.put("/api/m/agents/settings", json!({ "activityModels": [{ "activity": "explore", "provider": "openai" }] })).await;
    assert_eq!(assigned["exploreKeyToRunners"], false);
    explore(&mut dev, json!({})).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert!(!claimed.to_string().contains(OPENAI_KEY) && !claimed.to_string().contains(KEY), "{claimed}");
    assert!(audited(&app, "secret.handed").is_empty());

    // An owner agrees for OpenAI: its key goes.
    assert_eq!(admin.put("/api/m/agents/settings", json!({ "exploreKeyToRunners": true })).await["exploreKeyToRunners"], true);
    explore(&mut dev, json!({})).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!((&claimed["model"]["provider"], &claimed["model"]["apiKey"]), (&json!("openai"), &json!(OPENAI_KEY)));

    // Back on the default: that consent was for OpenAI, so Anthropic's key waits for another.
    let back = admin.put("/api/m/agents/settings", json!({ "activityModels": [{ "activity": "explore", "provider": null }] })).await;
    assert_eq!(back["exploreKeyToRunners"], false);
    explore(&mut dev, json!({})).await;
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await.get("model"), Some(&Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn explorations_on_a_provider_of_their_own_are_held_to_the_cap_though_the_default_has_no_key() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    // Only OpenAI has a key; Anthropic, the default, has none. Explorations are given OpenAI (TEAM-12).
    admin
        .put(
            "/api/m/agents/settings",
            json!({ "exploreKeyToRunners": true, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }], "activityModels": [{ "activity": "explore", "provider": "openai" }] }),
        )
        .await;
    explore(&mut dev, json!({ "model": "gpt-6-luna" })).await;
    let claimed = runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!((&claimed["model"]["provider"], &claimed["model"]["model"], &claimed["model"]["apiKey"]), (&json!("openai"), &json!("gpt-6-luna"), &json!(OPENAI_KEY)));

    // The cap is spent: no exploration starts with OpenAI's key, though the default has none to spend.
    admin.put("/api/m/agents/settings", json!({ "monthlyCapUsd": 0.0 })).await;
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(message.starts_with("The organization has spent this month's budget for the model"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tests_made_from_an_exploration_are_verified_with_the_provider_and_model_of_explorations() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin
        .put(
            "/api/m/agents/settings",
            json!({ "apiKey": KEY, "exploreKeyToRunners": true, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }],
                    "activityModels": [{ "activity": "explore", "provider": "openai", "model": "gpt-6-luna" }] }),
        )
        .await;
    let explored = explore(&mut dev, json!({})).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await["job"]["id"], explored);
    let mut record: Value = serde_json::from_str(&report(&[])).unwrap();
    record["run"]["explore"]["steps"] = json!([{ "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                                                 "startedAt": "2026-12-08T10:00:10.000Z", "durationMs": 19000 }]);
    let run = deliver(&mut runner, explored, &record.to_string()).await["run"]["id"].as_i64().unwrap();

    // The tests made from it go by the same activity: OpenAI's key and Luna, not the default's.
    let job = dev.post(&format!("/api/m/e2e/runs/{run}/scenarios"), json!({ "steps": [1] })).await["job"]["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", scenarios_claim("darias-laptop")).await;
    assert_eq!((claimed["job"]["id"].as_i64(), claimed["job"]["kind"].as_str()), (Some(job), Some("scenarios")));
    assert_eq!((&claimed["model"]["provider"], &claimed["model"]["model"], &claimed["model"]["apiKey"]), (&json!("openai"), &json!("gpt-6-luna"), &json!(OPENAI_KEY)));
    assert_eq!(claimed["job"]["modelProvider"], "openai");
}

/// A runner that runs scenarios composed of library steps (TEAM-84) with the organization's model.
fn scenario_run_claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run"] })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_scenario_runs_with_the_provider_of_explorations_though_the_default_has_no_key() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    // Only OpenAI has a key; Anthropic, the default, has none. Explorations are given OpenAI (TEAM-12).
    admin
        .put(
            "/api/m/agents/settings",
            json!({ "exploreKeyToRunners": true, "providers": [{ "id": "openai", "apiKey": OPENAI_KEY }],
                    "activityModels": [{ "activity": "explore", "provider": "openai", "model": "gpt-6-luna" }] }),
        )
        .await;
    let step = dev.post("/api/m/e2e/projects/WEB/library/steps", json!({ "title": "Cart", "instruction": "Open the cart" })).await["step"]["id"].as_i64().unwrap();
    let scenario = dev.post("/api/m/e2e/projects/WEB/library/scenarios", json!({ "name": "Cart", "steps": [{ "stepId": step }] })).await["id"].as_i64().unwrap();
    let runs = format!("/api/m/e2e/library/scenarios/{scenario}/runs");

    let (status, started) = dev.send(Method::POST, &runs, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let claimed = runner.post("/api/m/e2e/jobs/claim", scenario_run_claim("darias-laptop")).await;
    assert_eq!((claimed["job"]["id"].as_i64(), claimed["job"]["kind"].as_str()), (started["jobId"].as_i64(), Some("scenario-run")));
    assert_eq!((&claimed["model"]["provider"], &claimed["model"]["model"], &claimed["model"]["apiKey"]), (&json!("openai"), &json!("gpt-6-luna"), &json!(OPENAI_KEY)));

    // The cap is spent: no scenario starts with OpenAI's key, though the default has none to spend.
    admin.put("/api/m/agents/settings", json!({ "monthlyCapUsd": 0.0 })).await;
    let (status, refused) = dev.send(Method::POST, &runs, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(refused["error"]["message"].as_str().unwrap_or_default().starts_with("The organization has spent this month's budget for the model"), "{refused}");
}

/// A scheduled exploration (TEAM-26) offers the models of the provider explorations ask, not the default's.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_exploration_offers_the_models_of_the_provider_of_explorations() {
    let Scene { mut admin, mut dev, .. } = scene().await;
    admin
        .put(
            "/api/m/agents/settings",
            json!({ "exploreKeyToRunners": true, "providers": [{ "id": "anthropic", "apiKey": KEY }, { "id": "openai", "apiKey": OPENAI_KEY }],
                    "activityModels": [{ "activity": "explore", "provider": "openai" }] }),
        )
        .await;

    let options = dev.get("/api/projects/WEB/task-kinds/e2e.explore/fields/model/options").await;
    let ids: Vec<&str> = options.as_array().unwrap().iter().filter_map(|option| option["value"].as_str()).collect();
    assert!(ids.contains(&"gpt-6-luna"), "{options}");
    assert!(!ids.iter().any(|id| id.starts_with("claude")), "{options}");
}

/// A claim from the member's own desktop app while it holds their Codex (ChatGPT) sign-in (TEAM-134).
fn codex_claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "explore-codex-login"] })
}

const NOT_YOUR_DESKTOP: &str =
    "An exploration on your Codex sign-in goes to your own desktop app: pick it under Where it is carried out, or use the organization's key";
const BAD_MODEL_SOURCE: &str =
    "An exploration runs on the organization's key (\"org\"), on your own Codex sign-in (\"codex-login\") or on your own Claude subscription (\"claude-login\")";

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_codex_sign_in_hands_nothing_of_the_organizations_and_costs_it_nothing() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    // The organization's key is there, and its month's budget is spent: neither matters to the sign-in.
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 0.0, "exploreKeyToRunners": true })).await;
    assert_eq!(refused(&mut dev, json!({ "kind": "explore", "goal": GOAL })).await.0, StatusCode::CONFLICT);
    // The desktop app says it is there, signed in to Codex.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await, Value::Null);

    let job = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await;
    let id = job["id"].as_i64().unwrap();
    // No model named: Codex's default for explorations.
    assert_eq!((&job["model"], &job["modelSource"], &job["modelProvider"]), (&json!("gpt-6.3-astra"), &json!("codex-login"), &Value::Null), "{job}");

    let claimed = runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    // Present and null: no key of the organization's; the job says what to explore on.
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert_eq!((&claimed["job"]["model"], &claimed["job"]["modelSource"], &claimed["job"]["modelProvider"]), (&json!("gpt-6.3-astra"), &json!("codex-login"), &Value::Null));
    assert!(audited(&app, "secret.handed").is_empty());
    assert!(!claimed.to_string().contains(KEY));

    // Cancelled while exploring, with no report: nothing is charged.
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    dev.post(&format!("/api/m/e2e/jobs/{id}/cancel"), json!({})).await;
    assert_eq!(runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "step": "exploring" })).await["state"], "cancelled");
    assert_eq!(admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64(), Some(0.0));

    // One with a model of its own, and a report whose steps used it: still nothing charged.
    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "model": "gpt-6.2-sol", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    assert_eq!((claimed["job"]["id"].as_i64(), &claimed["job"]["model"]), (Some(id), &json!("gpt-6.2-sol")));
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    deliver(&mut runner, id, &report(&[("gpt-6.2-sol", 300_000, 10_000, 0)])).await;
    let settings = admin.get("/api/m/agents/settings").await;
    assert_eq!(settings["spentThisMonthUsd"].as_f64(), Some(0.0), "{settings}");
    let done = dev.get(&format!("/api/m/e2e/jobs/{id}")).await;
    assert_eq!((&done["job"]["modelSource"], &done["job"]["modelProvider"]), (&json!("codex-login"), &Value::Null), "{done}");
    assert!(audited(&app, "secret.handed").is_empty());

    // A suite that brings its own model: the job shows the suite's own, as for the organization's.
    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    let told = runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring", "suiteModel": true })).await;
    assert_eq!((&told["modelSource"], &told["modelProvider"]), (&Value::Null, &Value::Null), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_codex_sign_in_goes_only_to_their_own_desktop_app_signed_in() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    let asked = |extra: Value| {
        let mut body = json!({ "kind": "explore", "goal": GOAL, "modelSource": "codex-login" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        body
    };

    // The member's desktop app, signed in; the same app before it signed in; a service of theirs; the
    // admin's computer; the team's runner.
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    runner.post("/api/m/e2e/jobs/claim", claim("darias-other-laptop")).await;
    runner
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "darias-service", "interactive": false, "kinds": ["run", "explore", "org-model", "explore-codex-login"] }))
        .await;
    let admins = admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut admins_runner = Client::new(admin.router.clone());
    admins_runner.bearer = Some(admins);
    admins_runner.post("/api/m/e2e/jobs/claim", codex_claim("admins-laptop")).await;
    admins_runner
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "team-runner", "interactive": false, "shared": true, "kinds": ["run", "explore", "org-model", "explore-codex-login"] }))
        .await;

    // Left to the queue, or sent to anything but the member's own desktop app: each says so.
    for (extra, why) in [
        (json!({}), NOT_YOUR_DESKTOP),
        (json!({ "onRunner": "admins-laptop" }), NOT_YOUR_DESKTOP),
        (json!({ "onRunner": "darias-service" }), NOT_YOUR_DESKTOP),
        (json!({ "onRunner": "team-runner" }), NOT_YOUR_DESKTOP),
        (json!({ "onRunner": "nobodys-laptop" }), NOT_YOUR_DESKTOP),
        (json!({ "onRunner": "darias-other-laptop" }), "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key"),
        (json!({ "onRunner": "darias-laptop", "model": "GPT 6" }), "A Codex model is named like gpt-6.3-astra: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter"),
        (json!({ "onRunner": "darias-laptop", "model": "openai/gpt-6.3-astra" }), "A Codex model is named like gpt-6.3-astra: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter"),
        (json!({ "onRunner": "darias-laptop", "modelSource": "chatgpt" }), BAD_MODEL_SOURCE),
        (
            json!({ "onRunner": "darias-laptop", "taskId": 1 }),
            "A scheduled exploration runs on the organization's key: an exploration on your Codex sign-in is started by you, on your desktop app",
        ),
    ] {
        let (status, message) = refused(&mut dev, asked(extra.clone())).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, why), "{extra}");
    }

    // Any other kind of job keeps nothing of it.
    let run = dev.post("/api/m/e2e/projects/WEB/jobs", json!({ "kind": "run", "modelSource": "codex-login", "onRunner": "darias-laptop" })).await;
    assert_eq!(run["modelSource"], Value::Null, "{run}");
    dev.post(&format!("/api/m/e2e/jobs/{}/cancel", run["id"]), json!({})).await;

    // Sent to the member's own app, it waits while that app is signed out, and goes to nobody else.
    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await, Value::Null);
    assert_eq!(admins_runner.post("/api/m/e2e/jobs/claim", codex_claim("admins-laptop")).await, Value::Null);
    // A service of the member's own that says the same is not their desktop app.
    let service = json!({ "runnerId": "darias-laptop", "interactive": false, "kinds": ["run", "explore", "org-model", "explore-codex-login"] });
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", service).await, Value::Null);
    // Signed in again: it takes it.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await["job"]["id"], id);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_codex_sign_in_needs_no_runner_that_takes_the_organizations_model() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    // The member's desktop app signed in to Codex, but saying nothing of the organization's model: the
    // Codex model it is handed is not the organization's, so neither sending it there nor its claim asks that.
    let without_org_model = json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "explore-codex-login"] });
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", without_org_model.clone()).await, Value::Null);

    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "model": "gpt-6.2-sol", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", without_org_model).await;
    assert_eq!((claimed["job"]["id"].as_i64(), &claimed["job"]["model"], &claimed["job"]["modelSource"]), (Some(id), &json!("gpt-6.2-sol"), &json!("codex-login")), "{claimed}");
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
}

/// The same desktop app while its Codex sign-in is at its usage limit (TEAM-156): it names no
/// "explore-codex-login" and says until when.
fn limited_claim(runner_id: &str, until: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model"], "codexLimitedUntil": until })
}

/// The log lines of job `id`, as its page reads them.
async fn log_of(who: &mut Client, id: i64) -> Vec<String> {
    let detail = who.get(&format!("/api/m/e2e/jobs/{id}")).await;

    detail["log"].as_array().unwrap().iter().map(|line| line["text"].as_str().unwrap().to_string()).collect()
}

const LIMIT_REACHED: &str = "MODEL_PROVIDER_FAILED: The usage limit has been reached";

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_exploration_given_back_waits_for_its_desktop_and_fails_after_three() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    let admins = admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut admins_runner = Client::new(admin.router.clone());
    admins_runner.bearer = Some(admins);

    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "model": "gpt-6.2-sol", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let release = format!("/api/m/e2e/jobs/{id}/release");
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await["job"]["id"], id);
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;

    // The limit is reached before a report came: the job goes back to the queue, for the same desktop
    // app, on the same sign-in and model, and says why it waits and until when.
    let given = runner.post(&release, json!({ "reason": LIMIT_REACHED, "until": "2026-12-19T09:20:00+01:00" })).await;
    assert_eq!(
        (&given["state"], &given["onRunner"], &given["model"], &given["modelSource"], &given["modelProvider"]),
        (&json!("queued"), &json!("darias-laptop"), &json!("gpt-6.2-sol"), &json!("codex-login"), &Value::Null),
        "{given}"
    );
    assert_eq!((&given["runnerName"], &given["startedAt"], &given["step"], &given["error"]), (&Value::Null, &Value::Null, &Value::Null, &Value::Null), "{given}");
    assert_eq!(
        (&given["releasedCount"], &given["waitingReason"], &given["waitingUntil"]),
        (&json!(1), &json!(LIMIT_REACHED), &json!("2026-12-19T08:20:00.000Z")),
        "{given}"
    );
    assert!(log_of(&mut dev, id).await.contains(&format!("[server] Given back by Daria's laptop: {LIMIT_REACHED}")));
    // Given back again, it is no longer this runner's: it has to claim it first.
    assert_eq!(runner.send(Method::POST, &release, Some(json!({ "reason": LIMIT_REACHED }))).await.0, StatusCode::FORBIDDEN);

    // While the limit is on, the desktop app does not name the sign-in, and nobody else's runner takes it.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", limited_claim("darias-laptop", "2026-12-19T08:20:00Z")).await, Value::Null);
    assert_eq!(admins_runner.post("/api/m/e2e/jobs/claim", codex_claim("admins-laptop")).await, Value::Null);
    assert_eq!(dev.get(&format!("/api/m/e2e/jobs/{id}")).await["job"]["state"], "queued");

    // Once it resets the same app takes it again, with the goal as it was typed: the claim adds the hint
    // about the file chooser to what it hands on, not to the job.
    let again = runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    assert_eq!((again["job"]["id"].as_i64(), &again["job"]["model"]), (Some(id), &json!("gpt-6.2-sol")), "{again}");
    let job = dev.get(&format!("/api/m/e2e/jobs/{id}")).await["job"].clone();
    assert_eq!((&job["state"], &job["goal"], &job["releasedCount"]), (&json!("claimed"), &json!(GOAL), &json!(1)), "{job}");
    assert_eq!((&job["waitingReason"], &job["waitingUntil"]), (&Value::Null, &Value::Null), "a claim clears the wait: {job}");

    // A second time it waits again, without a time this once.
    let given = runner.post(&release, json!({ "reason": LIMIT_REACHED })).await;
    assert_eq!((&given["state"], &given["releasedCount"], &given["waitingUntil"]), (&json!("queued"), &json!(2), &Value::Null), "{given}");

    // The third time it fails with the reason instead of waiting once more.
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    let failed = runner.post(&release, json!({ "reason": LIMIT_REACHED, "until": "2026-12-20T09:20:00Z" })).await;
    assert_eq!((&failed["state"], &failed["error"], &failed["releasedCount"]), (&json!("failed"), &json!(LIMIT_REACHED), &json!(3)), "{failed}");
    assert!(failed["finishedAt"].is_string());
    assert_eq!(log_of(&mut dev, id).await.iter().filter(|line| line.starts_with("[server] Given back by")).count(), 3);
    // Ended, it is given back no more.
    assert_eq!(runner.send(Method::POST, &release, Some(json!({ "reason": LIMIT_REACHED }))).await.0, StatusCode::CONFLICT);
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_its_runner_gives_a_job_back_and_never_one_with_a_report() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    let back = |id: i64| format!("/api/m/e2e/jobs/{id}/release");
    let reason = json!({ "reason": LIMIT_REACHED });

    // Queued and not claimed: nobody's to give back.
    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.send(Method::POST, &back(id), Some(reason.clone())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(runner.send(Method::POST, &back(9999), Some(reason.clone())).await.0, StatusCode::NOT_FOUND);

    // Claimed: not by anybody else, an administrator included; and with a reason, and a time that reads as one.
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    assert_eq!(admin.send(Method::POST, &back(id), Some(reason.clone())).await.0, StatusCode::FORBIDDEN);
    for (body, why) in [
        (json!({}), "\"reason\" is required: why the runner gives the job back"),
        (json!({ "reason": "  " }), "\"reason\" is required: why the runner gives the job back"),
        (json!({ "reason": LIMIT_REACHED, "until": "Dec 19th, 2026 9:20 AM" }), "\"until\" is a time like 2026-12-19T09:20:00Z: when the job can be taken again"),
    ] {
        let (status, answer) = runner.send(Method::POST, &back(id), Some(body.clone())).await;
        assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some(why)), "{body}");
    }

    // Its report has arrived: the exploration is done, and is finished as it is.
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    let (status, stored) =
        runner.send_raw(&format!("/api/m/e2e/projects/WEB/runs?job={id}"), &[("content-type", "application/json".to_string())], report(&[("gpt-6.3-astra", 1000, 100, 0)]).into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    let (status, answer) = runner.send(Method::POST, &back(id), Some(reason.clone())).await;
    assert_eq!(
        (status, answer["error"]["message"].as_str()),
        (StatusCode::CONFLICT, Some("The report of this exploration, or of this batch of tests, has arrived: finish the job instead of giving it back"))
    );
    assert_eq!(runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    // An exploration on the organization's key would be charged twice, and any other job has nothing to wait for.
    let not_releasable = "Only an exploration on its requester's own sign-in, or tests verified on their Claude subscription, are given back: any other job is finished, with the reason when it failed";
    let org = explore(&mut dev, json!({ "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let run = dev.post("/api/m/e2e/projects/WEB/jobs", json!({ "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    for id in [org, run] {
        assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await["job"]["id"], id);
        let (status, answer) = runner.send(Method::POST, &back(id), Some(reason.clone())).await;
        assert_eq!((status, answer["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some(not_releasable)), "job {id}");
        runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({ "error": "stopped" })).await;
    }

    // One somebody asked to stop ends cancelled, instead of waiting for the sign-in.
    let id = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await;
    dev.post(&format!("/api/m/e2e/jobs/{id}/cancel"), json!({})).await;
    let stopped = runner.post(&back(id), reason.clone()).await;
    assert_eq!((&stopped["state"], &stopped["releasedCount"]), (&json!("cancelled"), &json!(0)), "{stopped}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limited_desktop_still_takes_new_codex_explorations_which_wait() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    let ahead = (chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    let past = (chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
    let limit_of = |runners: &Value| -> Value {
        let laptop = runners.as_array().unwrap().iter().find(|runner| runner["id"] == "darias-laptop").expect("the laptop is listed");

        laptop["work"].as_array().unwrap().iter().find(|work| work["module"] == "e2e").unwrap()["codexLimitedUntil"].clone()
    };

    // The desktop app says its sign-in is at its limit for two more hours.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", limited_claim("darias-laptop", &ahead)).await, Value::Null);
    let shown = limit_of(&dev.get("/api/runners").await);
    assert!(shown.as_str().is_some_and(|until| until.ends_with('Z') && until.len() == 24), "{shown}");
    // Only its person, who may send it work on that sign-in, sees it.
    assert_eq!(limit_of(&admin.get("/api/runners").await), Value::Null);

    // A new exploration on the sign-in is taken, and waits for it.
    let job = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await;
    let id = job["id"].as_i64().unwrap();
    assert_eq!((&job["state"], &job["waitingReason"]), (&json!("queued"), &Value::Null), "{job}");
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", limited_claim("darias-laptop", &ahead)).await, Value::Null);

    // A time that cannot be read is no limit, and one gone by is none either: signed out, as before.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", limited_claim("darias-laptop", "tomorrow")).await, Value::Null);
    assert_eq!(limit_of(&dev.get("/api/runners").await), Value::Null);
    runner.post("/api/m/e2e/jobs/claim", limited_claim("darias-laptop", &past)).await;
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "modelSource": "codex-login", "onRunner": "darias-laptop" })).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::BAD_REQUEST, "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key")
    );

    // The limit reset: the app names the sign-in again, says nothing of a limit, and takes the job.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await["job"]["id"], id);
    assert_eq!(limit_of(&dev.get("/api/runners").await), Value::Null);
}

/// A claim from the member's own desktop app while its Claude Code login is their Claude subscription
/// (TEAM-157).
fn claude_claim(runner_id: &str) -> Value {
    json!({ "runnerId": runner_id, "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "org-model", "explore-claude-login"] })
}

const NOT_YOUR_DESKTOP_FOR_CLAUDE: &str =
    "An exploration on your Claude subscription goes to your own desktop app: pick it under Where it is carried out, or use the organization's key";
const NOT_SIGNED_IN_TO_CLAUDE: &str =
    "Your desktop app does not see a Claude subscription: sign in to Claude Code with your Claude account on that computer (an older app: update it first), or use the organization's key";
const BAD_CLAUDE_MODEL: &str =
    "A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter";

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_claude_subscription_hands_nothing_of_the_organizations_and_costs_it_nothing() {
    let Scene { app, mut admin, mut dev, mut runner } = scene().await;
    // The organization's key is there, and its month's budget is spent: neither matters to the subscription.
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "monthlyCapUsd": 0.0, "exploreKeyToRunners": true })).await;
    assert_eq!(refused(&mut dev, json!({ "kind": "explore", "goal": GOAL })).await.0, StatusCode::CONFLICT);
    // The desktop app says it is there, on a Claude subscription.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await, Value::Null);

    let job = explore(&mut dev, json!({ "modelSource": "claude-login", "onRunner": "darias-laptop" })).await;
    let id = job["id"].as_i64().unwrap();
    // No model named: Claude's default for explorations.
    assert_eq!((&job["model"], &job["modelSource"], &job["modelProvider"]), (&json!("claude-sonnet-5-5"), &json!("claude-login"), &Value::Null), "{job}");

    let claimed = runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    assert_eq!(claimed["job"]["id"], id);
    // Present and null: no key of the organization's; the job says what to explore on.
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
    assert_eq!(
        (&claimed["job"]["model"], &claimed["job"]["modelSource"], &claimed["job"]["modelProvider"]),
        (&json!("claude-sonnet-5-5"), &json!("claude-login"), &Value::Null)
    );
    assert!(audited(&app, "secret.handed").is_empty());
    assert!(!claimed.to_string().contains(KEY));

    // Cancelled while exploring, with no report: nothing is charged.
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    dev.post(&format!("/api/m/e2e/jobs/{id}/cancel"), json!({})).await;
    assert_eq!(runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "step": "exploring" })).await["state"], "cancelled");
    assert_eq!(admin.get("/api/m/agents/settings").await["spentThisMonthUsd"].as_f64(), Some(0.0));

    // One with a model of its own, and a report whose steps used it: still nothing charged, though the
    // organization's provider is Anthropic and knows that model's prices.
    let id = explore(&mut dev, json!({ "modelSource": "claude-login", "model": "claude-opus-5-5", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    assert_eq!((claimed["job"]["id"].as_i64(), &claimed["job"]["model"]), (Some(id), &json!("claude-opus-5-5")));
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    deliver(&mut runner, id, &report(&[("claude-opus-5-5", 300_000, 10_000, 0)])).await;
    let settings = admin.get("/api/m/agents/settings").await;
    assert_eq!(settings["spentThisMonthUsd"].as_f64(), Some(0.0), "{settings}");
    let done = dev.get(&format!("/api/m/e2e/jobs/{id}")).await;
    assert_eq!((&done["job"]["modelSource"], &done["job"]["modelProvider"]), (&json!("claude-login"), &Value::Null), "{done}");
    assert!(audited(&app, "secret.handed").is_empty());

    // A suite that brings its own model: the job shows the suite's own, as for the organization's.
    let id = explore(&mut dev, json!({ "modelSource": "claude-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    let told = runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring", "suiteModel": true })).await;
    assert_eq!((&told["modelSource"], &told["modelProvider"]), (&Value::Null, &Value::Null), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_claude_subscription_goes_only_to_their_own_desktop_app_on_it() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    let asked = |extra: Value| {
        let mut body = json!({ "kind": "explore", "goal": GOAL, "modelSource": "claude-login" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        body
    };

    // The member's desktop app on the subscription; the same app without it; one signed in to Codex
    // only; a service of theirs; the admin's computer; the team's runner.
    runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    runner.post("/api/m/e2e/jobs/claim", claim("darias-other-laptop")).await;
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-codex-laptop")).await;
    runner
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "darias-service", "interactive": false, "kinds": ["run", "explore", "org-model", "explore-claude-login"] }))
        .await;
    let admins = admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut admins_runner = Client::new(admin.router.clone());
    admins_runner.bearer = Some(admins);
    admins_runner.post("/api/m/e2e/jobs/claim", claude_claim("admins-laptop")).await;
    admins_runner
        .post("/api/m/e2e/jobs/claim", json!({ "runnerId": "team-runner", "interactive": false, "shared": true, "kinds": ["run", "explore", "org-model", "explore-claude-login"] }))
        .await;

    // Left to the queue, or sent to anything but the member's own desktop app on the subscription: each says so.
    for (extra, why) in [
        (json!({}), NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (json!({ "onRunner": "admins-laptop" }), NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (json!({ "onRunner": "darias-service" }), NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (json!({ "onRunner": "team-runner" }), NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (json!({ "onRunner": "nobodys-laptop" }), NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (json!({ "onRunner": "darias-other-laptop" }), NOT_SIGNED_IN_TO_CLAUDE),
        // A Codex sign-in is no Claude subscription.
        (json!({ "onRunner": "darias-codex-laptop" }), NOT_SIGNED_IN_TO_CLAUDE),
        (json!({ "onRunner": "darias-laptop", "model": "Claude Sonnet" }), BAD_CLAUDE_MODEL),
        (json!({ "onRunner": "darias-laptop", "model": "anthropic/claude-sonnet-5-5" }), BAD_CLAUDE_MODEL),
        (json!({ "onRunner": "darias-laptop", "modelSource": "claude" }), BAD_MODEL_SOURCE),
        (
            json!({ "onRunner": "darias-laptop", "taskId": 1 }),
            "A scheduled exploration runs on the organization's key: an exploration on your Claude subscription is started by you, on your desktop app",
        ),
    ] {
        let (status, message) = refused(&mut dev, asked(extra.clone())).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, why), "{extra}");
    }

    // ... and the other way round: a desktop app on the Claude subscription holds no Codex sign-in.
    let (status, message) = refused(&mut dev, json!({ "kind": "explore", "goal": GOAL, "modelSource": "codex-login", "onRunner": "darias-laptop" })).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::BAD_REQUEST, "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key")
    );

    // Any other kind of job keeps nothing of it.
    let run = dev.post("/api/m/e2e/projects/WEB/jobs", json!({ "kind": "run", "modelSource": "claude-login", "onRunner": "darias-laptop" })).await;
    assert_eq!(run["modelSource"], Value::Null, "{run}");
    dev.post(&format!("/api/m/e2e/jobs/{}/cancel", run["id"]), json!({})).await;

    // Sent to the member's own app, it waits while that app is not on the subscription, and goes to nobody else.
    let id = explore(&mut dev, json!({ "modelSource": "claude-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await, Value::Null);
    // Signed in to Codex but not to Claude: still not this one's.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-laptop")).await, Value::Null);
    assert_eq!(admins_runner.post("/api/m/e2e/jobs/claim", claude_claim("admins-laptop")).await, Value::Null);
    // A service of the member's own that says the same is not their desktop app.
    let service = json!({ "runnerId": "darias-laptop", "interactive": false, "kinds": ["run", "explore", "org-model", "explore-claude-login"] });
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", service).await, Value::Null);
    // On the subscription again: it takes it.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await["job"]["id"], id);

    // A Codex exploration sent to an app that names both sign-ins goes to it, and one on the subscription
    // never to an app on Codex alone.
    let both = json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop", "kinds": ["run", "explore", "org-model", "explore-codex-login", "explore-claude-login"] });
    runner.post(&format!("/api/m/e2e/jobs/{id}/finish"), json!({ "error": "stopped" })).await;
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", both.clone()).await, Value::Null);
    let codex = explore(&mut dev, json!({ "modelSource": "codex-login", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await, Value::Null);
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", both).await["job"]["id"], codex);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_on_the_requesters_claude_subscription_needs_no_runner_that_takes_the_organizations_model() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    // The member's desktop app on the subscription, but saying nothing of the organization's model: the
    // Claude model it is handed is not the organization's, so neither sending it there nor its claim asks that.
    let without_org_model = json!({ "runnerId": "darias-laptop", "runnerName": "Daria's laptop", "kinds": ["run", "list", "suites", "explore", "explore-claude-login"] });
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", without_org_model.clone()).await, Value::Null);

    let id = explore(&mut dev, json!({ "modelSource": "claude-login", "model": "claude-haiku-5-5", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/api/m/e2e/jobs/claim", without_org_model).await;
    assert_eq!(
        (claimed["job"]["id"].as_i64(), &claimed["job"]["model"], &claimed["job"]["modelSource"]),
        (Some(id), &json!("claude-haiku-5-5"), &json!("claude-login")),
        "{claimed}"
    );
    assert_eq!(claimed.get("model"), Some(&Value::Null), "{claimed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_exploration_given_back_waits_for_its_desktop_on_the_same_model() {
    let Scene { mut admin, mut dev, mut runner, .. } = scene().await;
    admin.put("/api/m/agents/settings", json!({ "apiKey": KEY, "exploreKeyToRunners": true })).await;
    runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;

    let id = explore(&mut dev, json!({ "modelSource": "claude-login", "model": "claude-opus-5-5", "onRunner": "darias-laptop" })).await["id"].as_i64().unwrap();
    let release = format!("/api/m/e2e/jobs/{id}/release");
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await["job"]["id"], id);
    runner.patch(&format!("/api/m/e2e/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;

    // The subscription's limit is reached before a report came: back to the queue, for the same app, on
    // the same subscription and model.
    let reason = "Claude usage limit reached";
    let given = runner.post(&release, json!({ "reason": reason, "until": "2026-12-19T09:20:00Z" })).await;
    assert_eq!(
        (&given["state"], &given["onRunner"], &given["model"], &given["modelSource"], &given["modelProvider"], &given["releasedCount"]),
        (&json!("queued"), &json!("darias-laptop"), &json!("claude-opus-5-5"), &json!("claude-login"), &Value::Null, &json!(1)),
        "{given}"
    );
    assert_eq!((&given["waitingReason"], &given["waitingUntil"]), (&json!(reason), &json!("2026-12-19T09:20:00.000Z")), "{given}");

    // While the app names no subscription it waits; once it does, the same app takes it again.
    assert_eq!(runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await, Value::Null);
    let again = runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    assert_eq!((again["job"]["id"].as_i64(), &again["job"]["model"], again.get("model")), (Some(id), &json!("claude-opus-5-5"), Some(&Value::Null)), "{again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runners_list_says_which_desktop_app_explores_on_a_claude_subscription() {
    let Scene { mut dev, mut runner, .. } = scene().await;
    let engines_of = |runners: &Value, id: &str| -> Value {
        let found = runners.as_array().unwrap().iter().find(|runner| runner["id"] == id).expect("the runner is listed");

        found["work"].as_array().unwrap().iter().find(|work| work["module"] == "e2e").unwrap()["engines"].clone()
    };

    runner.post("/api/m/e2e/jobs/claim", claude_claim("darias-laptop")).await;
    runner.post("/api/m/e2e/jobs/claim", codex_claim("darias-codex-laptop")).await;
    let listed = dev.get("/api/runners").await;
    assert_eq!(engines_of(&listed, "darias-laptop"), json!(["claude-login"]));
    // A Codex sign-in is announced by the agent work, not here.
    assert_eq!(engines_of(&listed, "darias-codex-laptop"), json!([]));

    // Off the subscription, it says nothing of it.
    runner.post("/api/m/e2e/jobs/claim", claim("darias-laptop")).await;
    assert_eq!(engines_of(&dev.get("/api/runners").await, "darias-laptop"), json!([]));
}
