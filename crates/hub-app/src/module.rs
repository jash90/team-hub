//! What a module is. Everything beyond the tracker's core (code hosting, the knowledge base,
//! imports, reports, agents) plugs in through this trait and can be switched off.

use std::path::PathBuf;

use axum::Router;
use chrono::{DateTime, Utc};
use hub_core::query::{Clause, QueryFieldInfo};
use hub_core::runners::{PersonalKey, Runner};
use hub_core::schedule::{ScheduledTask, TaskKind, TaskOption, TaskStarted};
use hub_core::templates::ProjectTemplate;
use hub_core::{DemoLanguage, Id, IssueRow, QuickHit, User};
use rusqlite::types::Value;
use rusqlite::Connection;

use crate::access::ProjectAccess;
use crate::app::{Actor, App, Event, Tx};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::services::exports::OrgTable;
use crate::services::retention::Removed;

#[derive(Debug, Clone, Copy)]
pub struct ModuleMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub version: &'static str,
    pub depends_on: &'static [&'static str],
    pub default_enabled: bool,
}

/// A condition on the issue aliased `i`, with the values for its `?` placeholders in order.
#[derive(Debug, Clone, Default)]
pub struct FieldSql {
    pub sql: String,
    pub params: Vec<Value>,
}

/// A tool a module offers to AI agents (served over MCP by the `agents` module).
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the arguments object.
    pub input_schema: serde_json::Value,
    /// True when calling the tool changes nothing.
    pub read_only: bool,
}

pub struct QueryScope<'a> {
    pub user: &'a AuthUser,
    pub now: DateTime<Utc>,
}

/// A value of its own a module changed on an issue (`Module::write_issue`), as a person reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleChange {
    /// What the value is called. The issue's history has it as `ext:<name>`, so that a name people
    /// chose never reads as a field of the core's, such as `status`.
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// An issue about to be created in a project whose keys another system gives out: what that
/// system is to be told of it, as the module wrote it down.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueDraft {
    pub project_id: Id,
    pub body: serde_json::Value,
}

/// The number another system gave an issue, and what the module has to remember of it.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueTicket {
    pub number: i64,
    pub data: serde_json::Value,
}

/// A module that keeps projects in step with another system, which then gives out the keys of
/// their issues: an issue exists there before it exists here (`App::write_creating`).
pub trait KeySource: Send + Sync {
    /// Whether the keys of this project come from the other system.
    fn gives_keys(&self, connection: &Connection, project_id: Id) -> ApiResult<bool>;

    /// Whether the other system goes on giving out keys of this project's issues while those
    /// made here are not made there (the project only reads it, or the module that would have
    /// it make them is switched off, TEAM-85). An issue made here then takes its number from a
    /// range the other system's numbers do not reach (`SEPARATE_RANGE`), never the next of the
    /// other system's, which that system would give one of its own. Asked only where no module
    /// gives the project's keys (`gives_keys`), and whether the module is switched on or not: a
    /// project that has it switched off is read again once it is switched back on.
    fn numbers_elsewhere(&self, _connection: &Connection, _project_id: Id) -> ApiResult<bool> {
        Ok(false)
    }

    /// What the other system is to be told of an issue, read inside the transaction that made
    /// it. The same issue must give the same draft each time, whatever its number and id.
    fn draft(&self, connection: &Connection, issue_id: Id) -> ApiResult<serde_json::Value>;

    /// Creates the issues in the other system and answers with a ticket for each, in order.
    /// Blocks on the network, outside any transaction. An error means that none is to be
    /// created here; what the other system has of them by then is the module's to deal with.
    fn create(&self, app: &App, actor: &Actor, drafts: &[IssueDraft]) -> ApiResult<Vec<IssueTicket>>;

    /// Ties an issue to its ticket, in the transaction that creates it under that number.
    fn settle(&self, tx: &Tx, issue_id: Id, ticket: &IssueTicket) -> ApiResult<()>;

    /// The issues of these tickets were not created here after all, for `error`. Answers with
    /// what to say of it, which may name what they are known by there.
    fn abandon(&self, app: &App, tickets: &[IssueTicket], error: ApiError) -> ApiError;
}

/// A code repository a module connects to a project. When a module changes which ones it
/// connects, or learns a new default branch of one, it emits `project.repositories` for the
/// project.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectRepository {
    /// `owner/name`.
    pub full_name: String,
    pub default_branch: String,
    /// The web address of the code host the repository is cloned from (`{gitBase}/owner/name.git`),
    /// when the module knows one: a GitHub Enterprise Server's, say. None: GitHub's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub git_base: Option<String>,
}

/// A token that lets a runner clone, fetch and push one repository connected to a project and
/// nothing else, until `expires_at` (RFC 3339, about an hour away).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryToken {
    pub token: String,
    pub expires_at: String,
}

/// A person's own token for the code host, which acts there as them (the account they linked,
/// `login`), until `expires_at` (RFC 3339) when it expires at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserToken {
    pub token: String,
    pub expires_at: Option<String>,
    pub login: String,
}

/// One branch of a repository and the commit it points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryBranch {
    pub name: String,
    pub sha: String,
}

/// The branches of a repository as its code host lists them, `truncated` when there were more
/// than were read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryBranches {
    pub default_branch: Option<String>,
    pub branches: Vec<RepositoryBranch>,
    pub truncated: bool,
}

/// Who asked for a run and holds it on a runner of their own (`Module::run_requester`): what is done
/// for the run is done as them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRequester {
    pub user_id: Id,
    /// The run or the caller is confined to the project's organization (`AuthUser::confined`): on a code
    /// host they act as themselves only in a repository the organization reaches there.
    pub confined: bool,
}

/// Files to commit on top of a commit of a repository connected to a project, on a branch of their
/// own, and to open as a pull request (`Module::open_files_pull_request`): how team-hub delivers
/// what it wrote itself, such as the e2e tests made from an exploration (TEAM-30). The branch is
/// new: it is never one that exists, and never the base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesPullRequest {
    /// `owner/name`.
    pub repo: String,
    /// The commit the new one goes on top of.
    pub parent: String,
    /// The branch the pull request merges into; the repository's default branch when none.
    pub base: Option<String>,
    /// The branch to make; `fallback_branch` when it exists already.
    pub branch: String,
    pub fallback_branch: String,
    pub message: String,
    pub title: String,
    pub body: String,
    /// Each file as its path from the repository's root and its text.
    pub files: Vec<(String, String)>,
    /// The person in whose name it is opened, with the account they linked; the module's own
    /// access (the GitHub App) when they have linked none. The code host refusing the person is
    /// the answer: it is not tried again as the module.
    pub as_user: Option<Id>,
    /// A session or a job confined to the project's organization asked for it (`AuthUser::confined`):
    /// the person's account counts only for a repository the organization reaches through the module's
    /// own access, which is used for any other.
    pub confined: bool,
}

/// The pull request `Module::open_files_pull_request` opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedFilesPullRequest {
    pub number: i64,
    pub url: String,
    /// The branch it was opened from.
    pub branch: String,
    /// It was opened in the person's name (`FilesPullRequest::as_user`), not the module's.
    pub as_user: bool,
}

/// The AI model an organization's owner set up in team-hub for its AI work (the agents module's
/// settings: the provider chosen, its key, address and models), as another module hands it on:
/// to the runner of an exploration, which needs a model and may find none in the suite (TEAM-27).
/// For one activity (`App::org_model_for`, TEAM-12) it is the provider and model assigned to it.
#[derive(Clone, PartialEq)]
pub struct OrgModel {
    /// The provider's id (`anthropic`, `openai`, `openrouter`, `zai`).
    pub provider: String,
    /// Its name as people read it (`Anthropic`).
    pub provider_name: String,
    /// How it is spoken to: `messages` (the Anthropic Messages API, `{api_url}/v1/messages`) or
    /// `chat` (OpenAI Chat Completions, `{api_url}/chat/completions`).
    pub wire: &'static str,
    /// For `chat`: the role of the instructions and the field that caps an answer, where the
    /// provider differs from the plain Chat Completions request (`system`, `max_tokens`).
    pub system_role: Option<&'static str>,
    pub max_tokens_field: Option<&'static str>,
    pub api_url: String,
    /// The model a request takes unless it names one of `models`.
    pub default_model: String,
    /// The models a request may name; empty where the provider's list is not known ahead.
    pub models: Vec<KnownModel>,
    /// The provider's models come from a catalog (OpenRouter), whose ids are always `vendor/model`.
    pub catalog: bool,
    /// The organization's key for the provider; none while nobody has set one, or while an owner
    /// has not let explorations' runners have it. The organization's AI being turned off by the
    /// instance's administrator, or its provider or model not being allowed, gives no `OrgModel` at
    /// all but the refusal (`Module::org_model`).
    pub api_key: Option<String>,
    /// The organization has spent this month's budget for the model.
    pub cap_reached: bool,
}

impl std::fmt::Debug for OrgModel {
    /// The key is never shown, only whether there is one.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OrgModel")
            .field("provider", &self.provider)
            .field("wire", &self.wire)
            .field("api_url", &self.api_url)
            .field("default_model", &self.default_model)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .field("cap_reached", &self.cap_reached)
            .finish()
    }
}

impl OrgModel {
    /// The model a request takes: `named` when it is one of the provider's (or the provider's list
    /// is not known ahead), else the default. A catalog not known ahead still takes only its own
    /// kind of id, `vendor/model`: one without a slash was named for another provider.
    pub fn model_for(&self, named: Option<&str>) -> String {
        named
            .filter(|named| match self.models.is_empty() {
                true => !self.catalog || named.contains('/'),
                false => self.knows(named),
            })
            .unwrap_or(&self.default_model)
            .to_string()
    }

    /// Whether `id` is one of the provider's models.
    pub fn knows(&self, id: &str) -> bool {
        self.models.iter().any(|model| model.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::{KnownModel, OrgModel};

    fn org_model(provider: &str, catalog: bool, models: &[&str]) -> OrgModel {
        OrgModel {
            provider: provider.into(),
            provider_name: provider.into(),
            wire: "chat",
            system_role: None,
            max_tokens_field: None,
            api_url: "https://example.test".into(),
            default_model: "default-model".into(),
            models: models.iter().map(|model| KnownModel { id: model.to_string(), name: model.to_string() }).collect(),
            catalog,
            api_key: None,
            cap_reached: false,
        }
    }

    #[test]
    fn a_model_named_for_another_provider_gives_way_to_the_default() {
        // OpenRouter's catalog not kept yet: an OpenAI id queued before explorations moved there is not sent to it.
        let openrouter = org_model("openrouter", true, &[]);
        assert_eq!(openrouter.model_for(Some("gpt-6-luna")), "default-model");
        assert_eq!(openrouter.model_for(Some("openai/gpt-6-luna")), "openai/gpt-6-luna");
        assert_eq!(openrouter.model_for(None), "default-model");

        // A provider's own list decides; a list not known ahead of a provider without a catalog takes any id.
        let openai = org_model("openai", false, &["gpt-6-luna"]);
        assert_eq!((openai.model_for(Some("gpt-6-luna")), openai.model_for(Some("claude-sonnet-5-5"))), ("gpt-6-luna".to_string(), "default-model".to_string()));
        assert_eq!(org_model("anthropic", false, &[]).model_for(Some("claude-sonnet-5-5")), "claude-sonnet-5-5");
    }
}

/// One of the models of the organization's provider: its id, as a request names it, and its name
/// as people read it.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownModel {
    pub id: String,
    pub name: String,
}

/// What a model costs, in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPrices {
    pub input: f64,
    pub cached_input: f64,
    pub cache_write: f64,
    pub output: f64,
}

/// What a module still does about a deleted account once the deletion has committed
/// (`Module::account_deleting`): it logs what fails, since the account is gone by then.
pub type AfterDeletion = Box<dyn FnOnce(&App)>;

// The unit type supplies the empty implementation for modules without a capability.
pub trait AiModels: Send + Sync {
    /// The AI model organization `org_id` set up for its AI work, with its key, when this module
    /// keeps that setting (the agents module); other modules ask through `App::org_model`.
    fn org_model(&self, _app: &App, _connection: &Connection, _org_id: Id) -> Option<ApiResult<OrgModel>> {
        None
    }

    /// The AI model organization `org_id` set up for one of its activities (TEAM-12), such as
    /// `explore`: the provider and model an owner assigned it, else the organization's default.
    /// Other modules ask through `App::org_model_for`; a module that keeps no such assignments
    /// answers with its `org_model`.
    fn org_model_for(&self, app: &App, connection: &Connection, org_id: Id, _activity: &str) -> Option<ApiResult<OrgModel>> {
        self.org_model(app, connection, org_id)
    }

    /// What model `model` of provider `provider` costs organization `org_id`, when this module
    /// knows it (a provider whose models are fetched, OpenRouter, is priced from the catalog kept
    /// for the organization's address, never fetched here); other modules ask through
    /// `App::model_prices`.
    fn model_prices(&self, _app: &App, _connection: &Connection, _org_id: Id, _provider: &str, _model: &str) -> ApiResult<Option<ModelPrices>> {
        Ok(None)
    }

    /// The providers of AI models this module asks, with their own models, when it keeps the
    /// organizations' AI (the agents module): what the instance's administrator picks from when
    /// limiting an organization's AI (`services::limits`). Other modules ask through
    /// `App::ai_providers`.
    fn ai_providers(&self) -> Vec<hub_core::AiProviderInfo> {
        Vec::new()
    }

    /// Organization `org_id`'s AI as its owners set it up, for the instance's administrator: which
    /// providers have a key (never the key nor any part of it), the models, the kinds of run, the
    /// cap, the spending and whether it runs; when this module keeps that setting. Other modules ask
    /// through `App::org_ai_view`.
    fn org_ai_view(&self, _app: &App, _connection: &Connection, _org_id: Id) -> Option<ApiResult<hub_core::OrgAiView>> {
        None
    }
}

impl AiModels for () {}

pub trait Repositories: Send + Sync {
    /// The code repositories this module connects to the project, the main one first; other
    /// modules ask through `App::project_repositories`.
    fn project_repositories(&self, _connection: &Connection, _project_id: Id) -> ApiResult<Vec<ProjectRepository>> {
        Ok(Vec::new())
    }

    /// A token for `repo` (`owner/name`), when it is one of the repositories this module
    /// connects to the project and the module can give one; other modules ask through
    /// `App::repository_token`. It may ask the code host, so it is never called inside a write.
    fn repository_token(&self, _app: &App, _project_id: Id, _repo: &str) -> Option<ApiResult<RepositoryToken>> {
        None
    }

    /// Whether this module could give a token for `repo` (`owner/name`) in the project
    /// (`repository_token`), decided from what it has stored, without asking the code host:
    /// `Some(Ok(false))` when it gives tokens but not for that one, `None` when it gives none.
    /// Other modules ask through `App::repository_reachable`, inside a write too.
    fn repository_reachable(&self, _connection: &Connection, _project_id: Id, _repo: &str) -> Option<ApiResult<bool>> {
        None
    }

    /// Where the repositories this module connects to the project are cloned from as
    /// `<base>/owner/name.git` (e.g. `https://github.com`), so a runner is told it with its work
    /// instead of being set up with it; other modules ask through `App::git_base`.
    fn git_base(&self, _app: &App, _project_id: Id) -> Option<ApiResult<String>> {
        None
    }

    /// The token of the code host account `user_id` linked through this module, renewed first
    /// when it is about to expire; `Some(Ok(None))` when the person has linked none. Other
    /// modules ask through `App::user_token`. It may ask the code host, so it is never called
    /// inside a write.
    fn user_token(&self, _app: &App, _user_id: Id) -> Option<ApiResult<Option<UserToken>>> {
        None
    }

    /// The branches of `repo` (`owner/name`), when it is one of the repositories this module
    /// connects to the project and the module can read them; other modules ask through
    /// `App::repository_branches`. It asks the code host, so it is never called inside a write.
    fn repository_branches(&self, _app: &App, _project_id: Id, _repo: &str) -> Option<ApiResult<RepositoryBranches>> {
        None
    }

    /// Commits `request.files` on a new branch of `request.repo` and opens a pull request of it,
    /// when that is one of the repositories this module connects to the project; other modules ask
    /// through `App::open_files_pull_request`. It asks the code host, so it is never called inside
    /// a write.
    fn open_files_pull_request(&self, _app: &App, _project_id: Id, _request: &FilesPullRequest) -> Option<ApiResult<OpenedFilesPullRequest>> {
        None
    }
}

impl Repositories for () {}

pub trait SearchFields: Send + Sync {
    /// Fields this module adds to the query language.
    fn query_fields(&self) -> Vec<QueryFieldInfo> {
        Vec::new()
    }

    /// The same as `viewer` is offered them, for a module whose fields depend on the projects a
    /// person sees. `viewer` acts through this module, so the usual access checks leave out a project
    /// that has switched it off.
    fn query_fields_for(&self, _connection: &Connection, _viewer: &AuthUser) -> ApiResult<Vec<QueryFieldInfo>> {
        Ok(self.query_fields())
    }

    /// SQL for a clause on one of this module's fields; none when the field is not the module's.
    fn compile_field(&self, _connection: &Connection, _clause: &Clause, _scope: &QueryScope) -> Option<ApiResult<FieldSql>> {
        None
    }

    fn quick_search(&self, _connection: &Connection, _viewer: &AuthUser, _text: &str) -> ApiResult<Vec<QuickHit>> {
        Ok(Vec::new())
    }
}

impl SearchFields for () {}

pub trait IssuePresentation: Send + Sync {
    /// Adds this module's entry to `ext` of each row (badges on cards and lists). The host
    /// drops the entry again for rows of a project where the module is switched off.
    fn decorate_issues(&self, _connection: &Connection, _rows: &mut [IssueRow]) -> ApiResult<()> {
        Ok(())
    }

    /// Data for the module's panel on an issue's page. Not asked for issues of a project
    /// where the module is switched off.
    fn issue_panel(&self, _app: &App, _connection: &Connection, _issue: &IssueRow, _viewer: &AuthUser) -> ApiResult<Option<serde_json::Value>> {
        Ok(None)
    }
}

impl IssuePresentation for () {}

pub trait ScheduledTasks: Send + Sync {
    /// What this module can run on a schedule (`docs/schedule.md`). The id of a kind is
    /// "<module id>.<name>", and its `module` the module's id; anything else is left out.
    fn task_kinds(&self) -> Vec<TaskKind> {
        Vec::new()
    }

    /// Starts a task of one of this module's kinds; none when the kind is not the module's.
    /// `actor` is the person the task runs as, acting through this module, so the usual
    /// access checks apply. Called outside any transaction, and never while the module is
    /// off for the instance or for the task's project. Starting is quick: work that takes
    /// long is handed on, the answer is `TaskStarted::Running`, and the module reports the
    /// end with `services::schedule::finish`.
    fn start_task(&self, _app: &App, _task: &ScheduledTask, _actor: &AuthUser) -> Option<ApiResult<TaskStarted>> {
        None
    }

    /// The options of field `field` (of type `choice`) of one of this module's kinds, `kind`, in
    /// `project`, as `viewer` may see them: what the form offers, and what a saved value must be
    /// one of. None when the field is not the module's. The core has checked that `viewer` reads
    /// the project, that the module is on for it, and that the kind has such a field. An option
    /// whose value is empty is not listed: the field's `empty_label` names that one.
    fn task_field_options(&self, _app: &App, _connection: &Connection, _viewer: &AuthUser, _project: &ProjectAccess, _kind: &str, _field: &str) -> Option<ApiResult<Vec<TaskOption>>> {
        None
    }
}

impl ScheduledTasks for () {}

pub trait Module: Send + Sync + 'static {
    fn meta(&self) -> ModuleMeta;

    /// The module's own tables; applied in order, each once.
    fn migrations(&self) -> &'static [&'static str] {
        &[]
    }

    /// Routes under `/api/m/<id>`; callers are signed in.
    fn routes(&self) -> Option<Router<App>> {
        None
    }

    /// Routes under `/hooks/<id>` for other systems to call; the module authenticates them itself.
    fn hooks(&self) -> Option<Router<App>> {
        None
    }

    /// Called in the transaction that deletes a project, while the project is still there, and
    /// for switched-off modules too. What refers to the project by a foreign key goes with it;
    /// this is for the rest. An error refuses the deletion.
    fn project_deleting(&self, _tx: &Tx, _project_id: Id) -> ApiResult<()> {
        Ok(())
    }

    /// Called in the transaction that starts `project` from a built-in template, once the core
    /// has made its types, statuses and sample issues, for each module switched on for the
    /// project. The module makes what it keeps of the template (the wiki: the sample pages, in a
    /// space of the project's own) in `language`, and writes each piece down as an example
    /// (`services::templates::mark_example`), so that "Remove examples" finds it again. An error
    /// refuses the project.
    fn template_applied(&self, _tx: &Tx, _project: &ProjectAccess, _template: &ProjectTemplate, _language: DemoLanguage) -> ApiResult<()> {
        Ok(())
    }

    /// Called in the transaction that removes the examples of a project
    /// (`services::templates::remove_examples`), for switched-off modules too, before the core
    /// removes its own. The module deletes the examples of the kinds it made that are still in
    /// the project and that nothing people made hangs on; their rows of `project_example` go with
    /// them. What it keeps, the core stops counting as an example afterwards.
    fn examples_removing(&self, _tx: &Tx, _project_id: Id) -> ApiResult<()> {
        Ok(())
    }

    /// Called in the transaction that makes a person a member of an organization, whichever way they
    /// come in (`services::orgs::add_member`), and for one who is a member already too, for
    /// switched-off modules as well. What a session confined to another organization
    /// (`AuthUser::confined`) put on the person's account in the module goes, and they are told: it
    /// must not serve them in this one. An error refuses the membership.
    fn member_joined(&self, _tx: &Tx, _org_id: Id, _user_id: Id) -> ApiResult<()> {
        Ok(())
    }

    /// Called in the transaction that takes a person out of an organization (they leave, or an
    /// owner removes them), for switched-off modules too: what the module keeps of theirs in that
    /// organization, and that would let them act in it, goes. Nothing of other organizations is
    /// touched. An error refuses the removal.
    fn member_removed(&self, _tx: &Tx, _org_id: Id, _user_id: Id) -> ApiResult<()> {
        Ok(())
    }

    /// Called in the transaction that deletes the account of `person` (TEAM-184,
    /// `services::account_deletion`), given as they were until now, for switched-off modules too, and
    /// before the person is taken out of each of their organizations (`member_removed`). What the module
    /// keeps that is the person's own goes, whatever organization it was for, what they asked for and is
    /// not done yet is called off, and `account_deletion::DELETED_NAME` takes the place of their name
    /// where the module copied it into a text. What names them by their id stays: it shows a deleted
    /// account from now on. An error refuses the deletion. What another system is to be told is answered,
    /// and done once the transaction has committed, so that nothing waits for the network inside it.
    fn account_deleting(&self, _tx: &Tx, _person: &User) -> ApiResult<Option<AfterDeletion>> {
        Ok(None)
    }

    /// Refuses, with the reason, to delete organization `org_id` now (TEAM-63): while it imports
    /// from another system, say. Asked when an owner requests the deletion, and again before the
    /// deletion starts, which then waits for the next round. Called for switched-off modules too,
    /// which tell from `app` that they are off: an owner cannot reach a switched-off module to do
    /// what it asks.
    fn org_deletion_refused(&self, _app: &App, _connection: &Connection, _org_id: Id) -> ApiResult<()> {
        Ok(())
    }

    /// Called while organization `org_id` is being deleted (TEAM-63, `services::org_deletion`),
    /// for switched-off modules too, before its projects go. Deletes what the module keeps of the
    /// organization, its projects' rows too where there are many (each project still goes through
    /// `project_deleting` afterwards), in small batches (`org_deletion::in_batches`), each in a
    /// transaction of its own, and notes the files they name in the same transaction
    /// (`org_deletion::remove_file_later`): they are removed from disk once it has committed. The
    /// organization's people are gone already. It may be called again after a restart, with part
    /// of it done: running it again removes nothing more. Whatever the module leaves of the
    /// organization in a column named `org_id` the core deletes afterwards, but what refers to it
    /// some other way (a full-text index, a `link`, a file) is the module's to remove here.
    fn org_deleting(&self, _app: &App, _org_id: Id) -> ApiResult<Vec<Removed>> {
        Ok(Vec::new())
    }

    /// Called before an owner ends the organization's connection to Atlassian
    /// (`services::atlassian::disconnect`), outside any transaction, while its access still works,
    /// for switched-off modules too: what the module registered at Atlassian through that
    /// connection (Jira's webhooks) goes there now, as nothing can remove it once the tokens are
    /// gone. What it answers is held until the connection is gone (a lock), so that none of the
    /// module's own work slips in between. Failing to remove something does not stop the
    /// disconnect: the module logs it, and Atlassian lets it run out.
    fn atlassian_disconnecting(&self, _app: &App, _org_id: Id) -> Option<Box<dyn std::any::Any>> {
        None
    }

    /// Called by the cleanup of old data (`services::retention`), at most once an hour, for every
    /// organization and then once with `None` for rows that belong to none; for switched-off
    /// modules too. Deletes what the module keeps of that organization that is older than its
    /// period in `services::retention` (use `retention::in_batches`, so that no transaction holds
    /// the writing connection for long), removes files only after their rows are gone, and says
    /// how many of what went. Running it again removes nothing more. Nothing of another
    /// organization is touched.
    fn clean_up(&self, _app: &App, _org_id: Option<Id>, _now: DateTime<Utc>) -> ApiResult<Vec<Removed>> {
        Ok(Vec::new())
    }

    /// The bytes of the files this module keeps on disk for organization `org_id` (TEAM-63,
    /// `services::storage`): what counts against its storage quota besides attachments. Read from
    /// a running total the module keeps in a table of its own with triggers on the rows that name
    /// the files, so it costs a row read. Called for switched-off modules too.
    fn stored_bytes(&self, _connection: &Connection, _org_id: Id) -> ApiResult<i64> {
        Ok(0)
    }

    /// Counts that running total again from the rows, for every organization, and writes it over
    /// the total. Answers the organizations whose total was wrong. Called by the cleanup of old data
    /// at the end of each round, in a write transaction.
    fn recount_stored_bytes(&self, _connection: &Connection) -> ApiResult<Vec<Id>> {
        Ok(Vec::new())
    }

    /// Every table of the module's, and what of it goes into the archive of an organization's
    /// data that its owners download (TEAM-63, `services::exports`): its rows, as a query whose
    /// `?1` is the organization's id and that selects nothing of another organization
    /// (`OrgTable::of_org`, `of_projects`, `of_issues` cover most tables), or nothing, with the
    /// reason (`OrgTable::left`): credentials, digests and sealed secrets never go, nor a column
    /// whose name looks like one (`exports::secret_looking`). Every table the module's migrations
    /// make must be here, once; a test checks it. Called for switched-off modules too.
    fn org_tables(&self) -> Vec<OrgTable> {
        Vec::new()
    }

    /// The files of organization `org_id` this module keeps on disk that go into its archive with
    /// their bytes (TEAM-89, `services::exports`): each as the path it gets in the archive (under
    /// `files/<module's folder>/`, as a column of the module's exported rows says) and where it is on
    /// disk. Read in the same snapshot as the rows. A file missing from disk is listed in the
    /// manifest as missing. Called for switched-off modules too.
    fn org_files(&self, _app: &App, _connection: &Connection, _org_id: Id) -> ApiResult<Vec<(String, PathBuf)>> {
        Ok(Vec::new())
    }

    /// The kinds of things this module puts at an end of a `link` besides issues (the wiki:
    /// `page`), each with a query of the ids, as text, of the organization `?1`'s. An
    /// organization's archive takes the links with an end among its things, besides those with
    /// an end at one of its issues. Called for switched-off modules too.
    fn org_link_ends(&self) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    /// Called after the transaction that produced the event has committed.
    fn on_event(&self, _app: &App, _event: &Event) {}

    /// The address commits made for person `user_id` carry, of the code host account they linked
    /// through this module: one the code host counts as theirs, and no mailbox of theirs. `None` when
    /// they linked none. Other modules ask through `App::commit_email`.
    fn commit_email(&self, _connection: &Connection, _user_id: Id) -> ApiResult<Option<String>> {
        Ok(None)
    }

    /// The person who requested run `run_id` of this module, when that is `caller`, `caller` is
    /// also the owner of the runner holding it, and the run is for issue `issue_id` and not over
    /// yet; `Some(Ok(None))` for one of the module's runs that does not qualify. Whoever holds
    /// somebody else's run never acts as its requester. Work done for the run in the
    /// requester's name (a pull request) goes through here. Other modules ask through
    /// `App::run_requester`.
    fn run_requester(&self, _app: &App, _caller: &AuthUser, _run_id: Id, _issue_id: Id) -> Option<ApiResult<Option<RunRequester>>> {
        None
    }

    /// Whether `caller`, a runner with a credential of its own (`AuthUser::runner`), carries out run
    /// `run_id` of this module, which is for issue `issue_id`, works on `repo` (`owner/name`) and is not
    /// over yet. Work done for such a run is nobody's own, whoever asked for it. Other modules ask through
    /// `App::holds_run`.
    fn holds_run(&self, _app: &App, _caller: &AuthUser, _run_id: Id, _issue_id: Id, _repo: &str) -> Option<ApiResult<bool>> {
        None
    }

    /// What this module's work spent of organization `org_id`'s model key (`org_model`) since
    /// `since` (RFC 3339), in US dollars: it counts toward the organization's monthly cap, which
    /// the module that keeps the setting adds up through `App::model_spend`.
    fn model_spend(&self, _connection: &Connection, _org_id: Id, _since: &str) -> ApiResult<f64> {
        Ok(0.0)
    }

    /// Writes what a request sent for this module with an issue (`IssuePatch::ext`, under the module's
    /// id), in the transaction that creates or changes the issue, after the core's own fields. Asked
    /// only where the module is on in the project, for somebody who may edit the issue. What `value`
    /// means, null included, is the module's. Answers what changed, and nothing for a value that stays
    /// as it was: when an issue is changed the core writes it into the history and announces it with the
    /// rest, so the module emits no event. An error refuses the whole change. Nothing is done outside
    /// the transaction: a new issue may be written twice, first as a rehearsal that is taken back
    /// (`App::write_creating`).
    fn write_issue(&self, _tx: &Tx, _project_id: Id, _issue_id: Id, _value: &serde_json::Value) -> ApiResult<Vec<ModuleChange>> {
        Err(ApiError::bad_request(format!("The \"{}\" module has nothing to set on an issue", self.meta().id)))
    }

    /// Whether the knowledge base space `space_id` mirrors a system this module sends the wiki's
    /// changes back to (two-way sync with Confluence), so that a mirrored page deleted there can
    /// also be moved to that system's trash. Other modules ask through `App::writes_back`.
    fn writes_back(&self, _connection: &Connection, _space_id: Id) -> ApiResult<bool> {
        Ok(false)
    }

    /// The module's section of "my work".
    fn dashboard(&self, _connection: &Connection, _viewer: &AuthUser) -> ApiResult<Option<serde_json::Value>> {
        Ok(None)
    }

    /// Tools this module offers to AI agents.
    fn tools(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    /// Runs one of this module's tools as `user`; none when the tool is not the module's.
    fn call_tool(&self, _app: &App, _user: &AuthUser, _name: &str, _arguments: &serde_json::Value) -> Option<ApiResult<serde_json::Value>> {
        None
    }

    /// The runners this module knows (`docs/runners.md`), each with the one kind of work
    /// the module gives out: the viewer's own, and other people's while they are connected.
    /// The core makes one list of what the modules say.
    fn runners(&self, _connection: &Connection, _viewer: &AuthUser, _now: DateTime<Utc>) -> ApiResult<Vec<Runner>> {
        Ok(Vec::new())
    }

    /// Keys a person stores for themselves and this module uses on their behalf, such as
    /// their own model key (`docs/runners.md` → Shared runners). The core keeps the values
    /// (`services::personal_keys`); a key two modules name is listed once.
    fn personal_keys(&self) -> Vec<PersonalKey> {
        Vec::new()
    }

    /// Set by a module that keeps projects in step with a system that gives out their keys.
    fn key_source(&self) -> Option<&dyn KeySource> {
        None
    }

    /// Background work; called once: when the application is up, or when the module is switched on
    /// after that. It asks itself whether the module is still on.
    fn start(&self, _app: &App) {}

    /// The process is asked to stop: the background work `start` began takes nothing new and
    /// returns within `within`, sooner when what it was doing is over.
    fn stop(&self, _app: &App, _within: std::time::Duration) {}

    /// Example data for a demo instance, written in `language`: the same data in each
    /// language, only the texts a person reads differ.
    fn seed_demo(&self, _app: &App, _language: DemoLanguage) -> ApiResult<()> {
        Ok(())
    }

    fn ai_models(&self) -> &dyn AiModels {
        &()
    }

    fn repositories(&self) -> &dyn Repositories {
        &()
    }

    fn search_fields(&self) -> &dyn SearchFields {
        &()
    }

    fn issue_presentation(&self) -> &dyn IssuePresentation {
        &()
    }

    fn scheduled_tasks(&self) -> &dyn ScheduledTasks {
        &()
    }
}
