#![allow(dead_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::{Extension, Router};
use http_body_util::BodyExt;
use hub_app::auth::ModuleScope;
use hub_app::services::issues::{create_issue, update_issue};
use hub_app::services::projects::{create_project, set_member, NewProject};
use hub_app::services::search::search;
use hub_app::services::users::{create_token, create_token_let_in, create_user, NewUser};
use hub_app::{
    access, Actor, ApiError, ApiResult, App, AuthUser, Config, FilesPullRequest, Module, ModuleMeta, OpenedFilesPullRequest, ProjectRepository,
    RepositoryBranch, RepositoryBranches, RepositoryToken, UserToken,
};
use hub_app::db::{query_all, query_one};
use hub_core::{Id, IssuePatch, NewIssue, ProjectRole, Role};
use hub_mod_e2e::E2eModule;
use rusqlite::Connection;
use serde_json::Value;
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Plays the part of the GitHub module: everybody has linked their GitHub account
/// (`ghu_{user id}`) but the people in `unlinked`, the App reaches every repository of `acme`
/// connected to a project (`connect_repo`) and gives a token for it there (`ghs_{repo}`), as the
/// GitHub module gives one only for a repository connected to the project (TEAM-103), lists the
/// branches of `acme/shop`, and opens pull requests of files in the
/// repositories of `acme` (`opened` keeps each request), unless `refusal` says why not. While
/// `hold` is set, opening one waits until it is released (`release`), as a slow GitHub would;
/// `asked` counts the pull requests asked for.
#[derive(Default)]
pub struct CodeHost {
    pub unlinked: Mutex<Vec<Id>>,
    pub opened: Mutex<Vec<(Id, FilesPullRequest)>>,
    pub refusal: Mutex<Option<String>>,
    pub held: Mutex<bool>,
    pub released: Condvar,
    pub asked: AtomicU32,
}

impl CodeHost {
    /// Opening a pull request waits from now on, until `release`.
    pub fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    pub fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.released.notify_all();
    }
}

impl Module for CodeHost {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "code-host", name: "Code host", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    /// The repositories connected to each project, as the GitHub module's `gh_repo`: a repository
    /// belongs to one project.
    fn migrations(&self) -> &'static [&'static str] {
        &["CREATE TABLE code_host_repo (project_id INTEGER NOT NULL, full_name TEXT NOT NULL COLLATE NOCASE UNIQUE)"]
    }

    fn repositories(&self) -> &dyn hub_app::module::Repositories {
        self
    }
}

impl hub_app::module::Repositories for CodeHost {
    /// The project's connected repositories (`connect_repo`), the first connected first, each with
    /// `main` as its default branch.
    fn project_repositories(&self, connection: &Connection, project_id: Id) -> ApiResult<Vec<ProjectRepository>> {
        query_all(connection, "SELECT full_name FROM code_host_repo WHERE project_id = ?1 ORDER BY rowid", [project_id], |row| {
            Ok(ProjectRepository { full_name: row.get(0)?, default_branch: "main".to_string(), git_base: None })
        })
    }

    fn repository_token(&self, app: &App, project_id: Id, repo: &str) -> Option<ApiResult<RepositoryToken>> {
        match app.read(|connection| reached(connection, project_id, repo)) {
            Ok(true) => Some(Ok(RepositoryToken { token: format!("ghs_{repo}"), expires_at: "2030-01-01T01:00:00Z".to_string() })),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        }
    }

    /// What `repository_token` gives a token for, as the GitHub module tells it from its stored
    /// installations (TEAM-96): a repository of `acme` connected to the project, in any case, as
    /// GitHub's names are (TEAM-103: being reached by the App alone is not enough).
    fn repository_reachable(&self, connection: &Connection, project_id: Id, repo: &str) -> Option<ApiResult<bool>> {
        Some(reached(connection, project_id, repo))
    }

    fn user_token(&self, _app: &App, user_id: Id) -> Option<ApiResult<Option<UserToken>>> {
        let linked = !self.unlinked.lock().unwrap().contains(&user_id);

        Some(Ok(linked.then(|| UserToken {
            token: format!("ghu_{user_id}"),
            expires_at: Some("2030-01-01T08:00:00Z".to_string()),
            login: format!("person-{user_id}"),
        })))
    }

    fn repository_branches(&self, _app: &App, _project_id: Id, repo: &str) -> Option<ApiResult<RepositoryBranches>> {
        (repo == "acme/shop").then(|| {
            let branch = |name: &str| RepositoryBranch { name: name.to_string(), sha: format!("sha-of-{name}") };
            let mut branches: Vec<RepositoryBranch> = (0..100).map(|n| branch(&format!("feature/{n:03}"))).collect();
            branches.extend([branch("main"), branch("fix/a")]);

            Ok(RepositoryBranches { default_branch: Some("main".to_string()), branches, truncated: false })
        })
    }

    fn open_files_pull_request(&self, _app: &App, project_id: Id, request: &FilesPullRequest) -> Option<ApiResult<OpenedFilesPullRequest>> {
        if !request.repo.starts_with("acme/") {
            return None;
        }

        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut held = self.held.lock().unwrap();

        while *held {
            held = self.released.wait(held).unwrap();
        }

        drop(held);

        if let Some(refusal) = self.refusal.lock().unwrap().clone() {
            return Some(Err(ApiError::upstream(refusal)));
        }

        let mut opened = self.opened.lock().unwrap();
        opened.push((project_id, request.clone()));
        let number = 100 + opened.len() as i64;
        let as_user = request.as_user.is_some_and(|user_id| !self.unlinked.lock().unwrap().contains(&user_id));

        Some(Ok(OpenedFilesPullRequest { number, url: format!("https://github.com/{}/pull/{number}", request.repo), branch: request.branch.clone(), as_user }))
    }
}

/// Whether the stand-in GitHub App reaches `repo` in the project: a repository of `acme`,
/// connected to the project (`connect_repo`).
fn reached(connection: &Connection, project_id: Id, repo: &str) -> ApiResult<bool> {
    if !repo.to_ascii_lowercase().starts_with("acme/") {
        return Ok(false);
    }

    let connected: Option<i64> = query_one(connection, "SELECT 1 FROM code_host_repo WHERE project_id = ?1 AND full_name = ?2", (project_id, repo), |row| row.get(0))?;

    Ok(connected.is_some())
}

/// Connects `full_name` to project `key` in the stand-in code host (`CodeHost`), as the project's
/// GitHub settings do: the App then reaches it there when it is a repository of `acme`. As there,
/// a repository already connected, to this project or another, is not connected again: it panics.
pub fn connect_repo(app: &App, key: &str, full_name: &str) {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO code_host_repo (project_id, full_name) SELECT id, ?2 FROM project WHERE key = ?1",
                (key, full_name),
            )?;
            Ok(())
        })
        .expect("a connected repository");
}

/// The application with this module and a stand-in code host (`CodeHost`).
pub fn test_app() -> App {
    test_app_with(Arc::new(CodeHost::default()))
}

/// The same with the code host given, to change it while the test runs.
pub fn test_app_with(host: Arc<CodeHost>) -> App {
    application(vec![Arc::new(E2eModule) as Arc<dyn Module>, host])
}

/// The same with another module beside them.
pub fn test_app_also(module: Arc<dyn Module>) -> App {
    application(vec![Arc::new(E2eModule) as Arc<dyn Module>, Arc::new(CodeHost::default()), module])
}

/// This module alone: no module connects repositories or gives git access.
pub fn bare_app() -> App {
    application(vec![Arc::new(E2eModule) as Arc<dyn Module>])
}

fn application(modules: Vec<Arc<dyn Module>>) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-e2e-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    // With single sign-on on, for the tests with a confined token.
    App::new(Config { sso: true, ..Config::for_tests(directory) }, modules).expect("the test application starts")
}

/// The module's routes as the server mounts them: each request is marked as the module's, so
/// a project that has switched the module off is not there for it.
pub fn router(app: &App) -> Router {
    let routes = E2eModule.routes().expect("the module has routes").layer(Extension(ModuleScope("e2e")));

    Router::new().nest("/api/m/e2e", routes).with_state(app.clone())
}

/// Switches the module off (or on again) in one project, as its administrator does.
pub fn switch_module(app: &App, owner: &Client, key: &str, enabled: bool) {
    app.write(owner.user.actor(), |tx| {
        hub_app::services::project_modules::set_project_module(tx, &access::project_access(tx, &owner.user, key)?, "e2e", enabled)
    })
    .expect("a module switch");
}

/// Somebody (or a CI job) signed in with an API token.
#[derive(Clone)]
pub struct Client {
    pub router: Router,
    pub bearer: Option<String>,
    pub user: AuthUser,
}

pub fn person(app: &App, name: &str, role: Role) -> Client {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    let new = NewUser { name: name.to_string(), email: email.clone(), password: None, role: Some(role) };
    let user = app.write(Actor::default(), |tx| create_user(tx, hub_app::services::orgs::FIRST_ORG, if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, &new)).expect("a user");
    let token = app.db.write(|tx| create_token(tx, user.id, hub_app::services::orgs::FIRST_ORG, "ci")).expect("a token");

    Client {
        router: router(app),
        bearer: Some(token),
        user: AuthUser { id: user.id, name: user.name, email, role, org: hub_app::services::orgs::FIRST_ORG, org_role: if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, via_token: true, confined: false, runner: None, through: Vec::new() },
    }
}

/// `who` signed in through the identity provider of organization 1 (TEAM-220): their identity there, and an
/// API token made in such a session, confined as it is.
pub fn let_in(app: &App, who: &Client) -> Client {
    let sql = "INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (1, ?1, 'https://login.example', 'subject-' || ?1, '2026-01-01')";
    let token = app
        .db
        .write(|tx| {
            tx.execute(sql, [who.user.id])?;
            create_token_let_in(tx, who.user.id, hub_app::services::orgs::FIRST_ORG, "let in", true)
        })
        .expect("a confined token");

    Client { bearer: Some(token), user: AuthUser { confined: true, ..who.user.clone() }, ..who.clone() }
}

/// The identity provider of organization 1 is removed, or another put in its place.
pub fn provider_gone(app: &App) {
    app.db.write(|tx| hub_app::services::sso::end_what_it_let_in(tx, hub_app::services::orgs::FIRST_ORG, None)).expect("the provider's end");
}

/// Somebody in organization `org`, which must exist, signed in with an API token for it.
pub fn person_in(app: &App, org: Id, name: &str, role: Role) -> Client {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    let org_role = if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member };
    let new = NewUser { name: name.to_string(), email: email.clone(), password: None, role: Some(role) };
    let user = app.write(Actor::default(), |tx| create_user(tx, org, org_role, &new)).expect("a user");
    let token = app.db.write(|tx| create_token(tx, user.id, org, "ci")).expect("a token");

    Client {
        router: router(app),
        bearer: Some(token),
        user: AuthUser { id: user.id, name: user.name, email, role, org, org_role, via_token: true, confined: false, runner: None, through: Vec::new() },
    }
}

pub fn project(app: &App, owner: &Client, key: &str, is_private: bool) -> Id {
    let new =
        NewProject { key: key.to_string(), name: format!("Project {key}"), description: String::new(), board_mode: None, is_private, lead_id: None, template: None, language: None };

    app.write(owner.user.actor(), |tx| create_project(tx, &owner.user, &new)).expect("a project").summary.id
}

/// Gives project `key` a listing of the tests of the repository its settings name, made by a list
/// job of that repository: its explorations and `scenarios` jobs then go to any runner that
/// explores. Without such a sign of a suite they go only to a runner that makes a suite of its own
/// (TEAM-24, `jobs::known_suite`).
pub fn with_suite(app: &App, key: &str) {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind)
                 SELECT p.id, 'failed', s.repo, 'main', 'on', 'on', 1, '2026-12-01T00:00:00.000Z', 'list' FROM project p JOIN e2e_settings s ON s.project_id = p.id WHERE p.key = ?1",
                [key],
            )?;
            Ok(tx.execute(
                "INSERT INTO e2e_catalog (project_id, commit_sha, directory, git_ref, job_id, tests, listed_at)
                 SELECT id, 'feedfacefeedfacefeedfacefeedfacefeedface', '', 'main', ?2, '[]', '2026-12-01T00:00:00.000Z' FROM project WHERE key = ?1",
                rusqlite::params![key, tx.last_insert_rowid()],
            )?)
        })
        .unwrap();
}

pub fn member(app: &App, owner: &Client, key: &str, who: &Client, role: ProjectRole) {
    app.write(owner.user.actor(), |tx| set_member(tx, &access::project_access(tx, &owner.user, key)?, who.user.id, Some(role)))
        .expect("a membership");
}

/// Creates an issue assigned to `who` and returns its key.
pub fn issue(app: &App, who: &Client, project_key: &str, summary: &str) -> String {
    let fields = IssuePatch { summary: Some(summary.to_string()), assignee_id: Some(Some(who.user.id)), ..Default::default() };
    let new = NewIssue { project_key: project_key.to_string(), fields };

    app.write(Actor::user(who.user.id), |tx| {
        let id = create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new)?;

        Ok(tx.query_row("SELECT key FROM issue WHERE id = ?1", [id], |row| row.get(0))?)
    })
    .expect("an issue")
}

/// Moves an issue to the status called `status`.
pub fn transition(app: &App, who: &Client, key: &str, status: &str) {
    app.write(Actor::user(who.user.id), |tx| {
        let (id, status_id): (Id, Id) = tx.query_row(
            "SELECT i.id, s.id FROM issue i JOIN status s ON s.project_id = i.project_id WHERE i.key = ?1 AND s.name = ?2",
            (key, status),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        update_issue(tx, id, &IssuePatch { status_id: Some(status_id), ..Default::default() }).map(|_| ())
    })
    .expect("a transition");
}

/// The keys a query finds, in key order.
pub fn found(app: &App, who: &Client, query: &str) -> Vec<String> {
    let result = search(app, &who.user, query, 200, 0).expect("a search");
    assert!(result.error.is_none(), "query \"{query}\" failed: {:?}", result.error);

    let mut keys: Vec<String> = result.issues.into_iter().map(|issue| issue.key).collect();
    keys.sort();

    keys
}

/// `(kind, issue key)` of the module's events, oldest first.
pub fn events(app: &App) -> Vec<(String, Option<String>)> {
    app.read(|connection| {
        hub_app::db::query_all(
            connection,
            "SELECT e.kind, i.key FROM event e LEFT JOIN issue i ON i.id = e.issue_id WHERE e.kind LIKE 'e2e.%' ORDER BY e.id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })
    .expect("events")
}

impl Client {
    /// A request as it is, answered as it is: for files, whose headers and bytes matter.
    pub async fn request(&self, method: Method, path: &str, headers: &[(&str, &str)], body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(format!("/api/m/e2e{path}"));

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

        for (name, value) in headers {
            request = request.header(*name, *value);
        }

        let response = self.router.clone().oneshot(request.body(Body::from(body)).expect("a valid request")).await.expect("the router answers");
        let (status, headers) = (response.status(), response.headers().clone());
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();

        (status, headers, bytes.to_vec())
    }

    pub async fn send_raw(&self, method: Method, path: &str, content_type: Option<&str>, body: Vec<u8>) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(format!("/api/m/e2e{path}"));

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }

        let response = self.router.clone().oneshot(request.body(Body::from(body)).expect("a valid request")).await.expect("the router answers");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));

        (status, value)
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        match body {
            Some(body) => self.send_raw(method, path, Some("application/json"), body.to_string().into_bytes()).await,
            None => self.send_raw(method, path, None, Vec::new()).await,
        }
    }

    async fn expect_ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.send(method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");

        value
    }

    pub async fn get(&self, path: &str) -> Value {
        self.expect_ok(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Value {
        self.expect_ok(Method::POST, path, Some(body)).await
    }

    pub async fn put(&self, path: &str) -> Value {
        self.expect_ok(Method::PUT, path, None).await
    }

    pub async fn put_json(&self, path: &str, body: Value) -> Value {
        self.expect_ok(Method::PUT, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Value {
        self.expect_ok(Method::PATCH, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Value {
        self.expect_ok(Method::DELETE, path, None).await
    }

    /// Posts JUnit XML the way `curl --data-binary @junit.xml -H 'content-type: application/xml'` does.
    pub async fn post_xml(&self, path: &str, xml: &str) -> Value {
        let (status, value) = self.send_raw(Method::POST, path, Some("application/xml"), xml.as_bytes().to_vec()).await;
        assert_eq!(status, StatusCode::OK, "POST {path}: {value}");

        value
    }

    /// The status and message of a request expected to be refused.
    pub async fn refused(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let (status, value) = self.send(method, path, body).await;

        (status, value["error"]["message"].as_str().unwrap_or("").to_string())
    }
}
