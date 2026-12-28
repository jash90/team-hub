//! What the routes answer with and take; exported to TypeScript by `cargo test`.

use hub_core::Id;
use hub_mod_github::model::GithubRepo;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The GitLab of an organization, for its owners.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabConnection {
    pub base_url: String,
    pub connected: bool,
    /// The end of the stored token. The token itself is never sent.
    pub token_hint: Option<String>,
    /// The account on GitLab the token belongs to.
    pub username: Option<String>,
    /// The token's last day (`2027-01-31`); absent when it has none or GitLab does not tell.
    pub expires_at: Option<String>,
    /// Why GitLab is no longer read.
    pub error: Option<String>,
    /// GitLab asked to wait until then.
    pub held_until: Option<String>,
    /// How many projects of GitLab the organization's projects have connected.
    pub projects: i64,
    /// Told once, when the token was removed: the projects whose webhook may have stayed in GitLab.
    pub webhooks_left: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabConnectionInput {
    pub base_url: String,
    pub token: String,
}

/// The projects of GitLab connected to a project here, for its administrators.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabProjects {
    /// Whether an owner has connected the organization to a GitLab.
    pub connected: bool,
    /// Why GitLab is not read now.
    pub error: Option<String>,
    pub repos: Vec<GithubRepo>,
    /// One for each of them; none while GitLab is not read.
    pub webhooks: Vec<GitlabWebhook>,
}

/// Whether GitLab says at once that something happened in a connected project. Every project is read on a
/// timer as well.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabWebhook {
    pub repo_id: Id,
    pub live: bool,
    /// When something last came through the webhook.
    pub seen_at: Option<String>,
    /// Why nothing does.
    pub error: Option<String>,
}

/// What came of disconnecting a project.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabRemoved {
    /// Team-hub's webhook may have stayed in GitLab.
    pub webhook_left: bool,
}

/// A project on GitLab that can be connected.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabAvailable {
    pub remote_id: i64,
    /// With its group and subgroups: `group/subgroup/project`.
    pub path: String,
    /// Connected in this organization already.
    pub connected: bool,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitlabProjectInput {
    pub remote_id: i64,
}
