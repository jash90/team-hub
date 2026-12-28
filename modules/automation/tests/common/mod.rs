#![allow(dead_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::{Extension, Router};
use http_body_util::BodyExt;
use hub_app::auth::ModuleScope;
use hub_app::services::issues::{add_comment, create_issue, update_issue};
use hub_app::services::orgs::{add_member, OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, set_member, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{access, Actor, App, AuthUser, Config, Module};
use hub_core::{Id, IssuePatch, NewIssue, ProjectRole, Role};
use hub_mod_automation::{AutomationModule, MODULE};
use serde_json::{json, Value};
use tower::ServiceExt;

/// The organization `test_app` adds beside the first.
pub const OTHER_ORG: Id = 2;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An application with the module switched on. Its worker does not run: the tests carry the
/// rules out themselves (`engine::run_due`).
pub fn test_app() -> App {
    app_with(Vec::new())
}

pub fn app_with(others: Vec<Arc<dyn Module>>) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-automation-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let mut modules: Vec<Arc<dyn Module>> = vec![Arc::new(AutomationModule)];
    modules.extend(others);

    let app = App::new(Config::for_tests(directory), modules).expect("the test application starts");
    switch(&app, true);
    app.db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (?1, 'Other company', 'other', '2026-01-01')", [OTHER_ORG])?;
            Ok(())
        })
        .expect("another organization");

    app
}

/// Switches the module for the whole instance.
pub fn switch(app: &App, on: bool) {
    app.set_module_enabled(&Actor::system("tests"), MODULE, on).expect("the module is switched");
}

/// The module's routes where the server mounts them, marked as the module's the way the
/// server marks them: that mark is what makes a project that switched the module off vanish.
pub fn router(app: &App) -> Router {
    let routes = AutomationModule.routes().expect("the module has routes").layer(Extension(ModuleScope(MODULE)));

    Router::new().nest("/api/m/automation", routes).with_state(app.clone())
}

/// Somebody signed in with an API token.
#[derive(Clone)]
pub struct Client {
    pub router: Router,
    pub bearer: String,
    pub user: AuthUser,
}

pub fn person_in(app: &App, org: Id, name: &str, owner: bool) -> Client {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    let (role, org_role) = if owner { (Role::Admin, OrgRole::Owner) } else { (Role::Member, OrgRole::Member) };
    let new = NewUser { name: name.to_string(), email: email.clone(), password: None, role: Some(role) };
    let user = app.write(Actor::default(), |tx| create_user(tx, org, org_role, &new)).expect("a user");
    let token = app.db.write(|tx| create_token(tx, user.id, org, "tests")).expect("a token");

    Client {
        router: router(app),
        bearer: token,
        user: AuthUser { id: user.id, name: user.name, email, role, org, org_role, via_token: true, confined: false, runner: None, through: Vec::new() },
    }
}

pub fn person(app: &App, name: &str, owner: bool) -> Client {
    person_in(app, FIRST_ORG, name, owner)
}

/// Makes a person of one organization a member of another as well.
pub fn join(app: &App, org: Id, who: &Client) {
    app.write(Actor::default(), |tx| add_member(tx, org, who.user.id, OrgRole::Member)).expect("another membership");
}

pub fn project(app: &App, owner: &Client, key: &str, is_private: bool) -> Id {
    let new =
        NewProject { key: key.to_string(), name: format!("Project {key}"), description: String::new(), board_mode: None, is_private, lead_id: None, template: None, language: None };

    app.write(owner.user.actor(), |tx| create_project(tx, &owner.user, &new)).expect("a project").summary.id
}

pub fn member(app: &App, owner: &Client, key: &str, who: &Client, role: Option<ProjectRole>) {
    app.write(owner.user.actor(), |tx| set_member(tx, &access::project_access(tx, &owner.user, key)?, who.user.id, role)).expect("a membership");
}

/// Creates an issue and returns its id.
pub fn issue(app: &App, who: &Client, project_key: &str, fields: IssuePatch) -> Id {
    let new = NewIssue { project_key: project_key.to_string(), fields };

    app.write(who.user.actor(), |tx| create_issue(tx, who.user.org, &new)).expect("an issue")
}

pub fn summary(text: &str) -> IssuePatch {
    IssuePatch { summary: Some(text.to_string()), ..Default::default() }
}

pub fn change(app: &App, who: &Client, issue_id: Id, patch: IssuePatch) {
    app.write(who.user.actor(), |tx| update_issue(tx, issue_id, &patch)).expect("a change");
}

pub fn status(app: &App, project_id: Id, name: &str) -> Id {
    scalar(app, "SELECT id FROM status WHERE project_id = ?1 AND name = ?2", (project_id, name))
}

pub fn move_to(app: &App, who: &Client, issue_id: Id, name: &str) {
    let project_id: Id = scalar(app, "SELECT project_id FROM issue WHERE id = ?1", [issue_id]);

    change(app, who, issue_id, IssuePatch { status_id: Some(status(app, project_id, name)), ..Default::default() });
}

pub fn comment(app: &App, who: &Client, issue_id: Id, body: &str) {
    app.write(who.user.actor(), |tx| add_comment(tx, issue_id, body)).expect("a comment");
}

/// One value the database answers a query with.
pub fn scalar<T: rusqlite::types::FromSql>(app: &App, sql: &str, params: impl rusqlite::Params) -> T {
    app.read(|connection| Ok(connection.query_row(sql, params, |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

pub fn execute(app: &App, sql: &str, params: impl rusqlite::Params) {
    app.db.write(|tx| Ok(tx.execute(sql, params)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
}

pub fn status_of(app: &App, issue_id: Id) -> String {
    scalar(app, "SELECT s.name FROM issue i JOIN status s ON s.id = i.status_id WHERE i.id = ?1", [issue_id])
}

pub fn priority_of(app: &App, issue_id: Id) -> i64 {
    scalar(app, "SELECT priority FROM issue WHERE id = ?1", [issue_id])
}

pub fn assignee_of(app: &App, issue_id: Id) -> Option<Id> {
    scalar(app, "SELECT assignee_id FROM issue WHERE id = ?1", [issue_id])
}

/// How many comments the issue has.
pub fn comments_of(app: &App, issue_id: Id) -> i64 {
    scalar(app, "SELECT count(*) FROM comment WHERE issue_id = ?1", [issue_id])
}

/// The runs of a rule that were done, and those that failed.
pub fn runs_of(app: &App, rule_id: Id) -> (i64, i64) {
    (
        scalar(app, "SELECT count(*) FROM automation_run WHERE rule_id = ?1 AND state = 'done'", [rule_id]),
        scalar(app, "SELECT count(*) FROM automation_run WHERE rule_id = ?1 AND state = 'failed'", [rule_id]),
    )
}

pub fn commented(body: &str) -> Value {
    json!([{ "kind": "addComment", "body": body }])
}

impl Client {
    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/m/automation{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {}", self.bearer));
        let request = match body {
            Some(body) => request.header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .expect("a valid request");
        let response = self.router.clone().oneshot(request).await.expect("the router answers");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));

        (status, value)
    }

    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.send(method.clone(), path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");

        value
    }

    pub async fn get(&self, path: &str) -> Value {
        self.ok(Method::GET, path, None).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Value {
        self.ok(Method::PATCH, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Value {
        self.ok(Method::DELETE, path, None).await
    }

    /// Saves a new rule of the project and returns its id.
    pub async fn rule(&self, project_key: &str, trigger: Value, condition: &str, actions: Value) -> Id {
        let input = json!({ "name": "The rule", "trigger": trigger, "condition": condition, "actions": actions });

        self.ok(Method::POST, &format!("/projects/{project_key}/rules"), Some(input)).await["id"].as_i64().expect("an id")
    }

    /// The status and the message of a request that is expected to be refused.
    pub async fn refused(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let (status, value) = self.send(method, path, body).await;
        assert!(!status.is_success(), "{path} was expected to be refused: {value}");

        (status, value["error"]["message"].as_str().unwrap_or_default().to_string())
    }
}
