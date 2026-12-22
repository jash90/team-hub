//! The texts of whoever runs the instance (`TEAM_HUB_LEGAL_DIR`, TEAM-169): its terms at `/terms`
//! and its privacy policy at `/privacy`, in Polish at `/pl/terms` and `/pl/privacy`, for anyone,
//! signed in or not, whether the instance shows the landing page or not.
//!
//! Each has its addresses only when the operator brought it: without texts, these addresses are the
//! application's, like any other. What is served is what `Config` read at the start
//! (`config::LegalTexts`), never the disk.

use axum::body::Bytes;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::routing::{get, MethodRouter};
use axum::Router;
use hub_app::App;

use crate::landing::POLICY;

/// Where the folder's `style.css` is. Named so that it cannot meet the interface's `/assets` or the
/// landing page's `/landing-assets`.
const STYLE: &str = "/legal-assets/style.css";

/// `content` as it was read at the start. A browser asks for it again on every visit (`no-cache`),
/// so that a new text shows as soon as the server has it.
fn served(kind: &'static str, content: &Bytes) -> MethodRouter<App> {
    let content = content.clone();

    get(move || async move { ([(CONTENT_TYPE, kind), (CACHE_CONTROL, "no-cache"), (CONTENT_SECURITY_POLICY, POLICY)], content) })
}

pub fn routes(app: &App) -> Router<App> {
    let texts = &app.config.legal;
    let mut router = Router::new();

    for (name, text) in [("terms", &texts.terms), ("privacy", &texts.privacy)] {
        if let Some(text) = text {
            router = router
                .route(&format!("/{name}"), served("text/html; charset=utf-8", &text.english))
                .route(&format!("/pl/{name}"), served("text/html; charset=utf-8", &text.polish));
        }
    }

    if let Some(style) = &texts.style {
        router = router.route(STYLE, served("text/css; charset=utf-8", style));
    }

    router
}
