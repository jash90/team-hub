//! The application behind the API: storage, sign-in, the services that change things, and
//! the host that modules plug into. Request work runs on the Rayon pool (`App::run`).

pub mod access;
pub mod app;
pub mod auth;
pub mod client;
pub mod config;
pub mod db;
pub mod error;
pub mod module;
pub mod outbound;
pub mod schema;
pub mod secrets;
pub mod seed;
pub mod services;

pub use app::{Actor, App, Event, Tx, SEPARATE_RANGE};
pub use auth::AuthUser;
pub use config::Config;
pub use error::{ApiError, ApiResult};
pub use module::{
    AfterDeletion,
    FieldSql, FilesPullRequest, IssueDraft, IssueTicket, KeySource, KnownModel, ModelPrices, Module, ModuleChange, ModuleMeta, OpenedFilesPullRequest, OrgModel, ProjectRepository,
    QueryScope, RepositoryBranch, RepositoryBranches, RepositoryToken, RunRequester, ToolSpec, UserToken,
};
