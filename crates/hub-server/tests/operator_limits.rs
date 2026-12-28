//! The instance's administrator limits what costs (`services::limits`): for the whole instance,
//! applied without a restart, and for each organization its AI (off altogether, its providers and
//! models, a ceiling on its monthly spending) and the modules switched off for it. They set limits
//! from outside an organization and see none of its content: its AI shows without any key, and its
//! projects, issues and pages stay hidden. Every change of an organization's limits is in its log.

mod common;

use std::sync::Arc;

use axum::routing::get;
use axum::{Json, Router};
use axum::http::{Method, StatusCode};
use common::{join_org, other_org, test_app, Client};
use hub_app::config::DEFAULT_ORG_QUOTA_BYTES;
use hub_app::db::query_all;
use hub_app::services::limits;
use hub_app::{ApiResult, App, AuthUser, Module, ModuleMeta};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

const OLGA_KEY: &str = "sk-ant-olga-QXZW9876";

/// Organization 1 run by the administrator (Bartek), organization 2 run by Olga, who has a private
/// project OTH with an issue and a knowledge base page, and an Anthropic key for the server's agent.
struct Scene {
    app: App,
    admin: Client,
    olga: Client,
}

async fn scene() -> Scene {
    let app = test_app(modules());
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things", "isPrivate": true })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Secret plans" })).await;
    olga.post("/api/m/wiki/spaces", json!({ "key": "OTH", "name": "Other notes" })).await;
    olga.put("/api/m/agents/settings", json!({ "apiKey": OLGA_KEY, "exploreKeyToRunners": true })).await;

    Scene { app, admin, olga }
}

/// The entries of an organization's audit log, oldest first.
fn log(app: &App, org: i64) -> Vec<Value> {
    app.read(|connection| {
        query_all(
            connection,
            "SELECT json_object('kind', kind, 'actorId', actor_id, 'actorLabel', actor_label, 'targetType', target_type, 'targetId', target_id,
                    'target', target_label, 'detail', json(detail))
             FROM org_audit WHERE org_id = ?1 ORDER BY id",
            [org],
            |row| row.get::<_, String>(0),
        )
    })
    .unwrap()
    .into_iter()
    .map(|text| serde_json::from_str(&text).unwrap())
    .collect()
}

fn message(answer: &Value) -> String {
    answer["error"]["message"].as_str().unwrap_or_default().to_string()
}

/// The routes only the instance's administrator may call, each with a body that works.
fn operator_routes() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (Method::GET, "/api/admin/limits", None),
        (Method::PUT, "/api/admin/limits", Some(json!({}))),
        (Method::GET, "/api/admin/orgs/2/limits", None),
        (Method::PUT, "/api/admin/orgs/2/limits", Some(json!({}))),
        (Method::PUT, "/api/admin/orgs/2/ai", Some(json!({}))),
        (Method::PUT, "/api/admin/orgs/2/modules/timeline", Some(json!({ "enabled": true }))),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_instances_administrator_sets_limits() {
    let Scene { mut admin, mut olga, .. } = scene().await;
    let (mut kate, _) = admin.member("Kate Member", "kate@example.com").await;

    for (method, path, body) in operator_routes() {
        assert_eq!(admin.send(method.clone(), path, body.clone()).await.0, StatusCode::OK, "{method} {path} for the administrator");
        assert_eq!(olga.refused(method.clone(), path, body.clone()).await, StatusCode::FORBIDDEN, "{method} {path} for an owner");
        assert_eq!(kate.refused(method.clone(), path, body.clone()).await, StatusCode::FORBIDDEN, "{method} {path} for a member");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_administrator_sees_an_organizations_ai_without_any_key_and_none_of_its_content() {
    let Scene { app, mut admin, .. } = scene().await;

    let seen = admin.get("/api/admin/orgs/2/limits").await;
    let text = seen.to_string();
    assert!(!text.contains(OLGA_KEY) && !text.contains("9876") && !text.contains("QXZW"), "no key, no hint of one: {text}");
    assert!(!text.contains("keyHint") && !text.contains("apiUrl") && !text.contains("Secret plans"), "{text}");
    let view = &seen["aiView"];
    let anthropic = view["providers"].as_array().unwrap().iter().find(|provider| provider["id"] == "anthropic").unwrap();
    assert_eq!((anthropic["keyConfigured"].clone(), anthropic["defaultModel"].clone()), (json!(true), json!("claude-sonnet-5-5")));
    assert_eq!((view["provider"].clone(), view["status"].clone(), view["monthlyCapUsd"].clone()), (json!("anthropic"), json!("ready"), Value::Null));
    assert!(view["activities"].as_array().unwrap().iter().all(|entry| entry["refusal"].is_null()));
    assert!(seen["providers"].as_array().unwrap().iter().any(|provider| provider["id"] == "openrouter" && provider["catalog"] == true));

    // Its projects, issues and pages stay as hidden from the administrator as from anybody outside it.
    assert_eq!(admin.refused(Method::GET, "/api/projects/OTH", None).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::GET, "/api/issues/OTH-1", None).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::GET, "/api/m/wiki/spaces/OTH", None).await, StatusCode::NOT_FOUND);
    assert!(admin.search_keys("summary ~ Secret").await.is_empty());

    // An organization that is not there is not found.
    assert_eq!(admin.refused(Method::GET, "/api/admin/orgs/99/limits", None).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::PUT, "/api/admin/orgs/99/ai", Some(json!({ "aiOff": true }))).await, StatusCode::NOT_FOUND);
    assert!(app.read(|connection| limits::org_ai(connection, 99)).unwrap().allows_provider("anthropic"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_who_is_only_a_member_of_an_organization_still_cannot_change_its_ai_settings_or_see_its_private_content() {
    let Scene { app, mut admin, .. } = scene().await;
    let igor = admin.post("/api/users", json!({ "name": "Igor Operator", "email": "igor@example.com", "password": "long enough" })).await;
    let igor_id = igor["id"].as_i64().unwrap();
    app.db
        .write(|tx| {
            tx.execute("UPDATE org_member SET org_id = 2, role = 'member' WHERE user_id = ?1", [igor_id])?;
            tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [igor_id])?;
            Ok(())
        })
        .unwrap();
    let mut igor = Client::new(admin.router.clone());
    igor.post("/api/login", json!({ "email": "igor@example.com", "password": "long enough" })).await;

    // The owners' own settings stay theirs; the administrator limits through their own routes.
    assert_eq!(igor.refused(Method::PUT, "/api/m/agents/settings", Some(json!({ "monthlyCapUsd": 1.0 }))).await, StatusCode::FORBIDDEN);
    assert!(igor.get("/api/m/agents/settings").await["providers"].as_array().unwrap().iter().all(|provider| provider["keyHint"].is_null()));
    assert_eq!(igor.refused(Method::GET, "/api/projects/OTH", None).await, StatusCode::NOT_FOUND, "a private project they are not in");
    assert_eq!(igor.refused(Method::GET, "/api/issues/OTH-1", None).await, StatusCode::NOT_FOUND);
    igor.put("/api/admin/orgs/2/ai", json!({ "monthlyCeilingUsd": 5.0 })).await;

    // Joining organization 1 as well changes nothing of it.
    join_org(&app, 1, igor_id);
    assert_eq!(igor.refused(Method::PUT, "/api/m/agents/settings", Some(json!({}))).await, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn ai_turned_off_refuses_every_run_and_hands_no_key_to_runners() {
    let Scene { app, mut admin, mut olga } = scene().await;
    // A run queued before the AI is turned off.
    let queued = olga.post("/api/m/agents/projects/OTH/runs", json!({ "kind": "intake", "instructions": "Plan the launch" })).await;
    assert!(app.read(|connection| app.org_model_for(connection, 2, "explore")).unwrap().unwrap().api_key.is_some(), "the owner lets runners have it");

    admin.put("/api/admin/orgs/2/ai", json!({ "aiOff": true })).await;

    let settings = olga.get("/api/m/agents/settings").await;
    assert_eq!((settings["serverStatus"].clone(), settings["limits"]["aiOff"].clone()), (json!("ai_off"), json!(true)));
    for (path, body) in [
        ("/api/m/agents/projects/OTH/runs", json!({ "kind": "intake", "instructions": "Plan more" })),
        ("/api/m/agents/issues/OTH-1/runs", json!({ "kind": "refine" })),
        ("/api/m/agents/issues/OTH-1/runs", json!({ "kind": "custom", "instructions": "On my own runner" })),
    ] {
        let (status, answer) = olga.send(Method::POST, path, Some(body)).await;
        assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, limits::AI_OFF.to_string()), "{path}");
    }

    // No key goes to any runner, and the server takes nothing: the run queued before waits.
    let handed = app.read(|connection| app.org_model_for(connection, 2, "explore"));
    assert_eq!(handed.map(|_| ()).unwrap_err().message, limits::AI_OFF);
    assert!(!hub_mod_agents::worker::run_next(&app).unwrap(), "nothing for the server to take");
    let state: String = app.read(|connection| Ok(connection.query_row("SELECT state FROM agent_run WHERE id = ?1", [queued["id"].as_i64().unwrap()], |row| row.get(0))?)).unwrap();
    assert_eq!(state, "queued");

    // Organization 1 is not limited by it.
    admin.put("/api/m/agents/settings", json!({ "apiKey": "sk-ant-admin-AAAA1111" })).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/m/agents/projects/WEB/runs", json!({ "kind": "intake", "instructions": "Plan the shop" })).await;

    // Turned on again, the organization's AI works as it did.
    admin.put("/api/admin/orgs/2/ai", json!({ "aiOff": false })).await;
    olga.post("/api/m/agents/projects/OTH/runs", json!({ "kind": "intake", "instructions": "Plan again" })).await;
    assert!(app.read(|connection| app.org_model_for(connection, 2, "explore")).unwrap().unwrap().api_key.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn providers_and_models_the_administrator_does_not_allow_are_refused_to_the_owner_and_to_runs() {
    let Scene { app, mut admin, mut olga } = scene().await;

    // Only what the server knows can be allowed.
    let (status, answer) = admin.send(Method::PUT, "/api/admin/orgs/2/ai", Some(json!({ "allowedProviders": ["acme"] }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, answer) = admin.send(Method::PUT, "/api/admin/orgs/2/ai", Some(json!({ "allowedModels": { "anthropic": ["claude-nope"] } }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

    let limited = admin.put("/api/admin/orgs/2/ai", json!({ "allowedProviders": ["anthropic", "openrouter"], "allowedModels": { "anthropic": ["claude-haiku-5-5"] } })).await;
    assert_eq!(limited["ai"]["allowedProviders"], json!(["anthropic", "openrouter"]));

    // The owner's save of what is not allowed is refused, saying why.
    for (body, said) in [
        (json!({ "provider": "openai" }), "does not allow OpenAI"),
        (json!({ "defaultModel": "claude-opus-5-5" }), "does not allow the model claude-opus-5-5 of Anthropic"),
        (json!({ "providers": [{ "id": "zai", "defaultModel": "glm-5.4" }] }), "does not allow the model glm-5.4 of Z.AI"),
        (json!({ "activityModels": [{ "activity": "refine", "provider": "openai" }] }), "does not allow OpenAI"),
        (json!({ "activityModels": [{ "activity": "refine", "provider": "anthropic", "model": "claude-opus-5-5" }] }), "does not allow the model claude-opus-5-5"),
    ] {
        let (status, answer) = olga.send(Method::PUT, "/api/m/agents/settings", Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert!(message(&answer).contains(said), "{body}: {answer}");
    }

    // What she set before stays as it was, and a run that would use it is refused, saying why.
    let settings = olga.get("/api/m/agents/settings").await;
    assert_eq!((settings["defaultModel"].clone(), settings["serverStatus"].clone()), (json!("claude-sonnet-5-5"), json!("not_allowed")));
    let refused = "The administrator of this instance does not allow the model claude-sonnet-5-5 of Anthropic in this organization";
    assert!(settings["activityModels"].as_array().unwrap().iter().all(|entry| entry["refusal"] == refused && entry["ready"] == false));
    let (status, answer) = olga.send(Method::POST, "/api/m/agents/projects/OTH/runs", Some(json!({ "kind": "intake", "instructions": "Plan" }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, refused.to_string()));
    assert_eq!(app.read(|connection| app.org_model_for(connection, 2, "explore")).map(|_| ()).unwrap_err().message, refused, "no key for an exploration either");

    // A model that is allowed is saved, and runs go again; a run naming another model is refused at its turn.
    olga.put("/api/m/agents/settings", json!({ "defaultModel": "claude-haiku-5-5" })).await;
    let settings = olga.get("/api/m/agents/settings").await;
    assert_eq!(settings["serverStatus"], "ready");
    olga.post("/api/m/agents/projects/OTH/runs", json!({ "kind": "intake", "instructions": "Plan" })).await;
    let model = app.read(|connection| app.org_model_for(connection, 2, "explore")).unwrap().unwrap();
    assert_eq!((model.default_model.as_str(), model.models.iter().map(|known| known.id.as_str()).collect::<Vec<_>>()), ("claude-haiku-5-5", vec!["claude-haiku-5-5"]));
    let setup = hub_mod_agents::settings::server_setup(&app, 2, chrono::Utc::now()).unwrap().take(hub_mod_agents::types::AgentRunKind::Intake).expect("intake is taken");
    assert_eq!(setup.model_for(Some("claude-opus-5-5"), None).unwrap_err().message, "The administrator of this instance does not allow the model claude-opus-5-5 of Anthropic in this organization");
    assert_eq!(setup.model_for(None, None).unwrap().id, "claude-haiku-5-5");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_administrators_ceiling_holds_the_owners_cap_under_it() {
    let Scene { mut admin, mut olga, .. } = scene().await;
    olga.put("/api/m/agents/settings", json!({ "monthlyCapUsd": 20.0 })).await;

    admin.put("/api/admin/orgs/2/ai", json!({ "monthlyCeilingUsd": 50.0 })).await;
    let settings = olga.get("/api/m/agents/settings").await;
    assert_eq!((settings["monthlyCapUsd"].clone(), settings["effectiveCapUsd"].clone(), settings["limits"]["monthlyCeilingUsd"].clone()), (json!(20.0), json!(20.0), json!(50.0)));

    // Above the ceiling, or no cap at all, is refused; under it is hers to set.
    let (status, answer) = olga.send(Method::PUT, "/api/m/agents/settings", Some(json!({ "monthlyCapUsd": 80.0 }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::BAD_REQUEST, "The monthly cap cannot be above 50 US dollars, the ceiling the administrator of this instance set".to_string()));
    let (status, answer) = olga.send(Method::PUT, "/api/m/agents/settings", Some(json!({ "monthlyCapUsd": null }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::BAD_REQUEST, "The administrator of this instance set a ceiling of 50 US dollars a month, so the cap cannot be removed".to_string()));
    olga.put("/api/m/agents/settings", json!({ "monthlyCapUsd": 50.0 })).await;

    // A lower ceiling holds her cap under it, without rewriting it.
    admin.put("/api/admin/orgs/2/ai", json!({ "monthlyCeilingUsd": 10.0 })).await;
    let settings = olga.get("/api/m/agents/settings").await;
    assert_eq!((settings["monthlyCapUsd"].clone(), settings["effectiveCapUsd"].clone()), (json!(50.0), json!(10.0)));
    assert_eq!(admin.get("/api/admin/orgs/2/limits").await["aiView"]["effectiveCapUsd"], json!(10.0));

    // A ceiling of nothing spends nothing: the cap is reached at once.
    admin.put("/api/admin/orgs/2/ai", json!({ "monthlyCeilingUsd": 0.0 })).await;
    assert_eq!(olga.get("/api/m/agents/settings").await["serverStatus"], "cap_reached");
    let (status, answer) = olga.send(Method::POST, "/api/m/agents/projects/OTH/runs", Some(json!({ "kind": "intake", "instructions": "Plan" }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "The server has spent this month's budget for the model".to_string()));

    let (status, _) = admin.send(Method::PUT, "/api/admin/orgs/2/ai", Some(json!({ "monthlyCeilingUsd": -1.0 }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_module_switched_off_for_one_organization_is_gone_there_alone() {
    let Scene { app, mut admin, mut olga } = scene().await;

    // A module another depends on goes only after it.
    let (status, answer) = admin.send(Method::PUT, "/api/admin/orgs/2/modules/wiki", Some(json!({ "enabled": false }))).await;
    assert_eq!((status, message(&answer)), (StatusCode::CONFLICT, "The \"confluence\" module depends on this one".to_string()));
    admin.put("/api/admin/orgs/2/modules/confluence", json!({ "enabled": false })).await;
    let limited = admin.put("/api/admin/orgs/2/modules/wiki", json!({ "enabled": false })).await;
    let wiki = limited["modules"].as_array().unwrap().iter().find(|module| module["id"] == "wiki").unwrap().clone();
    assert_eq!((wiki["enabled"].clone(), wiki["offInOrg"].clone()), (json!(true), json!(true)));

    // Organization 2 has no wiki: no routes, no screens, its pages nowhere.
    assert_eq!(olga.refused(Method::GET, "/api/m/wiki/spaces", None).await, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::GET, "/api/m/wiki/spaces/OTH", None).await, StatusCode::NOT_FOUND);
    let boot = olga.get("/api/bootstrap").await;
    let wiki = boot["modules"].as_array().unwrap().iter().find(|module| module["id"] == "wiki").unwrap().clone();
    assert_eq!((wiki["enabled"].clone(), wiki["offInOrg"].clone()), (json!(true), json!(true)));
    // As if each of its projects had switched it off, wherever a project's modules are asked.
    let project: i64 = app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'OTH'", [], |row| row.get(0))?)).unwrap();
    let off = app.read(|connection| hub_app::services::project_modules::disabled_modules(connection, project)).unwrap();
    assert_eq!(off, vec!["confluence".to_string(), "wiki".to_string()]);

    // Nor do its tools reach an agent through the MCP endpoint.
    let token = olga.post("/api/me/tokens", json!({ "name": "agent" })).await["token"].as_str().unwrap().to_string();
    let mut agent = Client::new(olga.router.clone());
    agent.bearer = Some(token);
    let search = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "search_pages", "arguments": { "query": "notes" } } });
    let (_, answer) = agent.send(Method::POST, "/api/m/agents/mcp", Some(search.clone())).await;
    assert_ne!(answer["result"]["isError"], json!(false), "{answer}");

    // Organization 1 keeps it, and the instance's switch is untouched.
    admin.get("/api/m/wiki/spaces").await;
    assert_eq!(admin.get("/api/bootstrap").await["modules"].as_array().unwrap().iter().find(|module| module["id"] == "wiki").unwrap()["offInOrg"], false);

    // The AI module off for it: no settings, and no model for any other module to hand.
    admin.put("/api/admin/orgs/2/modules/agents", json!({ "enabled": false })).await;
    assert_eq!(olga.refused(Method::GET, "/api/m/agents/settings", None).await, StatusCode::NOT_FOUND);
    assert!(app.read(|connection| app.org_model_for(connection, 2, "explore")).unwrap().is_none());

    // Switched on again, all of it is back.
    admin.put("/api/admin/orgs/2/modules/wiki", json!({ "enabled": true })).await;
    admin.put("/api/admin/orgs/2/modules/agents", json!({ "enabled": true })).await;
    olga.get("/api/m/wiki/spaces/OTH").await;
    olga.get("/api/m/agents/settings").await;
    let (_, answer) = agent.send(Method::POST, "/api/m/agents/mcp", Some(search)).await;
    assert_eq!(answer["result"]["isError"], json!(false), "{answer}");

    assert_eq!(admin.refused(Method::PUT, "/api/admin/orgs/2/modules/nothing", Some(json!({ "enabled": false }))).await, StatusCode::NOT_FOUND);
}

/// A module with a route about the whole instance, under its `/admin`, for the instance's
/// administrator alone, and one about the organization the request acts in.
struct Ledger;

impl Module for Ledger {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "ledger", name: "Ledger", description: "Totals.", version: "0", depends_on: &[], default_enabled: true }
    }

    fn routes(&self) -> Option<Router<App>> {
        async fn instance(user: AuthUser) -> ApiResult<Json<Value>> {
            user.require_operator()?;
            Ok(Json(json!({ "instance": true })))
        }

        async fn own(user: AuthUser) -> Json<Value> {
            Json(json!({ "org": user.org }))
        }

        Some(Router::new().route("/admin/totals", get(instance)).route("/admin", get(instance)).route("/administrators", get(own)).route("/totals", get(own)))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_module_switched_off_for_the_administrators_own_organization_keeps_its_instance_routes_for_them() {
    let mut all = modules();
    all.push(Arc::new(Ledger) as Arc<dyn Module>);
    let app = test_app(all);
    let mut admin = Client::new(build_router(app.clone()));
    admin.setup(false).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    let (mut mike, _) = admin.member("Mike Member", "mike@example.com").await;

    // Off for organization 1, the administrator's own, and for organization 2.
    admin.put("/api/admin/orgs/1/modules/ledger", json!({ "enabled": false })).await;
    admin.put("/api/admin/orgs/2/modules/ledger", json!({ "enabled": false })).await;

    // The administrator keeps what is the instance's, under `/admin` alone; what is the
    // organization's is gone for them as for everyone in it.
    assert_eq!(admin.get("/api/m/ledger/admin/totals").await, json!({ "instance": true }));
    assert_eq!(admin.get("/api/m/ledger/admin").await, json!({ "instance": true }));
    assert_eq!(admin.refused(Method::GET, "/api/m/ledger/totals", None).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::GET, "/api/m/ledger/administrators", None).await, StatusCode::NOT_FOUND);

    // Nobody else gets them: not where the module is off, nor where it is on.
    assert_eq!(mike.refused(Method::GET, "/api/m/ledger/admin/totals", None).await, StatusCode::NOT_FOUND);
    assert_eq!(olga.refused(Method::GET, "/api/m/ledger/admin/totals", None).await, StatusCode::NOT_FOUND);
    admin.put("/api/admin/orgs/2/modules/ledger", json!({ "enabled": true })).await;
    assert_eq!(olga.refused(Method::GET, "/api/m/ledger/admin/totals", None).await, StatusCode::FORBIDDEN);
    assert_eq!(olga.get("/api/m/ledger/totals").await, json!({ "org": 2 }));

    // Switched off for the instance, the module has no routes for anybody.
    admin.put("/api/admin/modules/ledger", json!({ "enabled": false })).await;
    assert_eq!(admin.refused(Method::GET, "/api/m/ledger/admin/totals", None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_e2e_modules_storage_nodes_and_limits_stay_the_administrators_with_e2e_off_in_their_own_organization() {
    let Scene { mut admin, mut olga, .. } = scene().await;
    admin.post("/api/projects", json!({ "key": "OPS", "name": "Operations" })).await;
    let (mut mike, _) = admin.member("Mike Member", "mike@example.com").await;
    admin.put("/api/admin/orgs/1/modules/e2e", json!({ "enabled": false })).await;
    let boot = admin.get("/api/bootstrap").await;
    assert_eq!(boot["modules"].as_array().unwrap().iter().find(|module| module["id"] == "e2e").unwrap()["offInOrg"], true);

    // The storage nodes, the instance's defaults and every organization's project limits.
    assert!(admin.get("/api/m/e2e/admin/storage-nodes").await["nodes"].is_array());
    admin.put("/api/m/e2e/admin/storage-nodes/default", json!({ "nodeId": null })).await;
    let defaults = admin.put("/api/m/e2e/admin/limits", json!({ "maxFileBytes": 1_000_000, "maxRunBytes": 5_000_000 })).await;
    assert_eq!(defaults, json!({ "maxFileBytes": 1_000_000, "maxRunBytes": 5_000_000 }));
    assert_eq!(admin.get("/api/m/e2e/admin/orgs/1/projects").await["projects"][0]["key"], "OPS");
    assert_eq!(admin.get("/api/m/e2e/admin/orgs/2/projects").await["projects"][0]["key"], "OTH");
    let limited = admin.put("/api/m/e2e/admin/orgs/1/projects/OPS/limits", json!({ "quotaBytes": 2_000_000 })).await;
    assert_eq!(limited["quotaBytes"], 2_000_000);
    admin.put("/api/m/e2e/admin/orgs/2/projects/OTH/limits", json!({ "maxFileBytes": 500_000 })).await;

    // What is the organization's own stays gone for it, the administrator included.
    assert_eq!(admin.refused(Method::GET, "/api/m/e2e/org/storage", None).await, StatusCode::NOT_FOUND);
    assert_eq!(admin.refused(Method::GET, "/api/m/e2e/projects/OPS/jobs", None).await, StatusCode::NOT_FOUND);

    // Nobody else gets the administrator's: 404 where e2e is off, 403 where it is on.
    for path in ["/api/m/e2e/admin/storage-nodes", "/api/m/e2e/admin/limits", "/api/m/e2e/admin/orgs/1/projects"] {
        assert_eq!(mike.refused(Method::GET, path, None).await, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(olga.refused(Method::GET, path, None).await, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(olga.refused(Method::PUT, "/api/m/e2e/admin/orgs/2/projects/OTH/limits", Some(json!({ "quotaBytes": null }))).await, StatusCode::FORBIDDEN);

    // Switched off for the instance, they are gone for the administrator too.
    admin.put("/api/admin/modules/e2e", json!({ "enabled": false })).await;
    assert_eq!(admin.refused(Method::GET, "/api/m/e2e/admin/storage-nodes", None).await, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_change_of_an_organizations_limits_is_in_its_log_by_the_administrator_of_the_instance() {
    let Scene { app, mut admin, .. } = scene().await;
    let before = (log(&app, 1).len(), log(&app, 2).len());

    admin.put("/api/admin/orgs/2/ai", json!({ "aiOff": true, "monthlyCeilingUsd": 25.0 })).await;
    let entries = log(&app, 2);
    assert_eq!(entries.len(), before.1 + 1);
    let entry = &entries[before.1];
    assert_eq!(
        (entry["kind"].clone(), entry["actorId"].clone(), entry["actorLabel"].clone(), entry["targetType"].clone(), entry["targetId"].clone(), entry["target"].clone()),
        (json!("org.limits_changed"), Value::Null, json!("instance"), json!("organization"), json!(2), json!("Other company"))
    );
    assert_eq!(
        entry["detail"],
        json!({ "changes": { "operator:ai_off": { "from": null, "to": true }, "operator:monthly_ceiling_usd": { "from": null, "to": 25.0 } } })
    );

    // The same again writes nothing.
    admin.put("/api/admin/orgs/2/ai", json!({ "aiOff": true, "monthlyCeilingUsd": 25.0 })).await;
    assert_eq!(log(&app, 2).len(), before.1 + 1);

    admin.put("/api/admin/orgs/2/modules/timeline", json!({ "enabled": false })).await;
    let entries = log(&app, 2);
    let switched = entries.last().unwrap();
    assert_eq!(
        (switched["kind"].clone(), switched["actorLabel"].clone(), switched["detail"].clone()),
        (json!("org.module_switched"), json!("instance"), json!({ "module": "timeline", "enabled": false }))
    );
    admin.put("/api/admin/orgs/2/modules/timeline", json!({ "enabled": false })).await;
    assert_eq!(log(&app, 2).len(), entries.len(), "already off: nothing");

    // Organization 1's log has none of it; there, which the administrator runs, it names them.
    assert_eq!(log(&app, 1).len(), before.0);
    admin.put("/api/admin/orgs/1/ai", json!({ "allowedProviders": ["anthropic"] })).await;
    let own = log(&app, 1).last().unwrap().clone();
    assert_eq!((own["kind"].clone(), own["actorId"].clone(), own["actorLabel"].clone()), (json!("org.limits_changed"), json!(1), Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_instances_limits_hold_without_a_restart() {
    let Scene { app, mut admin, .. } = scene().await;

    let shown = admin.get("/api/admin/limits").await;
    assert_eq!(shown["serverAgentRuns"], json!({ "value": 2, "default": 2, "custom": false, "min": 1, "max": 32 }));
    assert_eq!((shown["maxRunTokens"]["value"].clone(), shown["maxOutputTokens"]["value"].clone(), shown["maxSteps"]["value"].clone()), (json!(400_000), json!(8000), json!(6)));
    assert_eq!((shown["invitationsPerDay"]["value"].clone(), shown["mailPerSecond"]["value"].clone(), shown["registration"].clone()), (json!(50), json!(5), json!(false)));
    assert!(shown["diskReserveBytes"].as_i64().unwrap() > 0, "shown, set only by the environment");

    // Out of range refuses the whole save.
    for body in [json!({ "serverAgentRuns": 0 }), json!({ "comparisonsAtOnce": 99 }), json!({ "maxSteps": 4, "maxOutputTokens": 10 })] {
        assert_eq!(admin.refused(Method::PUT, "/api/admin/limits", Some(body.clone())).await, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(limits::run_limits(&app).max_steps, 6);

    let saved = admin
        .put(
            "/api/admin/limits",
            json!({ "serverAgentRuns": 5, "comparisonsAtOnce": 4, "maxRunTokens": 100_000, "maxOutputTokens": 4000, "maxSteps": 3, "mailPerSecond": 9,
                    "invitationsPerDay": 1, "registration": true }),
        )
        .await;
    assert_eq!((saved["serverAgentRuns"]["value"].clone(), saved["serverAgentRuns"]["custom"].clone()), (json!(5), json!(true)));

    // Read where the work reads them, in the running server.
    assert_eq!((limits::server_agent_runs(&app), limits::comparisons_at_once(&app), limits::mail_per_second(&app)), (5, 4, 9));
    assert_eq!(limits::run_limits(&app), limits::RunLimits { max_run_tokens: 100_000, max_output_tokens: 4000, max_steps: 3 });
    assert_eq!(hub_mod_e2e::result_check::gate(&app).size(), 4);
    let mut visitor = Client::new(admin.router.clone());
    assert_eq!(visitor.get("/api/bootstrap").await["registrationOpen"], true, "anybody may register now");

    // One invitation a day for each organization (`InvitationLimits` counts against it).
    assert_eq!(limits::invitations_per_day(&app), 1);

    // Given back their defaults, the environment's values hold again.
    let reset = admin.put("/api/admin/limits", json!({ "serverAgentRuns": null, "comparisonsAtOnce": null, "registration": null })).await;
    assert_eq!(reset["serverAgentRuns"], json!({ "value": 2, "default": 2, "custom": false, "min": 1, "max": 32 }));
    assert_eq!((reset["registration"].clone(), reset["registrationCustom"].clone()), (json!(false), json!(false)));
    assert_eq!((limits::server_agent_runs(&app), hub_mod_e2e::result_check::gate(&app).size()), (2, 2));
    assert_eq!(visitor.get("/api/bootstrap").await["registrationOpen"], false);
    assert_eq!(limits::run_limits(&app).max_steps, 3, "what was not given back stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_quota_is_the_environments_until_the_administrator_sets_it_within_its_range() {
    let Scene { mut admin, mut olga, .. } = scene().await;
    let (least, most) = (100_i64 << 20, 1_i64 << 50);
    let untouched = json!({ "value": DEFAULT_ORG_QUOTA_BYTES, "default": DEFAULT_ORG_QUOTA_BYTES, "custom": false, "min": least, "max": most });
    assert_eq!(admin.get("/api/admin/limits").await["orgQuotaBytes"], untouched);

    // The administrator's alone, not an owner's, and within its range.
    assert_eq!(olga.refused(Method::PUT, "/api/admin/limits", Some(json!({ "orgQuotaBytes": least }))).await, StatusCode::FORBIDDEN);
    for bytes in [0, least - 1, most + 1] {
        let (status, answer) = admin.send(Method::PUT, "/api/admin/limits", Some(json!({ "orgQuotaBytes": bytes }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bytes}: {answer}");
        assert_eq!(message(&answer), format!("The default storage quota in bytes is a whole number from {least} to {most}"));
    }
    assert_eq!(admin.get("/api/admin/limits").await["orgQuotaBytes"], untouched);

    for bytes in [least, most] {
        let saved = admin.put("/api/admin/limits", json!({ "orgQuotaBytes": bytes })).await;
        assert_eq!((saved["orgQuotaBytes"]["value"].clone(), saved["orgQuotaBytes"]["custom"].clone()), (json!(bytes), json!(true)));
        assert_eq!(admin.get("/api/admin/orgs").await["defaultQuotaBytes"], bytes, "the list of organizations says the same");
    }

    let reset = admin.put("/api/admin/limits", json!({ "orgQuotaBytes": null })).await;
    assert_eq!(reset["orgQuotaBytes"], untouched);
    assert_eq!(olga.get("/api/org/storage").await["quotaBytes"], DEFAULT_ORG_QUOTA_BYTES);
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_who_founds_an_organization_sees_the_quota_it_then_gets() {
    let Scene { mut admin, .. } = scene().await;
    admin.put("/api/admin/limits", json!({ "registration": true })).await;
    let mut nina = Client::new(admin.router.clone());
    nina.post("/api/register", json!({ "name": "Nina Newcomer", "email": "nina@newco.example", "password": "long enough", "language": "en" })).await;
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["orgQuotaBytes"], DEFAULT_ORG_QUOTA_BYTES);

    // The administrator's number shows at once, and nothing while there is nothing to found.
    let quota = 3_i64 << 29;
    admin.put("/api/admin/limits", json!({ "orgQuotaBytes": quota, "registration": false })).await;
    let lobby = nina.get("/api/bootstrap").await["lobby"].clone();
    assert_eq!((lobby["canFound"].clone(), lobby.get("orgQuotaBytes")), (json!(false), None), "{lobby}");
    admin.put("/api/admin/limits", json!({ "registration": true })).await;
    assert_eq!(nina.get("/api/bootstrap").await["lobby"]["orgQuotaBytes"], quota);

    nina.post("/api/orgs", json!({ "name": "NewCo" })).await;
    let storage = nina.get("/api/org/storage").await;
    assert_eq!((storage["quotaBytes"].clone(), storage["customQuota"].clone()), (json!(quota), json!(false)), "{storage}");
}
