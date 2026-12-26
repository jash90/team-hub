//! The live stream of changes.

use std::convert::Infallible;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::{Stream, StreamExt};
use hub_app::access::project_access_by_id;
use hub_app::{auth, App, AuthUser};
use tokio_stream::wrappers::BroadcastStream;

/// The event with which the instance's administrator asks everybody to load the page again (TEAM-195):
/// the only one every organization hears, whichever it was written in.
pub const RELOAD: &str = "instance.reload";

pub fn routes() -> Router<App> {
    Router::new().route("/stream", get(stream))
}

/// Something said to the page itself, which is no change of anybody's data. Its data is no JSON, so
/// that desktop apps and runners, which take every message that says a `kind` for news of work, skip it.
fn signal(name: &str) -> SseEvent {
    SseEvent::default().event(name).data("-")
}

/// Server-sent events: every change the caller may see, as it commits. Who the caller is gets
/// read again for each event of their organization: an owner who is made a member stops getting
/// what only owners see, and the stream ends once they are switched off in the organization or
/// taken out of it, or the organization lets its members in only through its identity provider and they signed in with a
/// password (the page then asks how its session stands before it connects again). The stream of
/// a caller the organization's identity provider let in (`AuthUser::confined`) ends with their session
/// or API token as well, which go when the provider does (TEAM-220).
///
/// Beside the changes (`change`) the stream says `gap` when it could not keep up and has lost some,
/// so that the page loads again what it shows; `alive` at first and while there is nothing to tell, by which a page
/// knows a quiet stream from a dead one (a comment would not reach it); and `reload` for [`RELOAD`].
async fn stream(State(app): State<App>, user: AuthUser, headers: HeaderMap) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let let_in_with = auth::signed_in_with(&headers).filter(|_| user.confined);
    let events = BroadcastStream::new(app.subscribe())
        .filter_map(move |event| {
            let app = app.clone();
            let user = user.clone();
            let let_in_with = let_in_with.clone();

            async move {
                let Ok(event) = event else { return Some(Some(signal("gap"))) };

                if event.org_id != user.org && event.kind != RELOAD {
                    return None;
                }

                let now = app.read(|connection| match &let_in_with {
                    Some(credential) if !auth::still_signed_in(connection, credential)? => Ok(None),
                    _ => auth::refreshed(&app, connection, &user),
                });
                let Ok(Some(now)) = now else { return Some(None) };

                if event.owners_only && !now.is_owner() {
                    return None;
                }

                if event.kind == RELOAD {
                    return Some(Some(signal("reload")));
                }

                if let Some(project_id) = event.project_id {
                    app.read(|connection| project_access_by_id(connection, &now, project_id)).ok()?;
                }

                Some(Some(SseEvent::default().event("change").data(serde_json::to_string(&event).ok()?)))
            }
        })
        .take_while(|event| std::future::ready(event.is_some()))
        .filter_map(|event| std::future::ready(event.map(Ok)));

    let hello = futures_util::stream::once(std::future::ready(Ok(signal("alive"))));

    Sse::new(hello.chain(events)).keep_alive(KeepAlive::new().event(signal("alive")))
}
