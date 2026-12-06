//! What mail a person gets about issues, and leaving a kind of it from the mail itself.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use hub_app::services::mail::escape;
use hub_app::services::outbox::{self, MailPreferences, MailPreferencesPatch};
use hub_app::{App, AuthUser};
use hub_core::Id;
use serde::Deserialize;

use super::shared::Reply;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me/mail", get(preferences).patch(save_preferences))
        // Opened from a mail, without a session: the signature in the link is the permission.
        .route("/mail/unsubscribe", get(confirm_page).post(unsubscribe))
}

async fn preferences(State(app): State<App>, user: AuthUser) -> Reply<MailPreferences> {
    app.run(move |app| app.read(|connection| outbox::preferences(connection, user.id))).await.map(Json)
}

async fn save_preferences(State(app): State<App>, user: AuthUser, Json(patch): Json<MailPreferencesPatch>) -> Reply<MailPreferences> {
    app.run(move |app| app.db.write(|connection| outbox::save_preferences(connection, user.id, &patch))).await.map(Json)
}

#[derive(Deserialize)]
struct Link {
    user: Id,
    kind: String,
    sig: String,
}

/// Asks before changing anything: a mail scanner that opens every link must not unsubscribe.
async fn confirm_page(State(app): State<App>, Query(link): Query<Link>) -> Response {
    app.run(move |app| {
        if !outbox::unsubscribe_signed(app, link.user, &link.kind, &link.sig) {
            return Ok(broken_link());
        }

        let polish = outbox::language_of(app, link.user)? == "pl";
        let (title, ask, button) = if polish {
            ("Wypisanie z maili", format!("Nie dostawać już maili „{}” z TeamHub?", kind_words(&link.kind, true)), "Wypisz mnie")
        } else {
            ("Stop these mails", format!("Stop getting “{}” mails from TeamHub?", kind_words(&link.kind, false)), "Stop them")
        };
        let action = format!("?user={}&kind={}&sig={}", link.user, escape(&link.kind), escape(&link.sig));
        let body = format!("<p>{}</p><form method=\"post\" action=\"{action}\"><button type=\"submit\">{button}</button></form>", escape(&ask));

        Ok(page(StatusCode::OK, title, &body))
    })
    .await
    .unwrap_or_else(IntoResponse::into_response)
}

/// The one-click unsubscribe of RFC 8058 (`List-Unsubscribe=One-Click` in the body, which is
/// not needed to read), and the button of the page above.
async fn unsubscribe(State(app): State<App>, Query(link): Query<Link>) -> Response {
    app.run(move |app| {
        if !outbox::unsubscribe_signed(app, link.user, &link.kind, &link.sig) {
            return Ok(broken_link());
        }

        let polish = outbox::unsubscribe(app, link.user, &link.kind)? == "pl";
        let (title, said) = if polish {
            ("Wypisano", format!("Nie dostaniesz już maili „{}”. Możesz to zmienić w ustawieniach powiadomień.", kind_words(&link.kind, true)))
        } else {
            (
                "Done",
                format!("You will not get “{}” mails any more. You can change this in your notification settings.", kind_words(&link.kind, false)),
            )
        };

        Ok(page(StatusCode::OK, title, &format!("<p>{}</p>", escape(&said))))
    })
    .await
    .unwrap_or_else(IntoResponse::into_response)
}

fn kind_words(kind: &str, polish: bool) -> &'static str {
    match (kind, polish) {
        ("assigned", true) => "przypisano Ci zadanie",
        ("assigned", false) => "an issue was assigned to you",
        ("mention", true) => "wspomniano o Tobie",
        ("mention", false) => "you were mentioned",
        (_, true) => "wiadomości od agenta",
        (_, false) => "news from the agent",
    }
}

fn broken_link() -> Response {
    page(StatusCode::BAD_REQUEST, "TeamHub", "<p>This link does not work. / Ten link nie działa.</p>")
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;max-width:520px;margin:48px auto;padding:0 16px;color:#1f2430\"><h1 style=\"font-size:20px\">{}</h1>{body}</body></html>",
        escape(title),
        escape(title)
    );

    (status, Html(html)).into_response()
}
