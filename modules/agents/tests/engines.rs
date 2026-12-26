//! Engines and providers of runs (TEAM-33, docs/agent-runs.md): a run asks for an engine and a
//! provider, a runner announces the engines it runs, and only a runner that announces a run's
//! engine with its provider takes the run, on every path a queued run is taken by. A run and a
//! runner from before engines are Claude Code with Anthropic, and behave as they always did.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use hub_app::app::set_org_setting;
use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::personal_keys;
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module, ModuleMeta};
use hub_core::{IssuePatch, NewIssue, Role};
use hub_mod_agents::types::{AgentEngine, AgentProvider, AgentRunKind};
use hub_mod_agents::{runs, worker, AgentsModule};
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World {
    app: App,
    router: Router,
    admin: AuthUser,
    token: String,
}

fn person(app: &App, name: &str, email: &str, role: Role) -> (AuthUser, String) {
    let org_role = if role == Role::Admin { OrgRole::Owner } else { OrgRole::Member };
    let new = NewUser { name: name.to_string(), email: email.to_string(), password: None, role: Some(role) };
    let (user, token) = app
        .write(Actor::default(), |tx| {
            let user = create_user(tx, FIRST_ORG, org_role, &new)?;
            let token = create_token(tx, user.id, FIRST_ORG, "agent")?;

            Ok((user, token))
        })
        .expect("a user with a token");

    (AuthUser { id: user.id, name: user.name, email: user.email, role, org: FIRST_ORG, org_role, via_token: true, confined: false, runner: None, through: Vec::new() }, token)
}

/// An instance with an administrator and a project WEB holding WEB-1 to WEB-4.
fn world() -> World {
    let directory = std::env::temp_dir().join(format!("team-hub-engines-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config::for_tests(directory), vec![Arc::new(AgentsModule)]).expect("the test application starts");
    let (admin, token) = person(&app, "Bartek Admin", "admin@example.com", Role::Admin);
    let router = Router::new().nest("/api/m/agents", AgentsModule.routes().unwrap()).with_state(app.clone());
    let project =
        NewProject { key: "WEB".to_string(), name: "Web".to_string(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };

    app.write(admin.actor(), |tx| create_project(tx, &admin, &project)).expect("a project");

    for summary in ["Login fails on Safari", "Checkout page", "Search is slow", "Dark mode"] {
        let fields = IssuePatch { summary: Some(summary.to_string()), ..Default::default() };

        app.write(admin.actor(), |tx| create_issue(tx, FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields })).expect("an issue");
    }

    World { app, router, admin, token }
}

impl World {
    async fn send(&self, token: &str, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/m/agents{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("a valid request");
        let response = self.router.clone().oneshot(request).await.expect("the router answers");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();

        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, token: &str, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.send(token, method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");

        value
    }

    async fn beat(&self, token: &str, beat: Value) {
        assert_eq!(self.ok(token, Method::POST, "/runners/heartbeat", Some(beat)).await, json!({ "ok": true }));
    }

    async fn start(&self, key: &str, body: Value) -> Value {
        let run = self.ok(&self.token, Method::POST, &format!("/issues/{key}/runs"), Some(body)).await;
        assert!(run["id"].is_i64(), "{run}");

        run
    }

    async fn claim(&self, token: &str, runner: &str) -> Value {
        self.ok(token, Method::POST, "/runs/claim", Some(json!({ "runnerId": runner, "kinds": ["implement", "custom"] }))).await
    }

    async fn run(&self, id: &Value) -> Value {
        self.ok(&self.token, Method::GET, &format!("/runs/{id}"), None).await["run"].clone()
    }

    async fn refusal(&self, method: Method, path: &str, body: Value) -> (StatusCode, String) {
        let (status, value) = self.send(&self.token, method, path, Some(body)).await;

        (status, value["error"]["message"].as_str().unwrap_or_default().to_string())
    }

    async fn tool(&self, name: &str, arguments: Value) -> (bool, Value) {
        let message = self
            .ok(&self.token, Method::POST, "/mcp", Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } })))
            .await;
        let text = message["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {message}"));

        (message["result"]["isError"] == true, serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
    }
}

/// A heartbeat as a runner from before engines sends it: no `engines`.
fn old_beat(runner: &str) -> Value {
    json!({ "runnerId": runner, "name": runner, "kinds": ["implement", "custom"], "version": "1.0.0" })
}

fn beat_with(runner: &str, engines: Value) -> Value {
    let mut beat = old_beat(runner);
    beat["engines"] = engines;

    beat
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_and_a_run_from_before_engines_are_claude_code_with_anthropic_as_today() {
    let world = world();
    world.beat(&world.token, old_beat("desk-1")).await;

    let run = world.start("WEB-1", json!({ "kind": "implement", "repo": "acme/shop", "model": "claude-opus-5-5" })).await;
    assert_eq!((&run["engine"], &run["provider"], &run["engineUnserved"]), (&json!("claude-code"), &Value::Null, &json!(false)), "{run}");

    let runners = world.ok(&world.token, Method::GET, "/runners", None).await;
    assert_eq!(runners[0]["engines"], json!([{ "engine": "claude-code", "providers": ["anthropic"] }]), "{runners}");

    let claimed = world.claim(&world.token, "desk-1").await;
    assert_eq!((&claimed["run"]["id"], &claimed["run"]["state"]), (&run["id"], &json!("claimed")));
    assert_eq!(
        (&claimed["run"]["engine"], &claimed["run"]["provider"], &claimed["run"]["model"]),
        (&json!("claude-code"), &Value::Null, &json!("claude-opus-5-5"))
    );
    let stored: (String, Option<String>) = world
        .app
        .read(|connection| Ok(connection.query_row("SELECT engine, engine_provider FROM agent_run", [], |row| Ok((row.get(0)?, row.get(1)?)))?))
        .unwrap();
    assert_eq!(stored, ("claude-code".to_string(), None), "nothing asked: the default, stored as such");

    // Asking for the default pair by name is the same as asking for nothing.
    let named = world.start("WEB-2", json!({ "kind": "implement", "engine": "claude-code", "provider": "anthropic" })).await;
    assert_eq!((&named["engine"], &named["provider"]), (&json!("claude-code"), &Value::Null));
    assert_eq!(world.claim(&world.token, "desk-1").await["run"]["id"], named["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_run_waits_with_the_reason_until_a_runner_that_announces_codex_takes_it() {
    let world = world();
    let (_, piotr) = person(&world.app, "Piotr Runner", "piotr@example.com", Role::Member);
    world.beat(&world.token, old_beat("claude-only")).await;
    world.beat(&world.token, beat_with("claude-named", json!(["claude-code"]))).await;

    let run = world.start("WEB-1", json!({ "kind": "implement", "repo": "acme/shop", "engine": "codex", "shared": true })).await;
    assert_eq!((&run["engine"], &run["provider"], &run["state"]), (&json!("codex"), &json!("openai"), &json!("queued")), "the engine's own provider");
    assert_eq!(run["engineUnserved"], true, "no connected runner announces Codex: {run}");

    assert_eq!(world.claim(&world.token, "claude-only").await, Value::Null, "a runner from before engines runs Claude Code only");
    assert_eq!(world.claim(&world.token, "claude-named").await, Value::Null, "nor one that announces only Claude Code");
    assert_eq!(world.run(&run["id"]).await["state"], "queued");

    // A newer runner's engines this server does not know are dropped, not refused.
    world.beat(&piotr, beat_with("piotr-codex", json!(["gemini", { "id": "codex", "providers": ["openai", "mistral"] }]))).await;
    let waiting = world.run(&run["id"]).await;
    assert_eq!(waiting["engineUnserved"], false, "a connected runner announces it now: {waiting}");
    let runners = world.ok(&piotr, Method::GET, "/runners", None).await;
    let announced = runners.as_array().unwrap().iter().find(|runner| runner["id"] == "piotr-codex").unwrap();
    assert_eq!(announced["engines"], json!([{ "engine": "codex", "providers": ["openai"] }]));

    let claimed = world.claim(&piotr, "piotr-codex").await;
    assert_eq!((&claimed["run"]["id"], &claimed["run"]["engine"], &claimed["run"]["provider"]), (&run["id"], &json!("codex"), &json!("openai")));
    assert_eq!(world.run(&run["id"]).await["engineUnserved"], false, "taken");

    // A runner that goes back to a version without engines runs Claude Code only again.
    let next = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex", "shared": true })).await;
    world.beat(&piotr, old_beat("piotr-codex")).await;
    assert_eq!(world.claim(&piotr, "piotr-codex").await, Value::Null);
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], true);

    // Only a connected runner serves a run.
    world.beat(&piotr, beat_with("piotr-codex", json!(["codex"]))).await;
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], false);

    // A run of Claude Code with Anthropic not sent by name never shows the reason, runners or none.
    let plain = world.start("WEB-3", json!({ "kind": "implement" })).await;
    world.app.db.write(|tx| Ok(tx.execute("UPDATE agent_runner SET last_seen_at = '2020-01-01T00:00:00.000Z'", [])?)).unwrap();
    assert_eq!(world.run(&plain["id"]).await["engineUnserved"], false);
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], true, "and a runner gone silent serves nothing");
}

/// TEAM-40: a cloud runner whose `RUNNER_ENGINES` left it no engine sends an empty list. That is
/// not the absent list of a runner from before engines: it is offered no run, not even Claude Code's.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_that_announces_an_empty_list_of_engines_is_offered_no_run() {
    let world = world();
    world.beat(&world.token, beat_with("no-engine", json!([]))).await;

    let run = world.start("WEB-1", json!({ "kind": "implement", "repo": "acme/shop" })).await;

    assert_eq!(world.claim(&world.token, "no-engine").await, Value::Null);
    assert_eq!(world.run(&run["id"]).await["state"], "queued");

    let runners = world.ok(&world.token, Method::GET, "/runners", None).await;
    assert_eq!(runners[0]["engines"], json!([]), "{runners}");

    // The same runner announcing Claude Code again takes it.
    world.beat(&world.token, beat_with("no-engine", json!(["claude-code"]))).await;
    assert_eq!(world.claim(&world.token, "no-engine").await["run"]["id"], run["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_that_announces_the_engine_but_would_never_be_given_the_run_does_not_serve_it() {
    let world = world();
    let (_, piotr) = person(&world.app, "Piotr Runner", "piotr@example.com", Role::Member);
    world.beat(&world.token, beat_with("mine", json!(["claude-code"]))).await;
    let mut pinned = beat_with("pinned-codex", json!(["codex"]));
    pinned["pinnedOnly"] = json!(true);
    world.beat(&world.token, pinned).await;

    // A runner that takes only the runs sent to it by name.
    let shared = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex", "shared": true })).await;
    assert_eq!(shared["engineUnserved"], true, "{shared}");
    assert_eq!(world.claim(&world.token, "pinned-codex").await, Value::Null);

    // Somebody else's runner of other kinds, or for other projects.
    let mut reviews = beat_with("piotr-codex", json!(["codex"]));
    reviews["kinds"] = json!(["review"]);
    world.beat(&piotr, reviews).await;
    assert_eq!(world.run(&shared["id"]).await["engineUnserved"], true, "it does not take runs of this kind");
    let mut elsewhere = beat_with("piotr-codex", json!(["codex"]));
    elsewhere["projects"] = json!(["SHOP"]);
    world.beat(&piotr, elsewhere).await;
    assert_eq!(world.run(&shared["id"]).await["engineUnserved"], true, "it does not work for this project");
    let mut here = beat_with("piotr-codex", json!(["codex"]));
    here["projects"] = json!([" web "]);
    world.beat(&piotr, here).await;
    assert_eq!(world.run(&shared["id"]).await["engineUnserved"], false, "it works for this project now");

    // Somebody else's runner is not given a run its requester did not share.
    let private = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex" })).await;
    assert_eq!((&private["shared"], &private["engineUnserved"]), (&json!(false), &json!(true)), "{private}");
    assert_eq!(world.claim(&piotr, "piotr-codex").await["run"]["id"], shared["id"]);
    assert_eq!(world.claim(&piotr, "piotr-codex").await, Value::Null);
    assert_eq!(world.run(&private["id"]).await["state"], "queued");

    // Until the requester's own runner announces it.
    world.beat(&world.token, beat_with("mine", json!(["claude-code", "codex"]))).await;
    assert_eq!(world.run(&private["id"]).await["engineUnserved"], false);
    assert_eq!(world.claim(&world.token, "mine").await["run"]["id"], private["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_a_run_asked_for_stays_on_it_when_a_runner_takes_it_and_so_does_its_model() {
    let world = world();
    world.beat(&world.token, old_beat("anthropic-only")).await;
    world.beat(&world.token, beat_with("openrouter-too", json!([{ "id": "claude-code", "providers": ["anthropic", "openrouter"] }]))).await;

    let run = world.start("WEB-1", json!({ "kind": "implement", "provider": "openrouter", "model": "anthropic/claude-sonnet-5.5" })).await;
    assert_eq!((&run["engine"], &run["provider"]), (&json!("claude-code"), &json!("openrouter")));

    assert_eq!(world.claim(&world.token, "anthropic-only").await, Value::Null, "a runner that announces no OpenRouter does not take it");

    let claimed = world.claim(&world.token, "openrouter-too").await;
    let held = world.run(&run["id"]).await;
    assert_eq!(claimed["run"]["id"], run["id"]);
    assert_eq!((&held["provider"], &held["model"]), (&json!("openrouter"), &json!("anthropic/claude-sonnet-5.5")), "kept at the claim: {held}");

    // A model of another provider than the one asked for is not one the engine can use there.
    world.beat(&world.token, beat_with("zai", json!([{ "id": "claude-code", "providers": ["zai"] }]))).await;
    let foreign = world.start("WEB-2", json!({ "kind": "implement", "provider": "zai", "model": "claude-opus-5-5" })).await;
    assert_eq!(world.claim(&world.token, "zai").await["run"]["id"], foreign["id"]);
    let held = world.run(&foreign["id"]).await;
    assert_eq!((&held["provider"], &held["model"]), (&json!("zai"), &Value::Null));

    let own = world.start("WEB-3", json!({ "kind": "implement", "provider": "zai", "model": "glm-5.4" })).await;
    assert_eq!(world.claim(&world.token, "zai").await["run"]["id"], own["id"]);
    assert_eq!(world.run(&own["id"]).await["model"], "glm-5.4");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pair_no_runner_can_ever_run_is_refused_when_the_run_is_started() {
    let world = world();

    for (body, message) in [
        (json!({ "kind": "implement", "engine": "codex", "provider": "anthropic" }), "The Codex engine does not work with Anthropic"),
        (json!({ "kind": "implement", "provider": "openai" }), "The Claude Code engine does not work with OpenAI"),
        (json!({ "kind": "implement", "engine": "codex", "provider": "openrouter" }), "The Codex engine does not work with OpenRouter"),
    ] {
        assert_eq!(world.refusal(Method::POST, "/issues/WEB-1/runs", body).await, (StatusCode::BAD_REQUEST, message.to_string()));
    }

    let (status, _) = world.send(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "implement", "engine": "gemini" }))).await;
    assert!(status.is_client_error(), "an engine this server does not know: {status}");

    // A project's run is the server's, which runs no engine.
    let (status, message) = world.refusal(Method::POST, "/projects/WEB/runs", json!({ "kind": "intake", "instructions": "A shop", "engine": "codex" })).await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "The server carries out a project's run; it takes no engine and no provider"));
    assert_eq!(world.app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM agent_run", [], |row| row.get::<_, i64>(0))?)).unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_sent_to_a_runner_by_name_or_started_on_ones_own_runner_needs_one_that_announces_its_engine() {
    let world = world();
    world.beat(&world.token, old_beat("claude-only")).await;
    world.beat(&world.token, beat_with("codex-too", json!(["claude-code", "codex"]))).await;

    let refused = "That runner does not announce the Codex engine with OpenAI";

    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-1/runs", json!({ "kind": "implement", "engine": "codex", "onRunner": "claude-only" })).await,
        (StatusCode::BAD_REQUEST, refused.to_string())
    );
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-1/runs", json!({ "kind": "implement", "engine": "codex", "runnerId": "claude-only" })).await,
        (StatusCode::BAD_REQUEST, refused.to_string())
    );
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-1/runs", json!({ "kind": "implement", "provider": "zai", "runnerId": "codex-too" })).await,
        (StatusCode::BAD_REQUEST, "That runner does not announce the Claude Code engine with Z.AI".to_string())
    );

    let sent = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex", "onRunner": "codex-too" })).await;
    assert_eq!((&sent["onRunner"], &sent["engineUnserved"]), (&json!("codex-too"), &json!(false)));
    assert_eq!(world.claim(&world.token, "codex-too").await["run"]["id"], sent["id"]);

    // A run sent by name whose runner stops announcing the engine, connected or not, waits with
    // the reason: nobody else takes it.
    let stranded = world.start("WEB-4", json!({ "kind": "implement", "engine": "codex", "onRunner": "codex-too" })).await;
    assert_eq!(stranded["engineUnserved"], false);
    world.beat(&world.token, old_beat("codex-too")).await;
    assert_eq!(world.claim(&world.token, "codex-too").await, Value::Null);
    // Another runner that announces Codex does not serve it: the run waits for its own.
    world.beat(&world.token, beat_with("other-codex", json!(["codex"]))).await;
    assert_eq!(world.claim(&world.token, "other-codex").await, Value::Null);
    assert_eq!(world.run(&stranded["id"]).await["engineUnserved"], true, "its runner is online but runs Claude Code only");
    world.beat(&world.token, beat_with("codex-too", json!(["claude-code", "codex"]))).await;

    let own = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex", "runnerId": "codex-too" })).await;
    assert_eq!((&own["state"], &own["runnerId"], &own["engine"]), (&json!("claimed"), &json!("codex-too"), &json!("codex")));

    // A runner from before engines still takes a plain run sent to it, as it always did.
    let plain = world.start("WEB-3", json!({ "kind": "implement", "onRunner": "claude-only" })).await;
    assert_eq!(world.run(&plain["id"]).await["engineUnserved"], false);
    assert_eq!(world.claim(&world.token, "claude-only").await["run"]["id"], plain["id"]);

    // A plain run sent by name waits with the reason too when its runner stops announcing
    // Claude Code with Anthropic.
    world.beat(&world.token, beat_with("other-codex", json!(["codex", "claude-code"]))).await;
    let plain = world.start("WEB-3", json!({ "kind": "implement", "onRunner": "other-codex" })).await;
    assert_eq!(plain["engineUnserved"], false);
    world.beat(&world.token, beat_with("other-codex", json!(["codex"]))).await;
    assert_eq!(world.claim(&world.token, "other-codex").await, Value::Null);
    assert_eq!(world.run(&plain["id"]).await["engineUnserved"], true, "it announces Codex only");
    world.beat(&world.token, beat_with("other-codex", json!(["codex", "claude-code"]))).await;
    assert_eq!(world.run(&plain["id"]).await["engineUnserved"], false);
    assert_eq!(world.claim(&world.token, "other-codex").await["run"]["id"], plain["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_client_takes_only_runs_for_claude_code_with_anthropic_and_lists_the_others_as_not_its_to_take() {
    let world = world();
    let codex = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex" })).await;
    let plain = world.start("WEB-2", json!({ "kind": "implement" })).await;

    let listed = world.tool("list_my_runs", json!({})).await.1;
    let entry = |id: &Value| listed.as_array().unwrap().iter().find(|run| &run["runId"] == id).cloned().unwrap();
    assert_eq!((&entry(&codex["id"])["takeable"], &entry(&codex["id"])["engine"], &entry(&codex["id"])["provider"]), (&json!(false), &json!("codex"), &json!("openai")));
    assert_eq!((&entry(&plain["id"])["takeable"], &entry(&plain["id"])["engine"]), (&json!(true), &json!("claude-code")));

    let (failed, said) = world.tool("report_progress", json!({ "runId": codex["id"], "text": "Reading." })).await;
    assert!(failed, "{said}");
    assert!(said.to_string().contains("This run is for the Codex engine with OpenAI; an MCP client takes only runs for Claude Code with Anthropic"), "{said}");
    assert_eq!(world.run(&codex["id"]).await["state"], "queued", "left for a runner");

    assert_eq!(world.tool("report_progress", json!({ "runId": plain["id"], "text": "Reading." })).await.0, false);
    assert_eq!(world.run(&plain["id"]).await["state"], "running");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_runs_no_engine_and_leaves_a_run_that_asked_for_one_to_a_runner() {
    let world = world();
    let settings = world.ok(&world.token, Method::PUT, "/settings", Some(json!({ "apiKey": "sk-test-key-1234", "apiUrl": "http://127.0.0.1:9" }))).await;
    assert_eq!(settings["serverStatus"], "ready", "the server would take a run of its kinds: {settings}");
    assert!(settings["serverKinds"].as_array().unwrap().contains(&json!("custom")), "{settings}");

    let codex = world.start("WEB-1", json!({ "kind": "custom", "engine": "codex" })).await;
    let zai = world.start("WEB-2", json!({ "kind": "custom", "provider": "zai" })).await;
    let app = world.app.clone();
    let took = tokio::task::spawn_blocking(move || worker::run_next(&app).expect("the worker")).await.unwrap();

    assert!(!took, "neither is the server's to take");
    assert_eq!((world.run(&codex["id"]).await["state"].clone(), world.run(&zai["id"]).await["state"].clone()), (json!("queued"), json!("queued")));

    // Beside a plain run of its kinds, the server takes that one, though the others are older.
    let plain = world.start("WEB-3", json!({ "kind": "custom" })).await;
    let app = world.app.clone();
    let took = tokio::task::spawn_blocking(move || worker::run_next(&app).expect("the worker")).await.unwrap();

    assert!(took, "the plain run is the server's");
    assert_ne!(world.run(&plain["id"]).await["state"], "queued");
    assert_eq!((world.run(&codex["id"]).await["state"].clone(), world.run(&zai["id"]).await["state"].clone()), (json!("queued"), json!("queued")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_server_let_go_of_keeps_the_engine_and_provider_it_asked_for_and_a_runner_gets_them() {
    let world = world();
    world.beat(&world.token, beat_with("desk", json!([{ "id": "claude-code", "providers": ["openrouter"] }]))).await;
    let run = world.start("WEB-1", json!({ "kind": "custom", "provider": "openrouter", "model": "anthropic/claude-haiku-5.5" })).await;
    let id = run["id"].as_i64().unwrap();

    // A run that went back to the queue, as after a restart, keeps what it asked for.
    world
        .app
        .write(Actor::system("test"), |tx| {
            runs::hold(tx, id, "server", "Server", None)?;
            tx.execute("UPDATE agent_run SET provider = 'anthropic' WHERE id = ?1", [id])?;
            runs::requeue_interrupted(tx).map(|_| ())
        })
        .unwrap();
    let queued = world.run(&run["id"]).await;
    assert_eq!((&queued["state"], &queued["provider"]), (&json!("queued"), &json!("openrouter")), "not what the server chose: {queued}");

    let row = world.app.read(|connection| runs::load(connection, id)).unwrap();
    assert_eq!(row.engine(), (AgentEngine::ClaudeCode, AgentProvider::OpenRouter));
    assert!(!row.asks_default_engine());

    let claimed = world.claim(&world.token, "desk").await;
    assert_eq!((&claimed["run"]["provider"], &claimed["run"]["model"]), (&json!("openrouter"), &json!("anthropic/claude-haiku-5.5")));
}

/// TEAM-34: a shared runner takes every pair it announces, each for a requester who stored the
/// key of the run's provider; a run whose provider's key is missing waits, and naming the runner
/// for it is refused with the key to add.
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_runner_takes_every_pair_it_announces_for_a_requester_with_that_providers_key() {
    let world = world();
    let in_the_browser = AuthUser { via_token: false, ..world.admin.clone() };
    world.app.db.write(|tx| personal_keys::set(&world.app, tx, &in_the_browser, runs::MODEL_KEY, "sk-ant-admin-0001")).expect("the key is stored");
    let mut shared = beat_with("cloud", json!(["claude-code", "codex", { "id": "claude-code", "providers": ["openrouter"] }]));
    shared["interactive"] = json!(false);
    shared["shared"] = json!(true);
    world.beat(&world.token, shared).await;
    // What `claim` hands the runner, before the route asks for what it works with (nothing here
    // gives git access, so the route would end these runs for want of it).
    let take = || {
        let wanted = runs::Claim { runner_id: "cloud".into(), kinds: vec![AgentRunKind::Implement], projects: None, run_id: None };

        world.app.write(world.admin.actor(), |tx| runs::claim(tx, &world.admin, &wanted)).expect("a claim")
    };

    let runners = world.ok(&world.token, Method::GET, "/runners", None).await;
    assert_eq!(
        runners[0]["engines"],
        json!([{ "engine": "claude-code", "providers": ["anthropic", "openrouter"] }, { "engine": "codex", "providers": ["openai"] }]),
        "{runners}"
    );

    // Only an Anthropic key is stored: the Codex and OpenRouter runs wait, served but not taken.
    let codex = world.start("WEB-1", json!({ "kind": "implement", "repo": "acme/shop", "engine": "codex", "shared": true })).await;
    let openrouter = world.start("WEB-2", json!({ "kind": "implement", "repo": "acme/shop", "provider": "openrouter", "shared": true })).await;
    assert_eq!((&codex["engineUnserved"], &openrouter["engineUnserved"]), (&json!(false), &json!(false)));
    assert_eq!(take(), None);
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "engine": "codex", "onRunner": "cloud" })).await,
        (StatusCode::CONFLICT, "A shared runner works with your own model key; add your OpenAI API key in Settings → My keys first".to_string())
    );
    // A pair it does not announce is refused for that, not for a key.
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "provider": "zai", "onRunner": "cloud" })).await,
        (StatusCode::BAD_REQUEST, "That runner does not announce the Claude Code engine with Z.AI".to_string())
    );

    // With the OpenRouter key stored, that run is taken; the Codex one still waits for its key.
    world.app.db.write(|tx| personal_keys::set(&world.app, tx, &in_the_browser, AgentProvider::OpenRouter.personal_key(), "sk-or-admin-0002")).unwrap();
    assert_eq!(json!(take()), openrouter["id"]);
    assert_eq!(take(), None);
    world.app.db.write(|tx| personal_keys::set(&world.app, tx, &in_the_browser, AgentProvider::OpenAi.personal_key(), "sk-openai-admin-0003")).unwrap();
    assert_eq!(json!(take()), codex["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_the_persons_own_codex_sign_in_goes_only_to_their_own_desktop_app() {
    let world = world();
    let (_, piotr) = person(&world.app, "Piotr Runner", "piotr@example.com", Role::Member);
    let sign_in = json!(["claude-code", "codex-login"]);
    world.beat(&world.token, beat_with("admin-desk", sign_in.clone())).await;
    world.beat(&piotr, beat_with("piotr-desk", sign_in.clone())).await;
    // A runner nobody sits at, and the team's, announce it in vain: they have nobody's sign-in.
    let mut service = beat_with("admin-service", sign_in.clone());
    service["interactive"] = json!(false);
    world.beat(&world.token, service).await;
    let mut cloud = beat_with("cloud", json!(["claude-code", "codex", "codex-login"]));
    cloud["interactive"] = json!(false);
    cloud["shared"] = json!(true);
    world.beat(&world.token, cloud).await;

    let runners = world.ok(&world.token, Method::GET, "/runners", None).await;
    let engines_of = |id: &str| runners.as_array().unwrap().iter().find(|runner| runner["id"] == id).unwrap()["engines"].clone();
    assert_eq!(engines_of("admin-desk"), json!([{ "engine": "claude-code", "providers": ["anthropic"] }, { "engine": "codex-login", "providers": ["openai"] }]));
    assert_eq!(engines_of("admin-service"), json!([{ "engine": "claude-code", "providers": ["anthropic"] }]), "{runners}");
    assert_eq!(engines_of("cloud"), json!([{ "engine": "claude-code", "providers": ["anthropic"] }, { "engine": "codex", "providers": ["openai"] }]));

    // Even a run that lets anyone's runner take it waits for its requester's own desktop app.
    let run = world.start("WEB-1", json!({ "kind": "implement", "repo": "acme/shop", "engine": "codex-login", "shared": true })).await;
    assert_eq!((&run["engine"], &run["provider"], &run["engineUnserved"]), (&json!("codex-login"), &json!("openai"), &json!(false)), "{run}");
    assert_eq!(world.claim(&piotr, "piotr-desk").await, Value::Null, "somebody else's computer would run it on their own sign-in");
    assert_eq!(world.claim(&world.token, "admin-service").await, Value::Null);
    assert_eq!(world.claim(&world.token, "cloud").await, Value::Null);
    assert_eq!(world.claim(&world.token, "admin-desk").await["run"]["id"], run["id"]);

    // With the requester's own desktop gone silent, nobody else serves it.
    let next = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex-login", "shared": true })).await;
    world.app.db.write(|tx| Ok(tx.execute("UPDATE agent_runner SET last_seen_at = '2020-01-01T00:00:00.000Z' WHERE id = 'admin-desk'", [])?)).unwrap();
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], true, "only other people's computers announce it");

    // Sent by name, or started on one's own runner: only one's own desktop app.
    let refused = "That runner does not announce the Codex (ChatGPT) engine with OpenAI";
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "engine": "codex-login", "onRunner": "admin-service" })).await,
        (StatusCode::BAD_REQUEST, refused.to_string())
    );
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "engine": "codex-login", "runnerId": "admin-service" })).await,
        (StatusCode::BAD_REQUEST, refused.to_string())
    );
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "engine": "codex-login", "onRunner": "piotr-desk" })).await.0,
        StatusCode::FORBIDDEN
    );

    // What a runner nobody sits at stored some other way does not count either.
    world
        .app
        .db
        .write(|tx| Ok(tx.execute("UPDATE agent_runner SET engines = '[\"claude-code/anthropic\",\"codex-login/openai\"]' WHERE id = 'admin-service'", [])?))
        .unwrap();
    assert_eq!(
        world.refusal(Method::POST, "/issues/WEB-3/runs", json!({ "kind": "implement", "engine": "codex-login", "onRunner": "admin-service" })).await,
        (StatusCode::BAD_REQUEST, "The Codex (ChatGPT) engine runs only on your own desktop app, with your own sign-in".to_string())
    );
    assert_eq!(world.claim(&world.token, "admin-service").await, Value::Null);
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], true);

    world.beat(&world.token, beat_with("admin-desk", sign_in)).await;
    assert_eq!(world.run(&next["id"]).await["engineUnserved"], false);
    let own = world.start("WEB-3", json!({ "kind": "implement", "engine": "codex-login", "runnerId": "admin-desk" })).await;
    assert_eq!((&own["state"], &own["engine"]), (&json!("claimed"), &json!("codex-login")));
}

/// A Codex run with an OpenAI key that names no model gets the organization's OpenAI model when a
/// runner takes it, so that the run says which model it ran on (TEAM-111). A run that names one
/// keeps it, and a run on a person's own ChatGPT sign-in gets none: Codex picks there.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_run_that_names_no_model_gets_the_organizations_openai_model_when_a_runner_takes_it() {
    let world = world();
    world.beat(&world.token, beat_with("codex-desk", json!(["codex", "codex-login"]))).await;

    let plain = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex" })).await;
    assert_eq!(plain["model"], Value::Null, "the server picks no model while the run waits: {plain}");
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], plain["id"]);
    assert_eq!(world.run(&plain["id"]).await["model"], "gpt-6.2-sol", "OpenAI's default, the organization having set none");

    world.app.db.write(|tx| set_org_setting(tx, FIRST_ORG, "agents:openai:default_model", &"gpt-6-luna")).unwrap();
    let organization = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], organization["id"]);
    assert_eq!(world.run(&organization["id"]).await["model"], "gpt-6-luna", "the organization's own OpenAI model");

    let named = world.start("WEB-3", json!({ "kind": "implement", "engine": "codex", "model": "gpt-6.2-astra" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], named["id"]);
    assert_eq!(world.run(&named["id"]).await["model"], "gpt-6.2-astra", "the model the person picked stays");

    let sign_in = world.start("WEB-4", json!({ "kind": "implement", "engine": "codex-login" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], sign_in["id"]);
    assert_eq!(world.run(&sign_in["id"]).await["model"], Value::Null, "on a ChatGPT sign-in Codex picks its own model");

    // A run its own runner started at once is the runner's to describe: it says which model it uses.
    let own = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex", "runnerId": "codex-desk" })).await;
    assert_eq!((&own["state"], &own["model"]), (&json!("claimed"), &Value::Null));
}

/// What a Codex run with an OpenAI key cost, when its runner says only the tokens: Codex reports
/// no price, so the server prices the run's totals with OpenAI's price list (TEAM-111). It never
/// replaces a cost the runner said, prices no model it has no prices for, and leaves the other
/// engines' runs alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_run_that_reports_only_its_tokens_is_priced_from_openais_price_list() {
    let world = world();
    world.beat(&world.token, beat_with("codex-desk", json!(["claude-code", "codex", "codex-login"]))).await;
    let report = |id: &Value, patch: Value| {
        let path = format!("/runs/{id}");
        let world = &world;
        async move { world.ok(&world.token, Method::PATCH, &path, Some(patch)).await }
    };

    let run = world.start("WEB-1", json!({ "kind": "implement", "engine": "codex" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], run["id"]);

    // Codex's usage is the session's running total: each report prices the totals, it adds nothing.
    report(&run["id"], json!({ "state": "running", "inputTokens": 50_000, "outputTokens": 100 })).await;
    let priced = world.run(&run["id"]).await;
    assert_eq!(priced["costUsd"], json!(0.101), "50,000 in at $2 and 100 out at $10 a million: {priced}");

    report(&run["id"], json!({ "state": "succeeded", "summary": "Done.", "inputTokens": 97_559, "outputTokens": 362 })).await;
    let done = world.run(&run["id"]).await;
    assert_eq!((&done["model"], &done["inputTokens"], &done["outputTokens"]), (&json!("gpt-6.2-sol"), &json!(97_559), &json!(362)));
    assert_eq!(done["costUsd"], json!(0.198738), "{done}");

    // A cost the runner says is the run's.
    let said = world.start("WEB-2", json!({ "kind": "implement", "engine": "codex" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], said["id"]);
    report(&said["id"], json!({ "inputTokens": 1000, "outputTokens": 10, "costUsd": 0.5 })).await;
    assert_eq!(world.run(&said["id"]).await["costUsd"], json!(0.5));
    report(&said["id"], json!({ "inputTokens": 2000, "outputTokens": 20 })).await;
    assert_eq!(world.run(&said["id"]).await["costUsd"], json!(0.5), "nor is it priced over later");

    // A model with no prices here is not priced at nothing.
    let unknown = world.start("WEB-3", json!({ "kind": "implement", "engine": "codex", "model": "gpt-7-preview" })).await;
    assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], unknown["id"]);
    report(&unknown["id"], json!({ "inputTokens": 1000, "outputTokens": 10 })).await;
    let unpriced = world.run(&unknown["id"]).await;
    assert_eq!((&unpriced["model"], &unpriced["costUsd"]), (&json!("gpt-7-preview"), &Value::Null));

    // The ChatGPT sign-in is paid by the person's plan, and Claude Code says its own cost.
    for (key, body) in [("WEB-4", json!({ "kind": "implement", "engine": "codex-login", "model": "gpt-6.2-sol" })), ("WEB-1", json!({ "kind": "implement", "model": "claude-sonnet-5-5" }))] {
        let other = world.start(key, body).await;
        assert_eq!(world.claim(&world.token, "codex-desk").await["run"]["id"], other["id"]);
        report(&other["id"], json!({ "inputTokens": 1000, "outputTokens": 10 })).await;
        assert_eq!(world.run(&other["id"]).await["costUsd"], Value::Null, "{key}");
    }
}

/// The module as it was before engines.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        AgentsModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        let all = AgentsModule.migrations();
        let engines = all.iter().position(|sql| sql.contains("ADD COLUMN engine_provider")).expect("the migration of engines");

        &all[..engines]
    }
}

#[test]
fn runs_and_runners_from_before_engines_become_claude_code_with_anthropic() {
    let directory = std::env::temp_dir().join(format!("team-hub-engines-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).expect("the application before");
        let (admin, _) = person(&app, "Ada", "ada@example.com", Role::Admin);
        let project =
            NewProject { key: "WEB".to_string(), name: "Web".to_string(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };

        app.write(admin.actor(), |tx| create_project(tx, &admin, &project)).expect("a project");
        app.write(admin.actor(), |tx| create_issue(tx, FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields: IssuePatch { summary: Some("One".to_string()), ..Default::default() } }))
            .expect("an issue");
        app.db
            .write(|tx| {
                let issue = "(SELECT id FROM issue LIMIT 1), (SELECT id FROM project LIMIT 1)";

                tx.execute(
                    &format!("INSERT INTO agent_run (issue_id, project_id, kind, requested_by, runner_id, state, provider, created_at) VALUES ({issue}, 'refine', ?1, 'server', 'succeeded', 'openai', '2026-12-01T10:00:00.000Z')"),
                    [admin.id],
                )?;
                tx.execute(&format!("INSERT INTO agent_run (issue_id, project_id, kind, requested_by, created_at) VALUES ({issue}, 'implement', ?1, '2026-12-01T10:00:00.000Z')"), [admin.id])?;
                Ok(tx.execute(
                    r#"INSERT INTO agent_runner (org_id, id, name, user_id, kinds, last_seen_at) VALUES (1, 'old', 'Old', ?1, '["implement"]', '2026-12-01T10:00:00.000Z')"#,
                    [admin.id],
                )?)
            })
            .expect("a run and a runner from before");
    }

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(AgentsModule)]).expect("the application after");
    let stored: Vec<(String, Option<String>, Option<String>)> = app
        .read(|connection| {
            let mut statement = connection.prepare("SELECT engine, engine_provider, provider FROM agent_run ORDER BY id")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<rusqlite::Result<_>>()?;

            Ok(rows)
        })
        .unwrap();
    assert_eq!(stored, [("claude-code".to_string(), None, Some("openai".to_string())), ("claude-code".to_string(), None, None)], "whom the server asked stays");

    let engines: Option<String> = app.read(|connection| Ok(connection.query_row("SELECT engines FROM agent_runner", [], |row| row.get(0))?)).unwrap();
    assert_eq!(engines, None, "a runner from before engines announced none");

    let ids: Vec<i64> = app.read(|connection| Ok(connection.prepare("SELECT id FROM agent_run ORDER BY id")?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)).unwrap();
    let (server_run, runner_run) = app.read(|connection| Ok((runs::load(connection, ids[0])?, runs::load(connection, ids[1])?))).unwrap();
    assert_eq!((server_run.run.engine, server_run.run.provider), (AgentEngine::ClaudeCode, Some(AgentProvider::OpenAi)));
    assert_eq!((runner_run.engine(), runner_run.asks_default_engine()), ((AgentEngine::ClaudeCode, AgentProvider::Anthropic), true));

    let _ = std::fs::remove_dir_all(&directory);
}
