use std::sync::Arc;

use hub_app::module::{AiModels, Repositories};
use hub_app::{Actor, ApiError, ApiResult, App, Config, ModelPrices, Module, ModuleMeta};
use hub_core::Id;
use rusqlite::Connection;

struct Plain;
struct Provider;

fn meta(id: &'static str) -> ModuleMeta {
    ModuleMeta { id, name: id, description: "", version: "1", depends_on: &[], default_enabled: true }
}

impl Module for Plain {
    fn meta(&self) -> ModuleMeta {
        meta("plain")
    }
}

impl Module for Provider {
    fn meta(&self) -> ModuleMeta {
        meta("provider")
    }

    fn repositories(&self) -> &dyn Repositories {
        self
    }

    fn ai_models(&self) -> &dyn AiModels {
        self
    }
}

impl Repositories for Provider {
    fn repository_reachable(&self, _: &Connection, _: Id, repo: &str) -> Option<ApiResult<bool>> {
        Some(Ok(repo == "owned"))
    }
}

impl AiModels for Provider {
    fn model_prices(&self, _: &App, _: &Connection, _: Id, provider: &str, _: &str) -> ApiResult<Option<ModelPrices>> {
        Ok((provider == "known").then_some(ModelPrices { input: 1.0, cached_input: 0.1, cache_write: 1.5, output: 4.0 }))
    }

    fn org_model(&self, _: &App, _: &Connection, _: Id) -> Option<ApiResult<hub_app::OrgModel>> {
        Some(Err(ApiError::bad_request("missing configuration")))
    }
}

#[test]
fn absent_capabilities_differ_from_negative_answers_and_provider_errors() {
    let dir = std::env::temp_dir().join(format!("team-hub-capabilities-{}", std::process::id()));
    let app = App::new(Config::for_tests(dir.clone()), vec![Arc::new(Plain), Arc::new(Provider)]).unwrap();
    app.read(|db| {
        assert!(Plain.repositories().repository_reachable(db, 1, "other").is_none());
        assert!(!Provider.repositories().repository_reachable(db, 1, "other").unwrap()?);
        assert!(app.repository_reachable(db, 1, "owned")?);
        assert!(Plain.ai_models().org_model_for(&app, db, 1, "explore").is_none());
        assert!(app.model_prices(db, 1, "unknown", "unknown")?.is_none());
        assert_eq!(app.org_model_for(db, 1, "explore").err().unwrap().message, "missing configuration");
        assert!(Plain.scheduled_tasks().task_kinds().is_empty());
        assert!(Plain.search_fields().query_fields().is_empty());
        Ok(())
    })
    .unwrap();
    // Switching off a provider stops new work but must not hide the cost of earlier work.
    app.set_module_enabled(&Actor::system("test"), "provider", false).unwrap();
    app.read(|db| {
        assert!(app.org_model_for(db, 1, "explore")?.is_none());
        assert_eq!(app.model_prices(db, 1, "known", "old-model")?.unwrap().output, 4.0);
        Ok(())
    })
    .unwrap();
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}
