//! GitLab: the merge requests, branches and commits of an organization's GitLab, linked to its issues.
//!
//! An owner connects the organization to a GitLab (`connection.rs`), a project's administrator connects the
//! projects there (`projects.rs`), and `read.rs` reads what is new in them every ten minutes, or when GitLab
//! sends word of it (`webhook.rs`), into the code tables of the `github` module, which links it to issues and
//! shows it. All that is written to GitLab is team-hub's own webhook in a connected project.
//!
//! The module is off until the instance's administrator switches it on, and while it is off, for the
//! instance, an organization or a project, no request goes to any GitLab.

mod answers;
mod client;
mod connection;
mod projects;
mod read;
mod schema;
pub mod types;
mod webhook;

use std::time::Duration;

use axum::routing::{delete, get, post};
use axum::Router;
use hub_app::services::exports::OrgTable;
use hub_app::services::retention::Removed;
use hub_app::{ApiResult, App, Module, ModuleMeta};
use hub_core::Id;

pub use client::Limits;
pub use read::{at_work, poll, read_wanted};
pub use webhook::MAX_DELIVERY_BYTES;

pub(crate) const ID: &str = "gitlab";
const POLL_EVERY: Duration = Duration::from_secs(600);
/// How often it is looked whether GitLab sent word of a project.
const LOOK_EVERY: Duration = Duration::from_secs(10);

type Reading = fn(&App, Limits);

pub struct GitlabModule;

impl Module for GitlabModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: ID,
            name: "GitLab",
            description: "Merge requests, branches and commits from GitLab, linked to issues and shown next to GitHub's.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &["github"],
            // For good: it sends requests to a server an organization names, so the instance's
            // administrator decides.
            default_enabled: false,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        vec![
            OrgTable::of_org("gl_connection"),
            OrgTable::of_org("gl_project"),
            OrgTable::rows("gl_left", "SELECT * FROM gl_left WHERE repo_id IN (SELECT repo_id FROM gl_project WHERE org_id = ?1)"),
            OrgTable::left("gl_delivery", "the ids of what GitLab sent in the last minutes, kept to know one that comes again"),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(
            Router::new()
                .route("/connection", get(connection::get_connection).put(connection::put_connection).delete(connection::delete_connection))
                .route("/projects/{key}/available", get(projects::available))
                .route("/projects/{key}/repositories", get(projects::list).post(projects::add))
                .route("/repositories/{id}", delete(projects::remove))
                .route("/repositories/{id}/sync", post(projects::sync)),
        )
    }

    fn hooks(&self) -> Option<Router<App>> {
        Some(webhook::hooks())
    }

    /// The webhooks of an organization that is being deleted go from GitLab while its token is still here. Its
    /// people are gone already, so the log names those that stay.
    fn org_deleting(&self, app: &App, org_id: Id) -> ApiResult<Vec<Removed>> {
        let gone = webhook::take_down(app, org_id, "org_id", org_id)?;

        for hook in app.read(|connection| webhook::left(connection, "org_id", org_id, &gone))? {
            tracing::warn!("organization {org_id} is deleted, and the webhook of {} may stay in GitLab", hook.full_name);
        }

        Ok(vec![Removed::rows("GitLab webhooks", gone.len() as u64)])
    }

    fn start(&self, app: &App) {
        let timers: [(&str, Duration, Reading); 2] = [("gitlab-poll", POLL_EVERY, poll), ("gitlab-wanted", LOOK_EVERY, read_wanted)];

        for (name, pause, read) in timers {
            let app = app.clone();
            let spawned = std::thread::Builder::new().name(name.to_string()).spawn(move || loop {
                std::thread::sleep(pause);
                read(&app, Limits::LONG);
            });

            if let Err(error) = spawned {
                tracing::error!("could not start reading GitLab: {error}");
            }
        }
    }
}
