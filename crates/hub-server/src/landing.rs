//! The page a visitor meets first: what team-hub is, with the way to the sign-in and to the
//! desktop app. It is the `landing/` folder of the repository, served as it is.
//!
//! `/` is that page for somebody who is not signed in, and the application for somebody who
//! is. An instance nobody has set up yet shows its setup form instead: whoever opens it
//! first is its owner, not a visitor. `/pl/` is the same page in Polish, for anyone.
//!
//! The page shows while registration is open, unless the operator says always or never
//! (`TEAM_HUB_LANDING`, TEAM-170): a company's own instance has nobody to tell about team-hub, and
//! opens on its sign-in. While it does not show, both addresses are the application's. The page's
//! files and `robots.txt` stay where they are then: they say nothing of the instance, and whoever
//! opened the page before registration was closed still needs them.

use std::path::{Path, PathBuf};

use axum::extract::{Request, State};
use axum::http::header::{HeaderValue, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, VARY};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use hub_app::auth::MaybeUser;
use hub_app::config::LandingPage;
use hub_app::services::{limits, users};
use hub_app::{ApiError, App};
use tower_http::services::ServeDir;

/// The folder the pages' pictures, fonts, stylesheet and script are in, and the address
/// they are served under. Named so that it cannot meet the interface's own `/assets`.
const ASSETS: &str = "landing-assets";

/// The pages load nothing from anywhere else and have no inline script or style, so the
/// policy can say so. The operator's texts (`legal`) are held to the same.
pub const POLICY: &str = "default-src 'none'; img-src 'self'; style-src 'self'; script-src 'self'; font-src 'self'; \
                      base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The folder to serve, when this instance may show the page and the page is there.
pub fn directory(app: &App) -> Option<PathBuf> {
    if app.config.landing == LandingPage::Never {
        return None;
    }

    let directory = app.config.landing_dir.clone();

    if directory.join("index.html").is_file() {
        Some(directory)
    } else {
        tracing::info!("no landing page in {}: visitors get the sign-in right away", directory.display());
        None
    }
}

async fn page(path: &Path, cache: &'static str, policy: Option<&'static str>) -> Response {
    let Ok(html) = tokio::fs::read(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = html.into_response();
    let headers = response.headers_mut();

    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));

    if let Some(policy) = policy {
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
    }

    response
}

/// The application, where the page about team-hub does not show.
async fn application(app: &App, cache: &'static str) -> Response {
    page(&app.config.web_dir.join("index.html"), cache, None).await
}

/// Whether the instance shows the page about team-hub now, whoever asks. Looked up for every
/// request, since the administrator opens and closes registration without a restart.
async fn shown(app: &App) -> bool {
    let shown = app.run(|app| {
        app.read(|connection| {
            let wanted = match app.config.landing {
                LandingPage::Always => true,
                LandingPage::WhileRegistrationOpen => limits::registration(connection, &app.config)?,
                LandingPage::Never => false,
            };

            Ok(wanted && !users::setup_required(connection)?)
        })
    });

    // When that cannot be told, the application says what is wrong better than this page.
    shown.await.unwrap_or(false)
}

pub fn routes(directory: PathBuf) -> Router<App> {
    let english = directory.join("index.html");
    let polish = directory.join("pl").join("index.html");
    let robots = directory.join("robots.txt");

    // What `/` answers depends on the session, so nothing may keep it: a browser that kept
    // the page would show it to somebody who has signed in since.
    let front = move |State(app): State<App>, caller: Result<MaybeUser, ApiError>| async move {
        // A newcomer in no organization yet is signed in too: the application shows them the way in.
        let signed_in = caller.is_ok_and(|caller| caller.user.is_some() || caller.newcomer.is_some());
        let mut response = if !signed_in && shown(&app).await {
            page(&english, "no-store", Some(POLICY)).await
        } else {
            application(&app, "no-store").await
        };

        response.headers_mut().insert(VARY, HeaderValue::from_static("cookie"));
        response
    };

    // Anybody between the server and the browser may keep the page for a while, so it depends on the
    // instance alone, never on who asks. In its place the application is checked again on each load,
    // as at every other address of its own.
    let front_in_polish = move |State(app): State<App>| async move {
        if shown(&app).await {
            page(&polish, "public, max-age=300, must-revalidate", Some(POLICY)).await
        } else {
            application(&app, "no-cache").await
        }
    };

    let assets = Router::new().fallback_service(ServeDir::new(directory.join(ASSETS))).layer(middleware::from_fn(cached));

    Router::new()
        .route("/", get(front))
        .route("/pl", get(|| async { Redirect::permanent("/pl/") }))
        .route("/pl/", get(front_in_polish))
        .route(
            "/robots.txt",
            get(move || async move {
                match tokio::fs::read(&robots).await {
                    Ok(text) => ([(CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(),
                    Err(_) => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .nest(&format!("/{ASSETS}"), assets)
}

/// Pictures and fonts never change under the same name, and the stylesheet and the script
/// are linked with `?v=N`, raised when they change. Anything else is checked again soon.
async fn cached(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let named = path.starts_with("/img/") || path.starts_with("/fonts/");
    let versioned = request.uri().query().is_some_and(|query| query.split('&').any(|part| part.starts_with("v=")));
    let mut response = next.run(request).await;

    if response.status().is_success() {
        let cache = if named || versioned { "public, max-age=31536000, immutable" } else { "public, max-age=3600" };

        response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    }

    response
}
