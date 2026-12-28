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
//!
//! It offers an account of this instance only while one can be made: the links to `/register` stand
//! between marks in the HTML, and the server leaves them out while registration is closed (TEAM-174).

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
use hub_app::{ApiError, App, Config};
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

    if is_there(&app.config) {
        Some(directory)
    } else {
        tracing::info!("no landing page in {}: visitors get the sign-in right away", directory.display());
        None
    }
}

/// The image always has the page; a server started from another folder may not.
fn is_there(config: &Config) -> bool {
    config.landing_dir.join("index.html").is_file()
}

/// Whether a visitor sees the page, where registration has no say in it: the operator said always or
/// never, or the page is not there. `None` where it shows while registration is open.
pub fn whatever_registration(config: &Config) -> Option<bool> {
    match config.landing {
        LandingPage::WhileRegistrationOpen if is_there(config) => None,
        landing => Some(landing == LandingPage::Always && is_there(config)),
    }
}

/// What the pages have around everything that offers an account of this instance.
const SIGN_UP: [&str; 2] = ["<!-- if registration -->", "<!-- end registration -->"];

/// `html` with what is between the marks of [`SIGN_UP`] while `registration` is open, and without it
/// while it is closed. A file as it lies is the page of an open instance, so that it is whole when it
/// is opened on its own; a mark without its end changes nothing, not even when another part follows.
fn offering_accounts(html: &str, registration: bool) -> String {
    let [start, end] = SIGN_UP;
    let mut sent = String::with_capacity(html.len());
    let mut rest = html;

    while let Some((marked, after)) = rest.split_once(end) {
        // An end closes the nearest mark before it: one further back has no end of its own.
        match marked.rsplit_once(start) {
            Some((before, offer)) => {
                sent.push_str(before);

                if registration {
                    sent.push_str(offer);
                }
            }
            None => sent.extend([marked, end]),
        }

        rest = after;
    }

    sent + rest
}

/// The page in the file at `path`. `registration` is given for a page about team-hub: whether it
/// offers an account. The application's page has none, and no policy of its own.
async fn page(path: &Path, cache: &'static str, registration: Option<bool>) -> Response {
    let Ok(html) = tokio::fs::read_to_string(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = match registration {
        Some(open) => offering_accounts(&html, open).into_response(),
        None => html.into_response(),
    };
    let headers = response.headers_mut();

    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));

    if registration.is_some() {
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    }

    response
}

/// The application, where the page about team-hub does not show.
async fn application(app: &App, cache: &'static str) -> Response {
    page(&app.config.web_dir.join("index.html"), cache, None).await
}

/// Whether registration is open, while the instance shows the page about team-hub; `None` while it
/// does not. The same whoever asks, and looked up for every request, since the administrator opens and
/// closes registration without a restart.
async fn shown(app: &App) -> Option<bool> {
    let shown = app.run(|app| {
        app.read(|connection| {
            let registration = limits::registration(connection, &app.config)?;
            let wanted = match app.config.landing {
                LandingPage::Always => true,
                LandingPage::WhileRegistrationOpen => registration,
                LandingPage::Never => false,
            };

            Ok((wanted && !users::setup_required(connection)?).then_some(registration))
        })
    });

    // When that cannot be told, the application says what is wrong better than this page.
    shown.await.unwrap_or(None)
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
        let registration = if signed_in { None } else { shown(&app).await };
        let mut response = match registration {
            Some(_) => page(&english, "no-store", registration).await,
            None => application(&app, "no-store").await,
        };

        response.headers_mut().insert(VARY, HeaderValue::from_static("cookie"));
        response
    };

    // Anybody between the server and the browser may keep the page for a while, so it depends on the
    // instance alone, never on who asks. A copy that still offers an account a few minutes after
    // registration was closed leads to `/register`, which says so. In its place the application is
    // checked again on each load, as at every other address of its own.
    let front_in_polish = move |State(app): State<App>| async move {
        match shown(&app).await {
            registration @ Some(_) => page(&polish, "public, max-age=300, must-revalidate", registration).await,
            None => application(&app, "no-cache").await,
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
