#![allow(dead_code)]

/// PR 1's stand-in for Atlassian's token endpoint (TEAM-56), shared with the server's tests.
#[path = "../../../../crates/hub-server/tests/common/atlassian.rs"]
pub mod atlassian;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module};
use hub_core::{Id, Role};
use hub_mod_confluence::ConfluenceModule;
use hub_mod_wiki::WikiModule;
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

pub fn test_app() -> App {
    app_with(|_| {})
}

/// An application whose Atlassian is the stand-ins: tokens from `auth_url`, the API at `api_url`.
pub fn app_reaching(auth_url: &str, api_url: &str) -> App {
    app_with(|config| {
        config.atlassian_auth_url = auth_url.to_string();
        config.atlassian_api_url = api_url.to_string();
    })
}

fn app_with(change: impl FnOnce(&mut Config)) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-confluence-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let modules: Vec<Arc<dyn Module>> = vec![Arc::new(WikiModule), Arc::new(ConfluenceModule)];
    let mut config = Config::for_tests(directory);

    change(&mut config);

    App::new(config, modules).expect("the test application starts")
}

pub fn router(app: &App) -> Router {
    Router::new()
        .nest("/api/m/wiki", WikiModule.routes().expect("the wiki has routes"))
        .nest("/api/m/confluence", ConfluenceModule.routes().expect("the import has routes"))
        .with_state(app.clone())
}

/// Somebody signed in with an API token.
#[derive(Clone)]
pub struct Client {
    pub router: Router,
    pub bearer: Option<String>,
    pub user: AuthUser,
}

pub fn person(app: &App, name: &str, role: Role) -> Client {
    person_in(app, hub_app::services::orgs::FIRST_ORG, name, role)
}

/// Someone in the given organization, which must exist.
pub fn person_in(app: &App, org: Id, name: &str, role: Role) -> Client {
    let email = format!("{}@example.com", name.to_lowercase().replace(' ', "."));
    let new = NewUser { name: name.to_string(), email: email.clone(), password: None, role: Some(role) };
    let user = app.write(Actor::default(), |tx| create_user(tx, org, if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, &new)).expect("a user");
    let token = app.db.write(|tx| create_token(tx, user.id, org, "tests")).expect("a token");

    Client {
        router: router(app),
        bearer: Some(token),
        user: AuthUser { id: user.id, name: user.name, email, role, org, org_role: if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, via_token: true, confined: false, runner: None, through: Vec::new() },
    }
}

impl Client {
    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(format!("/api/m{path}"));

        if let Some(bearer) = &self.bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }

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

    pub async fn put(&self, path: &str, body: Value) -> Value {
        self.expect_ok(Method::PUT, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Value {
        self.expect_ok(Method::PATCH, path, Some(body)).await
    }

    /// The status and message of a request expected to be refused.
    pub async fn refused(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let (status, value) = self.send(method, path, body).await;

        (status, value["error"]["message"].as_str().unwrap_or("").to_string())
    }
}

#[derive(Clone)]
pub struct FakePage {
    pub id: String,
    pub title: String,
    pub version: i64,
    pub storage: String,
    pub parent: Option<String>,
}

/// Which bearer tokens the server takes, when another stand-in hands them out.
pub type Bearers = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
pub struct Upstream {
    pub pages: Vec<FakePage>,
    pub spaces: Vec<(String, String)>,
    /// The only `Authorization` header the server accepts; anything else gets a 401.
    pub accepts: String,
    /// The most results the server returns at once, whatever the client asks for.
    pub page_size: usize,
    /// Whether answers carry `_links.next`, as Confluence Cloud's do.
    pub next_links: bool,
    /// Ids of pages served without their body, listed or read one by one.
    pub without_body: Vec<String>,
    /// Statuses to answer the coming requests with, before answering properly again.
    pub failures: Vec<u16>,
    /// Statuses to answer the coming changes of a page with, each after taking the change or not:
    /// `(500, true)` is a change Confluence took whose answer was lost.
    pub put_failures: Vec<(u16, bool)>,
    /// How long a change of a page takes before it is taken.
    pub put_delay: Option<Duration>,
    /// Every request as (path, start, limit, Authorization).
    pub requests: Vec<(String, usize, usize, String)>,
    /// Every change Confluence took, as (page id, the body of the PUT).
    pub writes: Vec<(String, Value)>,
    /// Pages someone edits in Confluence right after they are read one by one, once each, with
    /// the storage they then have.
    pub edited_after_read: Vec<(String, String)>,
    /// Served through Atlassian: only under this prefix (`/ex/confluence/<cloud id>`), anything
    /// else is not found, and with a bearer token `bearers` takes instead of `accepts`.
    pub prefix: Option<String>,
    pub bearers: Option<Bearers>,
    /// The path of every request as it arrived, the prefix included, found or not.
    pub addresses: Vec<String>,
    /// Every page Confluence created, as (page id, the body of the POST).
    pub creates: Vec<(String, Value)>,
    /// Statuses to answer the coming creates with, each after creating the page or not.
    pub post_failures: Vec<(u16, bool)>,
    /// How to answer the coming look-ups of a page by its title, one entry each: a status, or
    /// none for answering properly.
    pub find_failures: Vec<Option<u16>>,
    /// Pages in the trash, which Confluence no longer lists, nor finds by id.
    pub trashed: Vec<FakePage>,
    /// Every DELETE of a page, as (page id, its query string).
    pub deletes: Vec<(String, String)>,
    /// Statuses to answer the coming DELETEs with, without moving the page to the trash.
    pub delete_failures: Vec<u16>,
    /// Holds the next create once it arrives: says so on the first, and goes on when the second says.
    pub create_hold: Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>,
    /// Holds the next DELETE of a page in the same way.
    pub delete_hold: Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>,
}

/// A stand-in for Confluence on a port of this machine, serving `/wiki/rest/api`.
#[derive(Clone)]
pub struct Fake {
    pub state: Arc<Mutex<Upstream>>,
    pub base_url: String,
}

impl Fake {
    pub async fn start(accepts: &str) -> Self {
        let state = Arc::new(Mutex::new(Upstream { accepts: accepts.to_string(), page_size: 2, next_links: true, ..Default::default() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let base_url = format!("http://{}/wiki", listener.local_addr().expect("an address"));
        let routes = Router::new()
            .route("/wiki/rest/api/space", get(spaces))
            .route("/wiki/rest/api/content", get(content).post(create_page))
            .route("/wiki/rest/api/content/{id}", get(one_page).put(update_page).delete(trash_page))
            .with_state(state.clone());
        let through = state.clone();
        // Through Atlassian the site's API is under its cloud id; the rest is as on the site.
        let served = tower::ServiceBuilder::new().map_request(move |request: Request<Body>| under_prefix(&through, request)).service(routes);

        tokio::spawn(async move {
            axum::serve(listener, axum::ServiceExt::<Request<Body>>::into_make_service(served)).await.expect("the fake Confluence serves");
        });

        Self { state, base_url }
    }

    pub fn with<T>(&self, change: impl FnOnce(&mut Upstream) -> T) -> T {
        change(&mut self.state.lock().expect("the fake's state"))
    }

    pub fn add(&self, id: &str, title: &str, parent: Option<&str>, storage: &str) {
        self.with(|upstream| {
            upstream.pages.push(FakePage {
                id: id.to_string(),
                title: title.to_string(),
                version: 1,
                storage: storage.to_string(),
                parent: parent.map(String::from),
            })
        });
    }

    /// A new version of a page, as an edit in Confluence makes one.
    pub fn edit(&self, id: &str, storage: &str) {
        self.with(|upstream| {
            let page = upstream.pages.iter_mut().find(|page| page.id == id).expect("the page");
            page.version += 1;
            page.storage = storage.to_string();
        });
    }

    /// The changes Confluence took since the last call, as (page id, the body of the PUT).
    pub fn take_writes(&self) -> Vec<(String, Value)> {
        self.with(|upstream| std::mem::take(&mut upstream.writes))
    }

    /// A page as Confluence has it now: (version, storage).
    pub fn page(&self, id: &str) -> (i64, String) {
        self.with(|upstream| upstream.pages.iter().find(|page| page.id == id).map(|page| (page.version, page.storage.clone())).expect("the page"))
    }

    /// The pages Confluence created since the last call, as (page id, the body of the POST).
    pub fn take_creates(&self) -> Vec<(String, Value)> {
        self.with(|upstream| std::mem::take(&mut upstream.creates))
    }

    /// Holds the next create once it arrives, before Confluence makes the page: the first answer is
    /// told when it arrives, and the second lets it go on.
    pub fn hold_next_create(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived, on_arrival) = tokio::sync::oneshot::channel();
        let (release, on_release) = tokio::sync::oneshot::channel();
        self.with(|upstream| upstream.create_hold = Some((arrived, on_release)));

        (on_arrival, release)
    }

    /// Holds the next DELETE of a page once it arrives, before Confluence moves the page to the
    /// trash, as [`Fake::hold_next_create`] holds a create.
    pub fn hold_next_delete(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (arrived, on_arrival) = tokio::sync::oneshot::channel();
        let (release, on_release) = tokio::sync::oneshot::channel();
        self.with(|upstream| upstream.delete_hold = Some((arrived, on_release)));

        (on_arrival, release)
    }

    /// The DELETEs of pages since the last call, as (page id, query string).
    pub fn take_deletes(&self) -> Vec<(String, String)> {
        self.with(|upstream| std::mem::take(&mut upstream.deletes))
    }

    /// The page with this title among those Confluence lists: (id, parent, storage).
    pub fn titled(&self, title: &str) -> Option<(String, Option<String>, String)> {
        self.with(|upstream| upstream.pages.iter().find(|page| page.title == title).map(|page| (page.id.clone(), page.parent.clone(), page.storage.clone())))
    }

    /// Whether the page is in the trash.
    pub fn in_trash(&self, id: &str) -> bool {
        self.with(|upstream| upstream.trashed.iter().any(|page| page.id == id))
    }

    /// The requests made since the last call, as (path, start, limit, Authorization).
    pub fn take_requests(&self) -> Vec<(String, usize, usize, String)> {
        self.with(|upstream| std::mem::take(&mut upstream.requests))
    }
}

/// Takes the prefix off a request made through Atlassian. One outside the prefix while the fake is
/// served through Atlassian, or one through Atlassian while it is not, finds nothing.
fn under_prefix(state: &Arc<Mutex<Upstream>>, mut request: Request<Body>) -> Request<Body> {
    let mut upstream = state.lock().expect("the fake's state");
    let path = request.uri().path().to_string();
    let query = request.uri().query().map(|query| format!("?{query}")).unwrap_or_default();

    upstream.addresses.push(path.clone());

    let rest = match &upstream.prefix {
        Some(prefix) => path.strip_prefix(prefix.as_str()).filter(|rest| rest.starts_with('/')).map(String::from),
        None => Some(path.clone()).filter(|path| !path.starts_with("/ex/")),
    };

    *request.uri_mut() = format!("{}{query}", rest.as_deref().unwrap_or("/outside-the-prefix")).parse().expect("a path");

    request
}

fn number(query: &HashMap<String, String>, name: &str, default: usize) -> usize {
    query.get(name).and_then(|value| value.parse().ok()).unwrap_or(default)
}

/// Records the request; returns the refusal when it is not to be answered properly.
fn admit(upstream: &mut Upstream, path: &str, query: &HashMap<String, String>, headers: &HeaderMap) -> Option<Response> {
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();
    upstream.requests.push((path.to_string(), number(query, "start", 0), number(query, "limit", 25), authorization.clone()));

    if !upstream.failures.is_empty() {
        let status = StatusCode::from_u16(upstream.failures.remove(0)).expect("a status");

        return Some((status, "try later").into_response());
    }

    let accepted = match (&upstream.bearers, authorization.strip_prefix("Bearer ")) {
        (Some(bearers), Some(token)) => bearers(token),
        (Some(_), None) => false,
        (None, _) => authorization == upstream.accepts,
    };

    if !accepted {
        return Some((StatusCode::UNAUTHORIZED, Json(json!({ "message": "Basic authentication with passwords is deprecated" }))).into_response());
    }

    None
}

fn paged(upstream: &Upstream, path: &str, query: &HashMap<String, String>, all: Vec<Value>) -> Response {
    let start = number(query, "start", 0);
    let limit = number(query, "limit", 25).min(upstream.page_size);
    let results: Vec<Value> = all.iter().skip(start).take(limit).cloned().collect();
    let mut links = json!({ "context": "/wiki", "self": format!("{path}?start={start}") });

    if upstream.next_links && start + results.len() < all.len() {
        let mut next: Vec<String> =
            query.iter().filter(|(name, _)| *name != "start" && *name != "limit").map(|(name, value)| format!("{name}={value}")).collect();
        next.sort();
        next.push(format!("limit={limit}"));
        next.push(format!("start={}", start + results.len()));
        links["next"] = json!(format!("{path}?{}", next.join("&")));
    }

    Json(json!({ "results": results, "start": start, "limit": limit, "size": results.len(), "_links": links })).into_response()
}

async fn spaces(State(state): State<Arc<Mutex<Upstream>>>, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let mut upstream = state.lock().expect("the fake's state");

    if let Some(refusal) = admit(&mut upstream, "/rest/api/space", &query, &headers) {
        return refusal;
    }

    let all: Vec<Value> = upstream
        .spaces
        .iter()
        .filter(|(key, _)| query.get("spaceKey").is_none_or(|wanted| wanted == key))
        .map(|(key, name)| json!({ "id": 1, "key": key, "name": name, "type": "global" }))
        .collect();

    paged(&upstream, "/rest/api/space", &query, all)
}

async fn content(State(state): State<Arc<Mutex<Upstream>>>, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let mut upstream = state.lock().expect("the fake's state");

    if let Some(refusal) = admit(&mut upstream, "/rest/api/content", &query, &headers) {
        return refusal;
    }

    if query.contains_key("title") && !upstream.find_failures.is_empty() {
        if let Some(status) = upstream.find_failures.remove(0) {
            return (StatusCode::from_u16(status).expect("a status"), "try later").into_response();
        }
    }

    if query.get("type").map(String::as_str) != Some("page") || query.get("expand").map(String::as_str) != Some("body.storage,version,ancestors") {
        return (StatusCode::BAD_REQUEST, "the import must ask for pages with body, version and ancestors").into_response();
    }

    if !upstream.spaces.iter().any(|(key, _)| Some(key) == query.get("spaceKey")) {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "No space with that key" }))).into_response();
    }

    let by_id: HashMap<&str, &FakePage> = upstream.pages.iter().map(|page| (page.id.as_str(), page)).collect();
    let all: Vec<Value> = upstream
        .pages
        .iter()
        .filter(|page| query.get("title").is_none_or(|title| *title == page.title))
        .map(|page| {
            let mut ancestors = Vec::new();
            let mut cursor = page.parent.as_deref();

            while let Some(parent) = cursor.and_then(|id| by_id.get(id)) {
                ancestors.insert(0, json!({ "id": parent.id, "type": "page", "title": parent.title }));
                cursor = parent.parent.as_deref();
            }

            let mut listed = json!({
                "id": page.id,
                "type": "page",
                "status": "current",
                "title": page.title,
                "version": { "number": page.version, "when": "2026-10-01T10:00:00.000Z" },
                "ancestors": ancestors,
                "_links": { "webui": format!("/spaces/DOC/pages/{}", page.id) },
            });

            if !upstream.without_body.contains(&page.id) {
                listed["body"] = json!({ "storage": { "value": page.storage, "representation": "storage" } });
            }

            listed
        })
        .collect();

    paged(&upstream, "/rest/api/content", &query, all)
}

fn listed(page: &FakePage) -> Value {
    json!({
        "id": page.id,
        "type": "page",
        "status": "current",
        "title": page.title,
        "version": { "number": page.version, "when": "2026-10-01T10:00:00.000Z" },
        "body": { "storage": { "value": page.storage, "representation": "storage" } },
        "ancestors": [],
        "_links": { "webui": format!("/spaces/DOC/pages/{}", page.id) },
    })
}

async fn one_page(
    State(state): State<Arc<Mutex<Upstream>>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let mut upstream = state.lock().expect("the fake's state");

    if let Some(refusal) = admit(&mut upstream, &format!("/rest/api/content/{id}"), &query, &headers) {
        return refusal;
    }

    // Confluence leaves out what is not asked for, the body first of all.
    if query.get("expand").map(String::as_str) != Some("body.storage,version,ancestors") {
        return (StatusCode::BAD_REQUEST, "a page must be asked for with body, version and ancestors").into_response();
    }

    let answer = match upstream.pages.iter().find(|page| page.id == id) {
        Some(page) => {
            let mut answer = listed(page);

            if upstream.without_body.contains(&page.id) {
                answer.as_object_mut().expect("a page").remove("body");
            }

            Json(answer).into_response()
        }
        None => return (StatusCode::NOT_FOUND, Json(json!({ "message": "No content with that id" }))).into_response(),
    };

    if let Some(index) = upstream.edited_after_read.iter().position(|(edited, _)| *edited == id) {
        let (_, storage) = upstream.edited_after_read.remove(index);
        let page = upstream.pages.iter_mut().find(|page| page.id == id).expect("the page");
        page.version += 1;
        page.storage = storage;
    }

    answer
}

/// Takes a new version of a page as Confluence does: only the version after the one it has.
async fn update_page(State(state): State<Arc<Mutex<Upstream>>>, Path(id): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let delay = {
        let mut upstream = state.lock().expect("the fake's state");

        if let Some(refusal) = admit(&mut upstream, &format!("PUT /rest/api/content/{id}"), &HashMap::new(), &headers) {
            return refusal;
        }

        upstream.put_delay
    };

    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }

    let mut upstream = state.lock().expect("the fake's state");
    let Some(index) = upstream.pages.iter().position(|page| page.id == id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "No content with that id" }))).into_response();
    };
    let current = upstream.pages[index].version;

    if body["version"]["number"].as_i64() != Some(current + 1) {
        return (StatusCode::CONFLICT, Json(json!({ "message": format!("Version must be incremented on update. Current version is: {current}") }))).into_response();
    }

    let (Some(title), Some(storage)) = (body["title"].as_str(), body["body"]["storage"]["value"].as_str()) else {
        return (StatusCode::BAD_REQUEST, "a page needs a title and a body").into_response();
    };
    let failure = (!upstream.put_failures.is_empty()).then(|| upstream.put_failures.remove(0));
    let refusal = |status: u16| (StatusCode::from_u16(status).expect("a status"), Json(json!({ "message": "Not allowed" }))).into_response();

    if let Some((status, false)) = failure {
        return refusal(status);
    }

    let page = &mut upstream.pages[index];
    page.version = current + 1;
    page.title = title.to_string();
    page.storage = storage.to_string();
    let answer = listed(page);
    upstream.writes.push((id, body));

    match failure {
        Some((status, _)) => refusal(status),
        None => Json(answer).into_response(),
    }
}

/// Creates a page as Confluence does: titles are unique within a space, and the parent must exist.
async fn create_page(State(state): State<Arc<Mutex<Upstream>>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let hold = state.lock().expect("the fake's state").create_hold.take();

    if let Some((arrived, release)) = hold {
        let _ = arrived.send(());
        let _ = release.await;
    }

    let mut upstream = state.lock().expect("the fake's state");

    if let Some(refusal) = admit(&mut upstream, "POST /rest/api/content", &HashMap::new(), &headers) {
        return refusal;
    }

    let (Some(title), Some(storage), Some("page")) = (body["title"].as_str(), body["body"]["storage"]["value"].as_str(), body["type"].as_str()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "message": "a page needs a type, a title and a body" }))).into_response();
    };

    if !upstream.spaces.iter().any(|(key, _)| Some(key.as_str()) == body["space"]["key"].as_str()) {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "No space with that key" }))).into_response();
    }

    if upstream.pages.iter().any(|page| page.title == title) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "message": "A page with this title already exists: A page already exists with the same TITLE in this space" }))).into_response();
    }

    let parent = body["ancestors"].as_array().and_then(|ancestors| ancestors.last()).and_then(|ancestor| ancestor["id"].as_str()).map(String::from);

    if parent.as_ref().is_some_and(|parent| !upstream.pages.iter().any(|page| page.id == *parent)) {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "No parent page with that id" }))).into_response();
    }

    let failure = (!upstream.post_failures.is_empty()).then(|| upstream.post_failures.remove(0));
    let refusal = |status: u16| (StatusCode::from_u16(status).expect("a status"), Json(json!({ "message": "Not allowed" }))).into_response();

    if let Some((status, false)) = failure {
        return refusal(status);
    }

    let id = (1000 + upstream.pages.len() + upstream.trashed.len()).to_string();
    let page = FakePage { id: id.clone(), title: title.to_string(), version: 1, storage: storage.to_string(), parent };
    let answer = listed(&page);
    upstream.pages.push(page);
    upstream.creates.push((id, body));

    match failure {
        Some((status, _)) => refusal(status),
        None => Json(answer).into_response(),
    }
}

/// Moves a page to the trash, answering 204 with no body as Confluence Cloud does. A page in the
/// trash is not found; purging it would take `status=trashed`, which the fake refuses outright.
async fn trash_page(State(state): State<Arc<Mutex<Upstream>>>, Path(id): Path<String>, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let hold = state.lock().expect("the fake's state").delete_hold.take();

    if let Some((arrived, release)) = hold {
        let _ = arrived.send(());
        let _ = release.await;
    }

    let mut upstream = state.lock().expect("the fake's state");
    let query = query.unwrap_or_default();

    if let Some(refusal) = admit(&mut upstream, &format!("DELETE /rest/api/content/{id}"), &HashMap::new(), &headers) {
        return refusal;
    }

    upstream.deletes.push((id.clone(), query.clone()));

    if !query.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "message": "the fake never purges" }))).into_response();
    }

    if !upstream.delete_failures.is_empty() {
        let status = upstream.delete_failures.remove(0);

        return (StatusCode::from_u16(status).expect("a status"), Json(json!({ "message": "Not allowed" }))).into_response();
    }

    let Some(index) = upstream.pages.iter().position(|page| page.id == id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "No content with that id" }))).into_response();
    };
    let page = upstream.pages.remove(index);
    upstream.trashed.push(page);

    StatusCode::NO_CONTENT.into_response()
}
