//! The application: database, configuration, modules, and the two ways work gets done:
//! `run` (move a request onto the Rayon pool) and `write` (a transaction that emits events).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use hub_core::{Id, ModuleInfo};
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::config::Config;
use crate::db::{now_iso, query_one, Db};
use crate::error::{ApiError, ApiResult};
use crate::module::{IssueDraft, IssueTicket, KeySource, Module};
use crate::schema;
use crate::services::backups;

/// Who is doing something: a signed-in person, or a system acting under a label.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Actor {
    pub user_id: Option<Id>,
    pub label: Option<String>,
}

impl Actor {
    pub fn user(id: Id) -> Self {
        Self { user_id: Some(id), label: None }
    }

    pub fn system(label: impl Into<String>) -> Self {
        Self { user_id: None, label: Some(label.into()) }
    }

    /// A known person acting through another system, e.g. a commit author matched to a user.
    pub fn user_via(id: Id, label: impl Into<String>) -> Self {
        Self { user_id: Some(id), label: Some(label.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: Id,
    pub at: String,
    pub actor_id: Option<Id>,
    pub actor_label: Option<String>,
    pub kind: String,
    pub project_id: Option<Id>,
    pub issue_id: Option<Id>,
    pub payload: serde_json::Value,
    /// True for an event only the organization's owners may hear on the live stream. An event
    /// about a project needs no such mark: it reaches whoever can see the project.
    #[serde(skip)]
    pub owners_only: bool,
    /// The organization the event happened in; only that organization hears it.
    #[serde(skip)]
    pub org_id: Id,
}

/// A transaction in progress. Dereferences to the connection, and collects the events to
/// announce once it commits.
pub struct Tx<'a> {
    app: &'a App,
    connection: &'a Connection,
    pub actor: Actor,
    pub now: String,
    events: RefCell<Vec<Event>>,
    keys: RefCell<Keys>,
}

/// Where the numbers of new issues come from in projects whose keys another system gives out.
enum Keys {
    /// Nowhere: such an issue cannot be created in this transaction.
    Refused,
    /// The transaction is a rehearsal: the next free number stands in, and the issues made are
    /// remembered, each with its project.
    Rehearsed(Vec<(Id, Id)>),
    /// The tickets the other systems gave, in the order the rehearsal made its issues in, and the
    /// issues made with one of them.
    Given { waiting: VecDeque<(Id, IssueTicket)>, made: Vec<(Id, Id, IssueTicket)> },
}

/// The first number of an issue made here in a project whose other system goes on giving out
/// keys that only come here by reading it (`KeySource::numbers_elsewhere`, TEAM-85): KEY-100000,
/// then KEY-100001 and so on. It keeps them apart only while the other system's own numbers stay
/// below it: a project there that reaches it hands out these keys again.
pub const SEPARATE_RANGE: i64 = 100_000;

const CHANGED_MEANWHILE: &str = "What this was created from changed meanwhile; try again";

impl Deref for Tx<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection
    }
}

impl Tx<'_> {
    pub fn app(&self) -> &App {
        self.app
    }

    /// The number of a new issue, whose project would have `next` for it: another system's, for
    /// a project whose keys come from there.
    pub(crate) fn issue_number(&self, project_id: Id, next: i64) -> ApiResult<i64> {
        if self.app.key_source(self.connection, project_id)?.is_none() {
            // `next` follows the project's sequence, which counts the separate range too once an
            // issue took a number from it: the next one there, never one deleted before.
            return Ok(if self.app.numbers_elsewhere(self.connection, project_id)? { next.max(SEPARATE_RANGE) } else { next });
        }

        match &*self.keys.borrow() {
            Keys::Refused => Err(ApiError::conflict("The keys of this project come from another system; an issue cannot be created in it this way")),
            Keys::Rehearsed(_) => Ok(next),
            Keys::Given { waiting, .. } => match waiting.front() {
                Some((project, ticket)) if *project == project_id => Ok(ticket.number),
                _ => Err(ApiError::conflict(CHANGED_MEANWHILE)),
            },
        }
    }

    /// Notes that the issue `issue_number` was asked for is there.
    pub(crate) fn issue_made(&self, project_id: Id, issue_id: Id) -> ApiResult<()> {
        if self.app.key_source(self.connection, project_id)?.is_none() {
            return Ok(());
        }

        match &mut *self.keys.borrow_mut() {
            Keys::Refused => {}
            Keys::Rehearsed(made) => made.push((project_id, issue_id)),
            Keys::Given { waiting, made } => made.extend(waiting.pop_front().map(|(project, ticket)| (project, issue_id, ticket))),
        }

        Ok(())
    }

    /// An event in the organization of the project it is about. One about no project names its
    /// organization with `emit_in`.
    pub fn emit(&self, kind: &str, project_id: Option<Id>, issue_id: Option<Id>, payload: serde_json::Value) -> ApiResult<()> {
        self.announce(&self.actor, None, kind, project_id, issue_id, payload, false)
    }

    /// An event in `org_id`, about a project of it or about none (a space of no project, a
    /// project being deleted, the organization's settings).
    pub fn emit_in(&self, org_id: Id, kind: &str, project_id: Option<Id>, payload: serde_json::Value) -> ApiResult<()> {
        self.announce(&self.actor, Some(org_id), kind, project_id, None, payload, false)
    }

    /// An event about the administration of `org_id` (an import under way, say), which is
    /// about no project and is no business of anybody but its owners.
    pub fn emit_to_owners(&self, org_id: Id, kind: &str, payload: serde_json::Value) -> ApiResult<()> {
        self.emit_to_owners_as(&self.actor, org_id, kind, payload)
    }

    /// The same said to be done by `actor`, where the owners are not to hear that somebody else did it
    /// (what the person withdrew, though the administrator of the instance had it withdrawn).
    pub fn emit_to_owners_as(&self, actor: &Actor, org_id: Id, kind: &str, payload: serde_json::Value) -> ApiResult<()> {
        self.announce(actor, Some(org_id), kind, None, None, payload, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn announce(
        &self,
        actor: &Actor,
        org_id: Option<Id>,
        kind: &str,
        project_id: Option<Id>,
        issue_id: Option<Id>,
        payload: serde_json::Value,
        owners_only: bool,
    ) -> ApiResult<()> {
        let org_id: Option<Id> = match org_id {
            Some(org_id) => Some(org_id),
            None => query_one(self.connection, "SELECT org_id FROM project WHERE id = ?1", [project_id], |row| row.get(0))?,
        };
        let org_id = org_id.ok_or_else(|| ApiError::internal(format!("the event {kind} belongs to no organization")))?;

        self.connection.execute(
            "INSERT INTO event (at, actor_id, actor_label, kind, project_id, issue_id, payload, org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (&self.now, actor.user_id, &actor.label, kind, project_id, issue_id, payload.to_string(), org_id),
        )?;
        self.events.borrow_mut().push(Event {
            id: self.connection.last_insert_rowid(),
            at: self.now.clone(),
            actor_id: actor.user_id,
            actor_label: actor.label.clone(),
            kind: kind.to_string(),
            project_id,
            issue_id,
            payload,
            owners_only,
            org_id,
        });

        Ok(())
    }
}

pub struct AppInner {
    pub db: Db,
    pub config: Config,
    pub modules: Vec<Arc<dyn Module>>,
    enabled: RwLock<HashMap<String, bool>>,
    /// The modules whose background work has begun; none until `start_modules`.
    started: Mutex<Option<HashSet<&'static str>>>,
    stream: broadcast::Sender<Event>,
    /// Tries at joining an organization with a code, per account and per address.
    pub join_limits: crate::services::joining::JoinLimits,
    /// How many invitations and links to set a new password one organization, and one address,
    /// sends a day.
    pub invitation_limits: crate::services::invitations::InvitationLimits,
    /// How many accounts and organizations one address makes (TEAM-64).
    pub signup_limits: crate::services::signup::SignupLimits,
    /// Tries at signing in and registering, per account and per address.
    pub sign_in_limits: crate::auth::SignInLimits,
    /// What organizations' identity providers were asked lately (TEAM-220).
    pub sso: crate::services::sso::Lately,
}

#[derive(Clone)]
pub struct App(Arc<AppInner>);

impl Deref for App {
    type Target = AppInner;

    fn deref(&self) -> &AppInner {
        &self.0
    }
}

fn module_setting(id: &str) -> String {
    format!("module:{id}")
}

impl App {
    pub fn new(config: Config, modules: Vec<Arc<dyn Module>>) -> ApiResult<Self> {
        let db = Db::open(&config.database_path())?;
        let mut known = vec![("core", schema::MIGRATIONS.len())];
        known.extend(modules.iter().map(|module| (module.meta().id, module.migrations().len())));

        // Before the first migration of the core and of every module: they are one upgrade.
        backups::before_migrating(&config, &db, &known)?;
        db.migrate("core", schema::MIGRATIONS)?;

        let mut enabled = HashMap::new();

        for module in &modules {
            let meta = module.meta();
            db.migrate(meta.id, module.migrations())?;

            let stored = db.read(|connection| get_setting::<bool>(connection, &module_setting(meta.id)))?;
            enabled.insert(meta.id.to_string(), stored.unwrap_or(meta.default_enabled));
        }

        backups::migrated(&config);

        let (stream, _) = broadcast::channel(256);

        Ok(Self(Arc::new(AppInner { db, config, modules, enabled: RwLock::new(enabled), started: Default::default(), stream, join_limits: Default::default(), invitation_limits: Default::default(), sign_in_limits: Default::default(), signup_limits: Default::default(), sso: Default::default() })))
    }

    /// Runs request work off the async runtime, on one of Tokio's blocking threads. A panic
    /// becomes an error for this request only.
    ///
    /// Not on the Rayon pool: request work may wait for the writing connection, and a pool whose
    /// workers all wait for it can no longer do the parallel work (`rayon::join`, `par_iter`) of
    /// whoever holds it, so nothing goes on (2026-12-01). The work itself may use the pool.
    pub async fn run<T, F>(&self, work: F) -> ApiResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&App) -> ApiResult<T> + Send + 'static,
    {
        let app = self.clone();

        tokio::task::spawn_blocking(move || work(&app)).await.map_err(|_| ApiError::internal("the request handler panicked"))?
    }

    /// `run` for work that may wait for another system. The same since `run` stopped using the
    /// Rayon pool; the name says what the work does.
    pub async fn run_blocking<T, F>(&self, work: F) -> ApiResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&App) -> ApiResult<T> + Send + 'static,
    {
        self.run(work).await
    }

    pub fn read<T>(&self, work: impl FnOnce(&Connection) -> ApiResult<T>) -> ApiResult<T> {
        self.db.read(work)
    }

    /// One transaction on behalf of `actor`. Events emitted inside reach the modules and the
    /// live stream only after it has committed.
    pub fn write<T>(&self, actor: Actor, work: impl FnOnce(&Tx) -> ApiResult<T>) -> ApiResult<T> {
        self.write_at(actor, now_iso(), work)
    }

    /// `write` with the clock set to `now`; for imports and example data that happened earlier.
    pub fn write_at<T>(&self, actor: Actor, now: String, work: impl FnOnce(&Tx) -> ApiResult<T>) -> ApiResult<T> {
        let (result, events) = self.db.write(|transaction| {
            let tx = self.begin(transaction, actor, now, Keys::Refused);
            let result = work(&tx)?;

            Ok((result, tx.events.into_inner()))
        })?;

        self.dispatch(events);

        Ok(result)
    }

    /// `write` for work that may create issues. In a project whose keys another system gives
    /// out the work is run twice: first as a rehearsal that is taken back, to learn what issues
    /// it makes; then, once the other system has created them, for good and under the numbers
    /// it gave. So the work must do nothing outside its transaction, and may be refused between
    /// the two when what it reads has changed. Waits for the other system's answer: call it from
    /// a thread that may block (`run_blocking`).
    pub fn write_creating<T>(&self, actor: Actor, work: impl Fn(&Tx) -> ApiResult<T>) -> ApiResult<T> {
        let now = now_iso();
        // Without a project that another system gives the keys of there is nothing to rehearse.
        let managed = self.read(|connection| {
            let projects = crate::db::query_all(connection, "SELECT id FROM project", [], |row| row.get::<_, Id>(0))?;

            projects.into_iter().try_fold(false, |found, id| Ok(found || self.key_source(connection, id)?.is_some()))
        })?;

        if !managed {
            return self.write_at(actor, now, work);
        }

        let drafts = self.db.rehearse(|transaction| {
            let tx = self.begin(transaction, actor.clone(), now.clone(), Keys::Rehearsed(Vec::new()));
            work(&tx)?;

            let made = match tx.keys.replace(Keys::Refused) {
                Keys::Rehearsed(made) => made,
                _ => Vec::new(),
            };

            made.into_iter().map(|(project_id, issue_id)| self.draft(transaction, project_id, issue_id)).collect::<ApiResult<Vec<_>>>()
        })?;
        let tickets = self.tickets(&actor, &drafts)?;
        let outcome = self.db.write(|transaction| {
            let waiting = tickets.iter().cloned().collect();
            let tx = self.begin(transaction, actor, now, Keys::Given { waiting, made: Vec::new() });
            let result = work(&tx)?;

            let Keys::Given { waiting, made } = tx.keys.replace(Keys::Refused) else {
                return Err(ApiError::internal("the numbers of the new issues were lost"));
            };

            if !waiting.is_empty() || made.len() != drafts.len() {
                return Err(ApiError::conflict(CHANGED_MEANWHILE));
            }

            for ((project_id, issue_id, ticket), draft) in made.iter().zip(&drafts) {
                if self.draft(transaction, *project_id, *issue_id)? != *draft {
                    return Err(ApiError::conflict(CHANGED_MEANWHILE));
                }

                let source = self.key_source(transaction, *project_id)?.ok_or_else(|| ApiError::conflict(CHANGED_MEANWHILE))?;
                source.settle(&tx, *issue_id, ticket)?;
            }

            Ok((result, tx.events.into_inner()))
        });

        match outcome {
            Ok((result, events)) => {
                self.dispatch(events);

                Ok(result)
            }
            Err(error) => Err(self.abandon(&tickets, error)),
        }
    }

    fn begin<'a>(&'a self, connection: &'a Connection, actor: Actor, now: String, keys: Keys) -> Tx<'a> {
        Tx { app: self, connection, actor, now, events: RefCell::new(Vec::new()), keys: RefCell::new(keys) }
    }

    /// Whether another system gives out keys of the project's issues that only come here by
    /// reading it: every module is asked, also one switched off for the instance or the project.
    fn numbers_elsewhere(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        for module in &self.modules {
            if let Some(source) = module.key_source() {
                if source.numbers_elsewhere(connection, project_id)? {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// The module whose system gives out the keys of the project, if any does.
    fn key_source(&self, connection: &Connection, project_id: Id) -> ApiResult<Option<&dyn KeySource>> {
        for module in self.enabled_modules() {
            let Some(source) = module.key_source() else { continue };

            if source.gives_keys(connection, project_id)?
                && !crate::services::project_modules::disabled_modules(connection, project_id)?.iter().any(|id| id == module.meta().id)
            {
                return Ok(Some(source));
            }
        }

        Ok(None)
    }

    fn draft(&self, connection: &Connection, project_id: Id, issue_id: Id) -> ApiResult<IssueDraft> {
        let source = self.key_source(connection, project_id)?.ok_or_else(|| ApiError::conflict(CHANGED_MEANWHILE))?;

        Ok(IssueDraft { project_id, body: source.draft(connection, issue_id)? })
    }

    /// A ticket for each draft, in order. Drafts of one project go to its system together; when
    /// one is refused, the others are abandoned.
    fn tickets(&self, actor: &Actor, drafts: &[IssueDraft]) -> ApiResult<Vec<(Id, IssueTicket)>> {
        let mut tickets: Vec<(Id, IssueTicket)> = Vec::with_capacity(drafts.len());

        for group in drafts.chunk_by(|left, right| left.project_id == right.project_id) {
            let project_id = group[0].project_id;
            let given = self
                .read(|connection| self.key_source(connection, project_id))
                .and_then(|source| source.ok_or_else(|| ApiError::conflict(CHANGED_MEANWHILE))?.create(self, actor, group))
                .and_then(
                    |given| if given.len() == group.len() { Ok(given) } else { Err(ApiError::internal("a new issue was left without a number")) },
                );

            match given {
                Ok(given) => tickets.extend(given.into_iter().map(|ticket| (project_id, ticket))),
                Err(error) => return Err(self.abandon(&tickets, error)),
            }
        }

        Ok(tickets)
    }

    fn abandon(&self, tickets: &[(Id, IssueTicket)], mut error: ApiError) -> ApiError {
        for group in tickets.chunk_by(|left, right| left.0 == right.0) {
            let given: Vec<IssueTicket> = group.iter().map(|(_, ticket)| ticket.clone()).collect();

            match self.read(|connection| self.key_source(connection, group[0].0)) {
                Ok(Some(source)) => error = source.abandon(self, &given, error),
                Ok(None) => {}
                Err(error) => tracing::error!("an issue that was not created could not be given back: {}", error.message),
            }
        }

        error
    }

    fn dispatch(&self, events: Vec<Event>) {
        for event in events {
            // A module hears nothing about a project that has switched it off.
            let off = event
                .project_id
                .and_then(|project_id| self.read(|connection| crate::services::project_modules::disabled_modules(connection, project_id)).ok())
                .unwrap_or_default();

            for module in self.enabled_modules().filter(|module| !off.iter().any(|id| id == module.meta().id)) {
                let handled = std::panic::catch_unwind(AssertUnwindSafe(|| module.on_event(self, &event)));

                if handled.is_err() {
                    tracing::error!(module = module.meta().id, kind = event.kind, "module panicked on an event");
                }
            }

            let _ = self.stream.send(event);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.stream.subscribe()
    }

    pub fn module_enabled(&self, id: &str) -> bool {
        self.enabled.read().map(|enabled| enabled.get(id).copied().unwrap_or(false)).unwrap_or(false)
    }

    pub fn enabled_modules(&self) -> impl Iterator<Item = &Arc<dyn Module>> {
        self.modules.iter().filter(|module| self.module_enabled(module.meta().id))
    }

    /// The code repositories the modules switched on for the project connect to it, the main
    /// one first.
    pub fn project_repositories(&self, connection: &Connection, project_id: Id) -> ApiResult<Vec<crate::module::ProjectRepository>> {
        let disabled = crate::services::project_modules::disabled_modules(connection, project_id)?;
        let mut repositories: Vec<crate::module::ProjectRepository> = Vec::new();

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            for repository in module.project_repositories(connection, project_id)? {
                if !repositories.iter().any(|known| known.full_name.eq_ignore_ascii_case(&repository.full_name)) {
                    repositories.push(repository);
                }
            }
        }

        Ok(repositories)
    }

    /// A token for one repository connected to the project, from the first module switched on
    /// for it that can give one (`Module::repository_token`); `None` when none can.
    pub fn repository_token(&self, project_id: Id, repo: &str) -> ApiResult<Option<crate::module::RepositoryToken>> {
        let disabled = self.read(|connection| crate::services::project_modules::disabled_modules(connection, project_id))?;

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if let Some(token) = module.repository_token(self, project_id, repo) {
                return token.map(Some);
            }
        }

        Ok(None)
    }

    /// Whether a module switched on for the project could give a token for `repo` there
    /// (`Module::repository_reachable`), so that a runner without a person's own git access can
    /// clone it: false when none could, as `repository_token` then gives none. Never asks the
    /// code host.
    pub fn repository_reachable(&self, connection: &Connection, project_id: Id, repo: &str) -> ApiResult<bool> {
        let disabled = crate::services::project_modules::disabled_modules(connection, project_id)?;

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if module.repository_reachable(connection, project_id, repo).transpose()? == Some(true) {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Where the project's repositories are cloned from, from the first module switched on for
    /// it that says (`Module::git_base`); `None` when none does.
    pub fn git_base(&self, project_id: Id) -> ApiResult<Option<String>> {
        let disabled = self.read(|connection| crate::services::project_modules::disabled_modules(connection, project_id))?;

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if let Some(base) = module.git_base(self, project_id) {
                return base.map(Some);
            }
        }

        Ok(None)
    }

    /// The modules switched on for the instance and not switched off for organization `org_id` by
    /// the instance's administrator (`services::limits::modules_off`).
    pub fn modules_on_in(&self, connection: &Connection, org_id: Id) -> ApiResult<Vec<&Arc<dyn Module>>> {
        let off = crate::services::limits::modules_off(connection, org_id)?;

        Ok(self.enabled_modules().filter(|module| !off.iter().any(|id| id == module.meta().id)).collect())
    }

    /// The providers of AI models the first module switched on that keeps the AI asks
    /// (`Module::ai_providers`); empty when none does.
    pub fn ai_providers(&self) -> Vec<hub_core::AiProviderInfo> {
        self.enabled_modules().map(|module| module.ai_providers()).find(|providers| !providers.is_empty()).unwrap_or_default()
    }

    /// Organization `org_id`'s AI without its keys, for the instance's administrator, from the
    /// first module switched on that keeps it (`Module::org_ai_view`); `None` when none does.
    pub fn org_ai_view(&self, connection: &Connection, org_id: Id) -> ApiResult<Option<hub_core::OrgAiView>> {
        for module in self.enabled_modules() {
            if let Some(view) = module.org_ai_view(self, connection, org_id) {
                return view.map(Some);
            }
        }

        Ok(None)
    }

    /// The AI model the organization set up, with its key, from the first module switched on that
    /// keeps it (`Module::org_model`); `None` when none does, or when that module is switched off
    /// for the organization.
    pub fn org_model(&self, connection: &Connection, org_id: Id) -> ApiResult<Option<crate::module::OrgModel>> {
        for module in self.modules_on_in(connection, org_id)? {
            if let Some(model) = module.org_model(self, connection, org_id) {
                return model.map(Some);
            }
        }

        Ok(None)
    }

    /// The AI model the organization set up for `activity` (TEAM-12), with its key, from the first
    /// module switched on that keeps it (`Module::org_model_for`); `None` when none does, or when
    /// that module is switched off for the organization.
    pub fn org_model_for(&self, connection: &Connection, org_id: Id, activity: &str) -> ApiResult<Option<crate::module::OrgModel>> {
        for module in self.modules_on_in(connection, org_id)? {
            if let Some(model) = module.org_model_for(self, connection, org_id, activity) {
                return model.map(Some);
            }
        }

        Ok(None)
    }

    /// What a model costs organization `org_id`, from the first module that knows (`Module::model_prices`).
    pub fn model_prices(&self, connection: &Connection, org_id: Id, provider: &str, model: &str) -> ApiResult<Option<crate::module::ModelPrices>> {
        for module in &self.modules {
            if let Some(prices) = module.model_prices(self, connection, org_id, provider, model)? {
                return Ok(Some(prices));
            }
        }

        Ok(None)
    }

    /// What every module's work spent of the organization's model key since `since`
    /// (`Module::model_spend`). Switched-off modules count too: what they spent is spent.
    pub fn model_spend(&self, connection: &Connection, org_id: Id, since: &str) -> ApiResult<f64> {
        let mut spent = 0.0;

        for module in &self.modules {
            spent += module.model_spend(connection, org_id, since)?;
        }

        Ok(spent)
    }

    /// The address commits made for person `user_id` carry, from the first module switched on that has
    /// an account of theirs linked (`Module::commit_email`); `None` when none has.
    pub fn commit_email(&self, connection: &Connection, user_id: Id) -> ApiResult<Option<String>> {
        for module in self.enabled_modules() {
            if let Some(email) = module.commit_email(connection, user_id)? {
                return Ok(Some(email));
            }
        }

        Ok(None)
    }

    /// A person's own token for the code host, from the first module switched on that has an
    /// account of theirs linked (`Module::user_token`); `None` when none has. `None` too while the
    /// person's account here is suspended: what a colleague or a runner still finishes of their work
    /// is not done there in their name.
    pub fn user_token(&self, user_id: Id) -> ApiResult<Option<crate::module::UserToken>> {
        if self.read(|connection| crate::services::accounts::is_suspended(connection, user_id))? {
            return Ok(None);
        }

        for module in self.enabled_modules() {
            match module.user_token(self, user_id) {
                Some(Ok(Some(token))) => return Ok(Some(token)),
                Some(Err(error)) => return Err(error),
                _ => {}
            }
        }

        Ok(None)
    }

    /// The person who requested a run, when that is `caller`, they hold it on a runner of their
    /// own, and it is for issue `issue_id` (`Module::run_requester`); `None` otherwise.
    pub fn run_requester(&self, caller: &crate::auth::AuthUser, run_id: Id, issue_id: Id) -> ApiResult<Option<crate::module::RunRequester>> {
        for module in self.enabled_modules() {
            if let Some(requester) = module.run_requester(self, caller, run_id, issue_id) {
                return requester;
            }
        }

        Ok(None)
    }

    /// Whether `caller`, a runner with a credential of its own, carries out a run that is for issue
    /// `issue_id` and works on `repo` (`Module::holds_run`).
    pub fn holds_run(&self, caller: &crate::auth::AuthUser, run_id: Id, issue_id: Id, repo: &str) -> ApiResult<bool> {
        self.enabled_modules().find_map(|module| module.holds_run(self, caller, run_id, issue_id, repo)).unwrap_or(Ok(false))
    }

    /// The branches of one repository connected to the project, from the first module switched
    /// on for it that can list them (`Module::repository_branches`); `None` when none can.
    pub fn repository_branches(&self, project_id: Id, repo: &str) -> ApiResult<Option<crate::module::RepositoryBranches>> {
        let disabled = self.read(|connection| crate::services::project_modules::disabled_modules(connection, project_id))?;

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if let Some(branches) = module.repository_branches(self, project_id, repo) {
                return branches.map(Some);
            }
        }

        Ok(None)
    }

    /// Read selected text at one commit. No database lock is held during host calls.
    pub fn repository_snapshot(
        &self, user: &crate::auth::AuthUser, project_id: Id, repo: &str, branch: &str, paths: &[String],
    ) -> ApiResult<Option<crate::module::RepositorySnapshot>> {
        self.read_repository(user, project_id, |module| module.repository_snapshot(self, user, project_id, repo, branch, paths))
    }

    /// The commit and bounded candidate paths available to the same reader as a snapshot.
    pub fn repository_source_paths(
        &self, user: &crate::auth::AuthUser, project_id: Id, repo: &str, branch: &str,
    ) -> ApiResult<Option<(String, Vec<String>)>> {
        self.read_repository(user, project_id, |module| module.repository_source_paths(self, user, project_id, repo, branch))
    }

    fn read_repository<T>(
        &self, user: &crate::auth::AuthUser, project_id: Id, read: impl Fn(&dyn Module) -> ApiResult<Option<T>>,
    ) -> ApiResult<Option<T>> {
        let disabled = self.read(|connection| {
            crate::access::project_access_by_id(connection, user, project_id)?;
            crate::services::project_modules::disabled_modules(connection, project_id)
        })?;
        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if let Some(snapshot) = read(module.as_ref())? {
                return Ok(Some(snapshot));
            }
        }
        Ok(None)
    }

    /// Commits files on a new branch of one repository connected to the project and opens a pull
    /// request of it, through the first module switched on for it that can
    /// (`Module::open_files_pull_request`); `None` when none can.
    pub fn open_files_pull_request(&self, project_id: Id, request: &crate::module::FilesPullRequest) -> ApiResult<Option<crate::module::OpenedFilesPullRequest>> {
        let disabled = self.read(|connection| crate::services::project_modules::disabled_modules(connection, project_id))?;

        for module in self.enabled_modules().filter(|module| !disabled.iter().any(|id| id == module.meta().id)) {
            if let Some(opened) = module.open_files_pull_request(self, project_id, request) {
                return opened.map(Some);
            }
        }

        Ok(None)
    }

    /// Whether a module switched on sends the changes made to the knowledge base space
    /// `space_id` back to the system it mirrors (`Module::writes_back`).
    pub fn writes_back(&self, connection: &Connection, space_id: Id) -> ApiResult<bool> {
        for module in self.enabled_modules() {
            if module.writes_back(connection, space_id)? {
                return Ok(true);
            }
        }

        Ok(false)
    }

    pub fn module_infos(&self) -> Vec<ModuleInfo> {
        self.modules
            .iter()
            .map(|module| {
                let meta = module.meta();

                ModuleInfo {
                    id: meta.id.to_string(),
                    name: meta.name.to_string(),
                    description: meta.description.to_string(),
                    version: meta.version.to_string(),
                    enabled: self.module_enabled(meta.id),
                    depends_on: meta.depends_on.iter().map(|id| id.to_string()).collect(),
                    off_in_org: false,
                }
            })
            .collect()
    }

    /// Every module as the people of organization `org_id` have it: `off_in_org` for one the
    /// instance's administrator switched off for it.
    pub fn module_infos_in(&self, connection: &Connection, org_id: Id) -> ApiResult<Vec<ModuleInfo>> {
        let off = crate::services::limits::modules_off(connection, org_id)?;

        Ok(self.module_infos().into_iter().map(|info| ModuleInfo { off_in_org: off.contains(&info.id), ..info }).collect())
    }

    /// Switches a module on or off, on behalf of `actor` (the instance's administrator). A module
    /// cannot run without the ones it depends on, and one that others depend on cannot be
    /// switched off under them.
    ///
    /// The switch is every organization's at once, so each one's audit log says so, in the same
    /// transaction. An organization the administrator is none of the people of reads that the
    /// administrator of the instance did it, not which account.
    pub fn set_module_enabled(&self, actor: &Actor, id: &str, enabled: bool) -> ApiResult<()> {
        let module = self.modules.iter().find(|module| module.meta().id == id).ok_or_else(|| ApiError::not_found("Module"))?;

        if enabled {
            if let Some(missing) = module.meta().depends_on.iter().find(|dependency| !self.module_enabled(dependency)) {
                return Err(ApiError::conflict(format!("Enable the \"{missing}\" module first")));
            }
        } else if let Some(dependant) = self.enabled_modules().find(|other| other.meta().depends_on.contains(&id)) {
            return Err(ApiError::conflict(format!("The \"{}\" module depends on this one", dependant.meta().id)));
        }

        self.db.write(|tx| {
            // From the transaction, not the map, which a write committed just before has not yet updated.
            let was = get_setting::<bool>(tx, &module_setting(id))?.unwrap_or(module.meta().default_enabled);
            set_setting(tx, &module_setting(id), &enabled)?;

            if was == enabled {
                return Ok(());
            }

            let orgs = crate::db::query_all(tx, "SELECT id FROM organization ORDER BY id", [], |row| row.get::<_, Id>(0))?;

            for org_id in orgs {
                let shown = crate::services::audit::as_operator(tx, actor, org_id)?;
                let target = crate::services::audit::Target::new("module", None, id);

                crate::services::audit::record(tx, &shown, org_id, hub_core::AuditKind::ModuleSwitched, target, serde_json::json!({ "enabled": enabled }))?;
            }

            Ok(())
        })?;

        if let Ok(mut map) = self.enabled.write() {
            map.insert(id.to_string(), enabled);
        }

        if enabled {
            self.start_module(module);
        }

        Ok(())
    }

    /// Begins the background work of the modules that are switched on. One switched on later begins
    /// its own then (`set_module_enabled`).
    pub fn start_modules(&self) {
        self.started.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default();

        for module in self.enabled_modules() {
            self.start_module(module);
        }
    }

    /// Begins the background work of a module, once in the life of the process: its work asks itself
    /// whether the module is still on.
    fn start_module(&self, module: &Arc<dyn Module>) {
        let first = self.started.lock().unwrap_or_else(PoisonError::into_inner).as_mut().is_some_and(|started| started.insert(module.meta().id));

        if first {
            module.start(self);
        }
    }

    /// The process is asked to stop: the background work of every module takes nothing new and
    /// waits at most `within` for what it is doing. A module switched off since the start is
    /// asked too, since its work may still be in progress.
    pub fn stop_modules(&self, within: std::time::Duration) {
        for module in &self.modules {
            module.stop(self, within);
        }
    }

    /// Whether both are the same application, not merely alike: background work started for one
    /// is found again by it.
    pub fn same(&self, other: &App) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The core's own background work, next to the modules': the schedule's check, once a
    /// minute, on the real clock.
    pub fn start_schedule(&self) {
        crate::services::schedule::Ticker::new(self, chrono::Utc::now).start();
    }

    /// The queue of mail about issues, sent on a thread of its own.
    pub fn start_mail(&self) {
        crate::services::outbox::Postman::new(self, chrono::Utc::now).start();
    }

    /// The cleanup of old notifications, deliveries, agent transcripts and test recordings
    /// (`services::retention`), on a thread of its own, on the real clock.
    pub fn start_retention(&self) {
        crate::services::retention::Janitor::new(self, chrono::Utc::now).start();
    }

    /// Archives of organizations that were being made when the server last stopped never finish:
    /// they are marked failed, and what they wrote goes (`services::exports::recover`). Only the
    /// server calls this, as it starts: a command run beside it must not fail one being made.
    pub fn start_exports(&self) {
        if let Err(error) = crate::services::exports::recover(self) {
            tracing::warn!("exports: {}", error.message);
        }
    }
}

pub fn get_setting<T: DeserializeOwned>(connection: &Connection, key: &str) -> ApiResult<Option<T>> {
    let text: Option<String> = query_one(connection, "SELECT value FROM setting WHERE key = ?1", [key], |row| row.get(0))?;

    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

pub fn set_setting<T: Serialize>(connection: &Connection, key: &str, value: &T) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
        (key, serde_json::to_string(value)?),
    )?;

    Ok(())
}

/// A setting of one organization (TEAM-55): what each organization sets for itself, such as its AI,
/// Jira and Confluence connections and its schedule.
pub fn get_org_setting<T: DeserializeOwned>(connection: &Connection, org_id: Id, key: &str) -> ApiResult<Option<T>> {
    let text: Option<String> =
        query_one(connection, "SELECT value FROM org_setting WHERE org_id = ?1 AND key = ?2", (org_id, key), |row| row.get(0))?;

    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

pub fn set_org_setting<T: Serialize>(connection: &Connection, org_id: Id, key: &str, value: &T) -> ApiResult<()> {
    connection.execute(
        "INSERT INTO org_setting (org_id, key, value) VALUES (?1, ?2, ?3) ON CONFLICT (org_id, key) DO UPDATE SET value = ?3",
        (org_id, key, serde_json::to_string(value)?),
    )?;

    Ok(())
}

pub fn clear_org_setting(connection: &Connection, org_id: Id, key: &str) -> ApiResult<()> {
    connection.execute("DELETE FROM org_setting WHERE org_id = ?1 AND key = ?2", (org_id, key))?;

    Ok(())
}
