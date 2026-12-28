//! What mail a person gets about issues, and leaving a kind of it from the mail itself.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::services::mail::{self, escape};
use hub_app::services::orgs;
use hub_app::services::outbox::{self, MailPreferences, MailPreferencesPatch};
use hub_app::auth::EvenFrozen;
use hub_app::{ApiError, App, AuthUser};
use hub_core::Id;
use serde::Deserialize;
use serde_json::Value;

use super::shared::{Reply, OK};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me/mail", get(preferences).patch(save_preferences))
        // Opened from a mail, without a session: the signature in the link is the permission.
        .route("/mail/unsubscribe", get(confirm_page).post(unsubscribe))
        // Resend's events about mail that went out; the signature is the permission.
        .route("/mail/resend", post(resend_event))
}

/// A bounce or a spam report stops notification mail to the address, and a bounce also marks the mail of
/// an administrator's message as not delivered (TEAM-200). Anything not signed with the stored secret is
/// refused; events of other kinds are taken and ignored, so that Resend
/// does not send them again.
async fn resend_event(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Reply<Value> {
    app.run(move |app| {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
        let now = chrono::Utc::now().timestamp();

        if !mail::webhook_signed(app, &header("svix-id"), &header("svix-timestamp"), &header("svix-signature"), &body, now)? {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "The event is not signed with the webhook secret set in Settings → E-mail",
            ));
        }

        let event: Value = serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("The event is not JSON"))?;

        app.db.write(|connection| mail::record_event(connection, &event, &hub_app::db::now_iso()))
    })
    .await?;

    Ok(OK)
}

async fn preferences(State(app): State<App>, user: AuthUser) -> Reply<MailPreferences> {
    app.run(move |app| app.read(|connection| outbox::preferences(connection, user.id))).await.map(Json)
}

/// Also while the caller's organization is to be deleted (TEAM-63): what mail a person gets, and
/// in which language, is their account's.
async fn save_preferences(State(app): State<App>, EvenFrozen(user): EvenFrozen, Json(patch): Json<MailPreferencesPatch>) -> Reply<MailPreferences> {
    app.run(move |app| {
        app.db.write(|tx| {
            // The web tells the language it shows by itself, whoever is signed in.
            if !patch.kinds.is_empty() {
                orgs::refuse_shared(app, tx, &user)?;
            }

            outbox::save_preferences(tx, user.id, &patch)
        })
    })
    .await
    .map(Json)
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
        ("watching", true) => "zmiany w obserwowanych zadaniach",
        ("watching", false) => "changes in issues you watch",
        ("digest", true) => "podsumowanie dnia",
        ("digest", false) => "the daily summary",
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
