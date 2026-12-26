//! The HTTP server: the core API, each module's routes, and the built web interface.

pub mod api;
mod landing;
mod legal;
pub mod oauth;
mod web_build;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{HeaderName, HeaderValue, CACHE_CONTROL, LAST_MODIFIED};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use hub_app::auth::{InstanceRoute, ModuleScope, INSTANCE_ROUTES};
use hub_app::{ApiError, App, Module};
use tower_http::compression::predicate::{NotForContentType, Predicate};
use tower_http::compression::{CompressionLayer, DefaultPredicate};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

/// Every module compiled into this build, in the order they are loaded. Each is a Cargo
/// feature of this crate, named by the module's id (see `Cargo.toml`).
// A list literal cannot leave elements out by feature; pushes can.
#[allow(unused_mut, clippy::vec_init_then_push)]
pub fn modules() -> Vec<Arc<dyn Module>> {
    let mut modules: Vec<Arc<dyn Module>> = Vec::new();

    #[cfg(feature = "github")]
    modules.push(Arc::new(hub_mod_github::GithubModule));
    #[cfg(feature = "wiki")]
    modules.push(Arc::new(hub_mod_wiki::WikiModule));
    #[cfg(feature = "confluence")]
    modules.push(Arc::new(hub_mod_confluence::ConfluenceModule));
    #[cfg(feature = "jira")]
    modules.push(Arc::new(hub_mod_jira::JiraModule));
    #[cfg(feature = "timeline")]
    modules.push(Arc::new(hub_mod_timeline::TimelineModule));
    #[cfg(feature = "reports")]
    modules.push(Arc::new(hub_mod_reports::ReportsModule));
    #[cfg(feature = "e2e")]
    modules.push(Arc::new(hub_mod_e2e::E2eModule));
    #[cfg(feature = "agents")]
    modules.push(Arc::new(hub_mod_agents::AgentsModule));
    #[cfg(feature = "automation")]
    modules.push(Arc::new(hub_mod_automation::AutomationModule));
    #[cfg(feature = "fields")]
    modules.push(Arc::new(hub_mod_fields::FieldsModule));
    #[cfg(feature = "gitlab")]
    modules.push(Arc::new(hub_mod_gitlab::GitlabModule));

    modules
}

/// Wraps a module's routes so that they do not exist while the module is switched off, and
/// marks the request as the module's, so that a project which has switched the module off
/// does not exist for it either; and, among its API routes (`api`), those under its `/admin` as
/// the instance's administrator's (`InstanceRoute`), which a module switched off for one
/// organization keeps.
fn guarded(app: &App, id: &'static str, api: bool, routes: Router<App>) -> Router<App> {
    routes.route_layer(middleware::from_fn_with_state(app.clone(), move |State(app): State<App>, mut request: Request, next: Next| async move {
        if app.module_enabled(id) {
            // Below the module's own prefix, which nesting strips.
            let path = request.uri().path();
            let instance = api && path.strip_prefix(INSTANCE_ROUTES).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));

            request.extensions_mut().insert(ModuleScope(id));

            if instance {
                request.extensions_mut().insert(InstanceRoute);
            }

            next.run(request).await
        } else {
            ApiError::not_found("Module").into_response()
        }
    }))
}

/// How long a browser may keep what the built web interface serves (TEAM-112). Its page, for
/// every address of the application, is asked for on each load (`no-cache`), so that a browser never
/// runs the version from before a deploy; without a `Cache-Control` a browser keeps it for a while
/// by its own reckoning. It is sent without its date: a browser that came back with one would be told
/// that nothing changed (`304`) by a server gone back to an older version, whose file is older than
/// what the browser has, and loading the page again would never bring that version (TEAM-195). The files Vite
/// builds under `/assets/` are named by their content, so they are kept for good; they are served
/// on their own, so that what is found there, a `304` included, is always such a file.
async fn web_cache(request: Request, next: Next) -> Response {
    let built = request.uri().path().starts_with("/assets/");
    let mut response = next.run(request).await;
    let status = response.status();

    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        let cache = if built { "public, max-age=31536000, immutable" } else { "no-cache" };

        response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static(cache));

        if !built {
            response.headers_mut().remove(LAST_MODIFIED);
        }
    }

    response
}

fn fixed_header(name: &'static str, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(HeaderName::from_static(name), HeaderValue::from_static(value))
}

pub fn build_router(app: App) -> Router {
    let mut api = api::router(app.config.sso);
    let mut hooks: Router<App> = Router::new();

    for module in &app.modules {
        let id = module.meta().id;

        if let Some(routes) = module.routes() {
            api = api.nest(&format!("/m/{id}"), guarded(&app, id, true, routes));
        }

        if let Some(routes) = module.hooks() {
            hooks = hooks.nest(&format!("/{id}"), guarded(&app, id, false, routes));
        }
    }

    let index = app.config.web_dir.join("index.html");
    // The built files on their own, with no page in place of one that is missing: a 404 for an
    // old build's file, never the page under its name, which a browser would keep for good.
    let web = Router::new()
        .nest_service("/assets", ServeDir::new(app.config.web_dir.join("assets")))
        .fallback_service(ServeDir::new(&app.config.web_dir).fallback(ServeFile::new(index)))
        .layer(middleware::from_fn(web_cache));

    let mut router = Router::new()
        .nest("/api", api.fallback(api::not_found))
        .nest("/hooks", hooks.fallback(api::not_found))
        .merge(oauth::routes())
        .merge(legal::routes(&app));

    if let Some(directory) = landing::directory(&app) {
        router = router.merge(landing::routes(directory));
    }

    router
        .fallback_service(web)
        // A recording or an organization's archive is compressed already, and a player or a
        // download wants its length and to resume with `Range`, which compressing would remove.
        .layer(CompressionLayer::new().compress_when(
            DefaultPredicate::new().and(NotForContentType::const_new("video/")).and(NotForContentType::const_new("application/zip")),
        ))
        .layer(fixed_header("x-content-type-options", "nosniff"))
        .layer(fixed_header("x-frame-options", "DENY"))
        .layer(fixed_header("referrer-policy", "same-origin"))
        .with_state(app)
}
