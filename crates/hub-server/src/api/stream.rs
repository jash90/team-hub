//! The live stream of changes.

use std::convert::Infallible;

use axum::extract::State;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::{Stream, StreamExt};
use hub_app::access::project_access_by_id;
use hub_app::{auth, App, AuthUser};
use tokio_stream::wrappers::BroadcastStream;

pub fn routes() -> Router<App> {
    Router::new().route("/stream", get(stream))
}

/// Server-sent events: every change the caller may see, as it commits. Who the caller is gets
/// read again for each event of their organization: an owner who is made a member stops getting
/// what only owners see, and the stream ends once they are switched off in the organization or
/// taken out of it (the browser then connects again, to wherever its session acts now).
async fn stream(State(app): State<App>, user: AuthUser) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let events = BroadcastStream::new(app.subscribe())
        .filter_map(move |event| {
            let app = app.clone();
            let user = user.clone();

            async move {
                let event = event.ok()?;

                if event.org_id != user.org {
                    return None;
                }

                let Ok(Some(now)) = app.read(|connection| auth::refreshed(connection, &user)) else { return Some(None) };

                if event.owners_only && !now.is_owner() {
                    return None;
                }

                if let Some(project_id) = event.project_id {
                    app.read(|connection| project_access_by_id(connection, &now, project_id)).ok()?;
                }

                Some(Some(SseEvent::default().event("change").data(serde_json::to_string(&event).ok()?)))
            }
        })
        .take_while(|event| std::future::ready(event.is_some()))
        .filter_map(|event| std::future::ready(event.map(Ok)));

    Sse::new(events).keep_alive(KeepAlive::default())
}
