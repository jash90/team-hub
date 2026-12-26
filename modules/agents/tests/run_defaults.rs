//! The engine, provider and model a run in code is ordered with by default (TEAM-39): a project's
//! default and a person's own, the person's first, then the project's, then Claude Code with
//! Anthropic and the organization's default model. Only pairs that work and models the engine can
//! use with the provider are stored; each organization keeps its own; a default only fills the
//! web's picker and never changes a run that names no engine.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use hub_app::app::set_org_setting;
use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{add_member, OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module};
use hub_core::{IssuePatch, NewIssue, Role};
use hub_mod_agents::run_defaults;
use hub_mod_agents::types::{AgentEngine, AgentProvider, AgentRunChoice, AgentRunDefaultSource};
use hub_mod_agents::{runs, AgentsModule};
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

/// An instance with an administrator and a project WEB holding WEB-1.
fn world() -> World {
    let directory = std::env::temp_dir().join(format!("team-hub-run-defaults-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config::for_tests(directory), vec![Arc::new(AgentsModule)]).expect("the test application starts");
    let (admin, token) = person(&app, "Bartek Admin", "admin@example.com", Role::Admin);
    let router = Router::new().nest("/api/m/agents", AgentsModule.routes().unwrap()).with_state(app.clone());
    let project =
        NewProject { key: "WEB".to_string(), name: "Web".to_string(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };

    app.write(admin.actor(), |tx| create_project(tx, &admin, &project)).expect("a project");
    let fields = IssuePatch { summary: Some("Login fails on Safari".to_string()), ..Default::default() };
    app.write(admin.actor(), |tx| create_issue(tx, FIRST_ORG, &NewIssue { project_key: "WEB".to_string(), fields })).expect("an issue");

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

    async fn defaults(&self, token: &str) -> Value {
        self.ok(token, Method::GET, "/run-defaults?project=WEB", None).await
    }

    async fn refusal(&self, token: &str, method: Method, path: &str, body: Value) -> (StatusCode, String) {
        let (status, value) = self.send(token, method, path, Some(body)).await;

        (status, value["error"]["message"].as_str().unwrap_or_default().to_string())
    }
}

fn choice(engine: &str, provider: &str, model: Option<&str>) -> Value {
    json!({ "engine": engine, "provider": provider, "model": model })
}

#[tokio::test(flavor = "multi_thread")]
async fn without_defaults_a_run_in_code_starts_as_today_with_claude_code_anthropic_and_the_organizations_default_model() {
    let world = world();
    let defaults = world.defaults(&world.token).await;

    assert_eq!((&defaults["personal"], &defaults["project"]), (&Value::Null, &Value::Null));
    assert_eq!(defaults["resolved"], choice("claude-code", "anthropic", None));
    assert_eq!(defaults["source"], json!("organization"));
    // Every pair that works, each with the model a run for it gets when none is picked.
    assert_eq!(
        defaults["pairs"],
        json!([
            { "engine": "claude-code", "provider": "anthropic", "defaultModel": "claude-sonnet-5-5" },
            { "engine": "claude-code", "provider": "openrouter", "defaultModel": "anthropic/claude-sonnet-5.5" },
            { "engine": "claude-code", "provider": "zai", "defaultModel": "glm-5.4" },
            { "engine": "codex", "provider": "openai", "defaultModel": "gpt-6.2-sol" },
            // Codex on the person's own sign-in (TEAM-100): the same models as Codex with a key.
            { "engine": "codex-login", "provider": "openai", "defaultModel": "gpt-6.2-sol" },
        ]),
    );

    // The organization's default model is the pair's, as long as the engine can use it: Claude Code
    // on OpenRouter takes only `anthropic/…` models, so another default falls back to OpenRouter's own.
    world
        .app
        .db
        .write(|tx| {
            set_org_setting(tx, FIRST_ORG, "agents:default_model", &"claude-opus-5-5")?;
            set_org_setting(tx, FIRST_ORG, "agents:openrouter:default_model", &"openai/gpt-6.2-sol")
        })
        .unwrap();
    let pairs = world.defaults(&world.token).await["pairs"].clone();
    assert_eq!((&pairs[0]["defaultModel"], &pairs[1]["defaultModel"]), (&json!("claude-opus-5-5"), &json!("anthropic/claude-sonnet-5.5")));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_default_wins_over_the_projects_which_wins_over_claude_code_with_anthropic() {
    let world = world();
    let project = choice("codex", "openai", None);
    let personal = choice("claude-code", "zai", Some("glm-5.4"));

    let saved = world.ok(&world.token, Method::PUT, "/projects/WEB/run-default", Some(project.clone())).await;
    assert_eq!((&saved["project"], &saved["resolved"], &saved["source"]), (&project, &project, &json!("project")));

    world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(personal.clone())).await;
    let both = world.defaults(&world.token).await;
    assert_eq!((&both["personal"], &both["project"]), (&personal, &project));
    assert_eq!((&both["resolved"], &both["source"]), (&personal, &json!("personal")));
    // Without a project, the person's own alone: what their settings show.
    let own = world.ok(&world.token, Method::GET, "/run-defaults", None).await;
    assert_eq!((&own["project"], &own["resolved"]), (&Value::Null, &personal));

    // Cleared, the next one wins again.
    world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(Value::Null)).await;
    assert_eq!(world.defaults(&world.token).await["resolved"], project);
    world.ok(&world.token, Method::PUT, "/projects/WEB/run-default", Some(Value::Null)).await;
    let none = world.defaults(&world.token).await;
    assert_eq!((&none["resolved"], &none["source"]), (&choice("claude-code", "anthropic", None), &json!("organization")));

    // The same order, as the server computes it.
    let pick = |engine, provider| AgentRunChoice { engine, provider, model: None };
    let (codex, zai) = (pick(AgentEngine::Codex, AgentProvider::OpenAi), pick(AgentEngine::ClaudeCode, AgentProvider::Zai));
    assert_eq!(run_defaults::resolve(Some(&zai), Some(&codex)), (zai.clone(), AgentRunDefaultSource::Personal));
    assert_eq!(run_defaults::resolve(None, Some(&codex)), (codex, AgentRunDefaultSource::Project));
    assert_eq!(run_defaults::resolve(None, None), (run_defaults::fallback(), AgentRunDefaultSource::Organization));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pair_that_does_not_work_or_a_model_the_engine_cannot_use_is_refused_as_a_default() {
    let world = world();
    let refused = [
        (choice("codex", "anthropic", None), StatusCode::BAD_REQUEST, "The Codex engine does not work with Anthropic"),
        (choice("claude-code", "openai", None), StatusCode::BAD_REQUEST, "The Claude Code engine does not work with OpenAI"),
        (choice("claude-code", "zai", Some("claude-opus-5-5")), StatusCode::BAD_REQUEST, "claude-opus-5-5 is not a model the Claude Code engine can use with Z.AI"),
        (choice("claude-code", "openrouter", Some("openai/gpt-6.2-sol")), StatusCode::BAD_REQUEST, "openai/gpt-6.2-sol is not a model the Claude Code engine can use with OpenRouter"),
        (choice("codex", "openai", Some("claude-opus-5-5")), StatusCode::BAD_REQUEST, "claude-opus-5-5 is not a model the Codex engine can use with OpenAI"),
        (choice("claude-code", "anthropic", Some("bad\nmodel")), StatusCode::BAD_REQUEST, "That is not a valid model"),
    ];

    for (body, status, message) in refused {
        assert_eq!(world.refusal(&world.token, Method::PUT, "/run-defaults/personal", body.clone()).await, (status, message.to_string()), "{body}");
        assert_eq!(world.refusal(&world.token, Method::PUT, "/projects/WEB/run-default", body.clone()).await, (status, message.to_string()), "{body}");
    }

    assert_eq!(world.defaults(&world.token).await["source"], json!("organization"), "nothing was stored");

    // What the engine can use is kept, trimmed; a blank model is the pair's default.
    let saved = world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(choice("claude-code", "openrouter", Some(" anthropic/claude-haiku-5.5 ")))).await;
    assert_eq!(saved["personal"], choice("claude-code", "openrouter", Some("anthropic/claude-haiku-5.5")));
    let saved = world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(choice("claude-code", "zai", Some("  ")))).await;
    assert_eq!(saved["personal"], choice("claude-code", "zai", None));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_administrator_of_the_project_sets_its_default_while_anyone_sets_their_own() {
    let world = world();
    let (_, member) = person(&world.app, "Mira Member", "mira@example.com", Role::Member);

    assert_eq!(world.refusal(&member, Method::PUT, "/projects/WEB/run-default", choice("codex", "openai", None)).await.0, StatusCode::FORBIDDEN);
    world.ok(&member, Method::PUT, "/run-defaults/personal", Some(choice("codex", "openai", None))).await;

    // Each person's own is theirs alone.
    let theirs = world.defaults(&member).await;
    let mine = world.defaults(&world.token).await;
    assert_eq!((&theirs["resolved"], &mine["personal"]), (&choice("codex", "openai", None), &Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_organization_keeps_its_own_defaults() {
    let world = world();
    let other_token = world
        .app
        .write(Actor::default(), |tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?;
            add_member(tx, 2, world.admin.id, OrgRole::Owner)?;

            create_token(tx, world.admin.id, 2, "agent")
        })
        .expect("the administrator in a second organization");

    world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(choice("codex", "openai", None))).await;
    world.ok(&world.token, Method::PUT, "/projects/WEB/run-default", Some(choice("claude-code", "zai", None))).await;

    // In the other organization the same person has set nothing, and WEB is not a project there.
    let there = world.ok(&other_token, Method::GET, "/run-defaults", None).await;
    assert_eq!((&there["personal"], &there["source"]), (&Value::Null, &json!("organization")));
    assert_eq!(world.send(&other_token, Method::GET, "/run-defaults?project=WEB", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(world.refusal(&other_token, Method::PUT, "/projects/WEB/run-default", Value::Null).await.0, StatusCode::NOT_FOUND);

    // Setting one there leaves this one as it was.
    world.ok(&other_token, Method::PUT, "/run-defaults/personal", Some(choice("claude-code", "openrouter", None))).await;
    let here = world.defaults(&world.token).await;
    assert_eq!((&here["personal"], &here["project"]), (&choice("codex", "openai", None), &choice("claude-code", "zai", None)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_only_fills_the_picker_and_a_run_that_names_no_engine_is_claude_code_with_anthropic() {
    let world = world();
    world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(choice("codex", "openai", None))).await;
    world.ok(&world.token, Method::PUT, "/projects/WEB/run-default", Some(choice("claude-code", "zai", None))).await;

    // As the desktop app, a scheduled task and Retry order one: nothing named, nothing changed.
    let run = world.ok(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "implement", "repo": "acme/web" }))).await;
    assert_eq!((&run["engine"], &run["provider"]), (&json!("claude-code"), &Value::Null), "{run}");
    // As the web's picker orders one: what it names.
    let run = world
        .ok(&world.token, Method::POST, "/issues/WEB-1/runs", Some(json!({ "kind": "implement", "engine": "codex", "provider": "openai", "model": "gpt-6.2-sol" })))
        .await;
    assert_eq!((&run["engine"], &run["provider"], &run["model"]), (&json!("codex"), &json!("openai"), &json!("gpt-6.2-sol")), "{run}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_goes_with_its_project_and_with_the_persons_membership() {
    let world = world();
    world.ok(&world.token, Method::PUT, "/run-defaults/personal", Some(choice("codex", "openai", None))).await;
    world.ok(&world.token, Method::PUT, "/projects/WEB/run-default", Some(choice("claude-code", "zai", None))).await;
    let stored = |app: &App| -> i64 {
        app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM org_setting WHERE key LIKE 'agent_run_default:%'", [], |row| row.get(0))?)).unwrap()
    };
    assert_eq!(stored(&world.app), 2);

    let project_id: i64 = world.app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |row| row.get(0))?)).unwrap();
    world.app.write(world.admin.actor(), |tx| AgentsModule.project_deleting(tx, project_id)).unwrap();
    assert_eq!(stored(&world.app), 1);
    world.app.write(world.admin.actor(), |tx| AgentsModule.member_removed(tx, FIRST_ORG, world.admin.id)).unwrap();
    assert_eq!(stored(&world.app), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runners_page_shows_the_engines_each_runner_announced() {
    let world = world();
    let mut beat = json!({ "runnerId": "cloud", "name": "Cloud", "kinds": ["implement"], "version": "1.0.0" });
    beat["engines"] = json!([{ "id": "claude-code", "providers": ["anthropic", "zai"] }, "codex"]);
    world.ok(&world.token, Method::POST, "/runners/heartbeat", Some(beat)).await;
    world.ok(&world.token, Method::POST, "/runners/heartbeat", Some(json!({ "runnerId": "old", "name": "Old", "kinds": ["implement"], "version": "0.1.0" }))).await;

    let known = world.app.read(|connection| runs::known(connection, &world.admin, chrono::Utc::now())).unwrap();
    let engines = |id: &str| known.iter().find(|runner| runner.id == id).map(|runner| runner.work[0].engines.clone()).unwrap();

    assert_eq!(engines("cloud"), ["claude-code/anthropic", "claude-code/zai", "codex/openai"]);
    // A runner from before engines runs Claude Code with Anthropic.
    assert_eq!(engines("old"), ["claude-code/anthropic"]);
}
