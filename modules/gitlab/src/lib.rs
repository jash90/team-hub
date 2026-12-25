//! GitLab: the merge requests, branches and commits of an organization's GitLab, linked to its issues.
//!
//! An owner connects the organization to a GitLab (`connection.rs`), a project's administrator connects the
//! projects there (`projects.rs`), and `read.rs` reads what is new in them every ten minutes into the code
//! tables of the `github` module, which links it to issues and shows it. Nothing is written to GitLab.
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

use std::time::Duration;

use axum::routing::{delete, get, post};
use axum::Router;
use hub_app::services::exports::OrgTable;
use hub_app::{App, Module, ModuleMeta};

pub use client::Limits;
pub use read::{at_work, poll};

pub(crate) const ID: &str = "gitlab";
const POLL_EVERY: Duration = Duration::from_secs(600);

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

    fn start(&self, app: &App) {
        let app = app.clone();
        let spawned = std::thread::Builder::new().name("gitlab-poll".to_string()).spawn(move || loop {
            std::thread::sleep(POLL_EVERY);
            poll(&app, Limits::LONG);
        });

        if let Err(error) = spawned {
            tracing::error!("could not start reading GitLab: {error}");
        }
    }
}
