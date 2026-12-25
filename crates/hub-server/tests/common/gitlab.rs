//! A stand-in GitLab for the GitLab module's tests: its projects with their merge requests, pipelines,
//! branches and commits, paged as GitLab pages them, and an instance that is connected to it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use hub_app::App;
use hub_mod_gitlab::Limits;
use hub_server::{build_router, modules};
use serde_json::{json, Value};

use super::{test_app, Client};

/// The one token the stand-in takes.
pub const TOKEN: &str = "glpat-secret-of-acme-1234";

/// One request, as the stand-in received it.
#[derive(Clone, Debug)]
pub struct Call {
    /// Below `/api/v4`, as it was sent: `/projects/7/repository/branches/feature%2Fx`.
    pub path: String,
    pub query: String,
    /// The Authorization header, "" when none was sent.
    pub authorization: String,
}

/// An answer in place of the one the stand-in would give.
#[derive(Clone, Default)]
pub struct Instead {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub location: Option<String>,
    /// Given once; otherwise every time.
    pub once: bool,
}

impl Instead {
    pub fn status(status: u16) -> Self {
        Self { status, ..Self::default() }
    }

    /// Asked too often: wait this many seconds.
    pub fn wait(seconds: u64) -> Self {
        Self { status: 429, retry_after: Some(seconds), ..Self::default() }
    }

    pub fn once(self) -> Self {
        Self { once: true, ..self }
    }
}

pub struct Project {
    pub about: Value,
    pub merge_requests: Vec<Value>,
    /// The `approved_by` of a merge request, by its number.
    pub approved_by: HashMap<i64, Value>,
    pub reviewers: HashMap<i64, Value>,
    /// The `head_pipeline` of a merge request, shown when it is asked for alone.
    pub head_pipelines: HashMap<i64, Value>,
    pub pipelines: Vec<Value>,
    pub branches: Vec<Value>,
    pub commits: Vec<Value>,
    /// The commits of a range `from..to` or of a single head; any other is not found.
    pub ranges: HashMap<String, Vec<Value>>,
}

impl Project {
    /// `path` with its groups. An open merge request of WEB-1 with a branch and a commit, and one of WEB-2
    /// that was merged.
    pub fn new(path: &str) -> Self {
        let web = format!("https://gitlab.example.com/{path}");

        Self {
            about: json!({ "path_with_namespace": path, "web_url": web, "default_branch": "trunk", "empty_repo": false,
                           "merge_requests_access_level": "enabled", "builds_access_level": "enabled", "repository_access_level": "private" }),
            merge_requests: vec![
                json!({ "iid": 5, "title": "WEB-1 Sync me", "description": "Fixes WEB-1", "state": "opened", "draft": false, "sha": "s5",
                        "source_branch": "feature/WEB-1-sync", "target_branch": "trunk", "author": { "username": "ola" },
                        "web_url": "https://elsewhere.example.com/5", "created_at": ago(120), "updated_at": ago(60) }),
                json!({ "iid": 4, "title": "WEB-2 Old work", "description": "Fixes WEB-2", "state": "merged", "draft": false, "sha": "s4",
                        "source_branch": "old", "target_branch": "trunk", "author": { "username": "ola" },
                        "created_at": ago(300), "updated_at": ago(200), "merged_at": ago(200) }),
            ],
            approved_by: HashMap::new(),
            reviewers: HashMap::new(),
            head_pipelines: HashMap::from([(5, json!({ "status": "running" }))]),
            pipelines: Vec::new(),
            branches: vec![branch("trunk", "t1"), branch("feature/WEB-1-sync", "s5")],
            commits: vec![commit("c1", "WEB-1 first #done")],
            ranges: HashMap::new(),
        }
    }
}

/// A moment `minutes` ago.
pub fn ago(minutes: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn branch(name: &str, sha: &str) -> Value {
    json!({ "name": name, "commit": { "id": sha, "committed_date": "2026-12-01T10:00:00.000+01:00" } })
}

pub fn commit(sha: &str, message: &str) -> Value {
    json!({ "id": sha, "message": message, "author_name": "Ola", "author_email": "ola@example.com", "authored_date": "2026-12-01T10:00:00.000+01:00",
            "web_url": "https://elsewhere.example.com/c" })
}

type Hook = (String, Box<dyn FnOnce() + Send>);

pub struct GitlabState {
    /// `GET /user`.
    pub account: Value,
    /// `GET /personal_access_tokens/self`; 404 when null.
    pub token: Value,
    pub projects: BTreeMap<i64, Project>,
    pub page_size: usize,
    /// Where the next page of any list is said to be, in place of the stand-in's own address.
    pub next_page_at: Option<String>,
    /// Answers by the path of the request, below `/api/v4`, or by it and one pair of its query:
    /// `/projects/7/merge_requests?page=2`.
    pub instead: Vec<(String, Instead)>,
    /// How long the answers take, by the beginning of the path.
    pub slow: Vec<(String, Duration)>,
    /// Done once, before the first request for this path is answered.
    pub before: Option<Hook>,
    pub calls: Vec<Call>,
}

#[derive(Clone)]
pub struct FakeGitlab {
    pub url: String,
    state: Arc<Mutex<GitlabState>>,
}

impl FakeGitlab {
    /// With project 7, `acme/tools/web`.
    pub async fn start() -> Self {
        let state = GitlabState {
            account: json!({ "id": 1, "username": "team-hub-reader" }),
            token: json!({ "scopes": ["read_api"], "expires_at": "2027-11-30", "active": true }),
            projects: BTreeMap::from([(7, Project::new("acme/tools/web"))]),
            page_size: 100,
            next_page_at: None,
            instead: Vec::new(),
            slow: Vec::new(),
            before: None,
            calls: Vec::new(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gitlab = Self { url: format!("http://{}", listener.local_addr().unwrap()), state: Arc::new(Mutex::new(state)) };
        let router = Router::new().fallback(answer).with_state(gitlab.clone());

        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        gitlab
    }

    pub fn state(&self) -> MutexGuard<'_, GitlabState> {
        self.state.lock().unwrap()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    /// The paths asked for since the last time, in order.
    pub fn take_paths(&self) -> Vec<String> {
        std::mem::take(&mut self.state().calls).into_iter().map(|call| call.path).collect()
    }

    /// Changes fields of a merge request, just now.
    pub fn change(&self, project: i64, number: i64, fields: Value) {
        let mut state = self.state();
        let request = state.projects.get_mut(&project).unwrap().merge_requests.iter_mut().find(|request| request["iid"] == number).unwrap();
        request["updated_at"] = json!(ago(0));
        request.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    }

    pub fn instead(&self, path: &str, answer: Instead) {
        self.state().instead.push((path.to_string(), answer));
    }
}

async fn answer(State(gitlab): State<FakeGitlab>, method: Method, uri: Uri, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    assert_eq!(method, Method::GET, "nothing is written to GitLab: {uri}");
    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();
    let path = uri.path().strip_prefix("/api/v4").unwrap_or(uri.path()).to_string();
    let (hook, slow) = {
        let mut state = gitlab.state();
        state.calls.push(Call { path: path.clone(), query: uri.query().unwrap_or("").to_string(), authorization: authorization.clone() });

        (state.before.take_if(|(at, _)| *at == path), state.slow.iter().find(|(of, _)| path.starts_with(of)).map(|(_, time)| *time))
    };

    // The hook may ask the application, which may not wait for the stand-in's own lock.
    if let Some((_, hook)) = hook {
        tokio::task::spawn_blocking(hook).await.unwrap();
    }

    if let Some(time) = slow {
        tokio::time::sleep(time).await;
    }

    let mut state = gitlab.state();

    let asked = |of: &str| match of.split_once('?') {
        Some((of, pair)) => of == path && pair.split_once('=').is_some_and(|(name, value)| query.get(name).is_some_and(|given| given == value)),
        None => of == path,
    };

    if let Some(at) = state.instead.iter().position(|(of, _)| asked(of)) {
        let instead = state.instead[at].1.clone();

        if instead.once {
            state.instead.remove(at);
        }

        let mut response = (StatusCode::from_u16(instead.status).unwrap(), Json(json!({ "message": "not this time" }))).into_response();
        response.headers_mut().extend(instead.retry_after.map(|seconds| (header::RETRY_AFTER, seconds.into())));
        response.headers_mut().extend(instead.location.map(|location| (header::LOCATION, location.parse().unwrap())));

        return response;
    }

    if authorization != format!("Bearer {TOKEN}") {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let decoded: Vec<String> = path.split('/').skip(1).map(|part| part.replace("%2F", "/")).collect();
    let segments: Vec<&str> = decoded.iter().map(String::as_str).collect();
    let changed = |items: &[Value]| -> Vec<Value> {
        let after = query.get("updated_after").map_or("", String::as_str);
        let before = query.get("updated_before").map_or("~", String::as_str);

        items.iter().filter(|item| (after..=before).contains(&item["updated_at"].as_str().unwrap_or(""))).cloned().collect()
    };
    let list = |items: Vec<Value>| {
        let page: usize = query.get("page").map_or(1, |page| page.parse().unwrap());
        let shown: Vec<Value> = items.iter().skip((page - 1) * state.page_size).take(state.page_size).cloned().collect();
        let mut response = Json(shown).into_response();

        if items.len() > page * state.page_size {
            let rest: String =
                uri.query().unwrap_or("").split('&').filter(|pair| !pair.starts_with("page=")).map(|pair| format!("{pair}&")).collect();
            let base = state.next_page_at.clone().unwrap_or_else(|| gitlab.url.clone());
            let link = format!("<{base}{}?{rest}page={}>; rel=\"next\", <{base}/last>; rel=\"last\"", uri.path(), page + 1);
            response.headers_mut().insert(header::LINK, link.parse().unwrap());
        }

        response
    };
    let missing = || (StatusCode::NOT_FOUND, Json(json!({ "message": "404 Not Found" }))).into_response();

    match segments[..] {
        ["user"] => return Json(state.account.clone()).into_response(),
        ["personal_access_tokens", "self"] if !state.token.is_null() => return Json(state.token.clone()).into_response(),
        ["projects"] => {
            let search = query.get("search").cloned().unwrap_or_default();

            return list(
                state
                    .projects
                    .iter()
                    .map(|(id, project)| json!({ "id": id, "path_with_namespace": project.about["path_with_namespace"] }))
                    .filter(|project| project["path_with_namespace"].as_str().unwrap().contains(&search))
                    .collect(),
            );
        }
        _ => {}
    }

    let ["projects", id, ref rest @ ..] = segments[..] else { return missing() };
    let Some(project) = id.parse().ok().and_then(|id: i64| state.projects.get(&id)) else { return missing() };

    match *rest {
        [] => {
            let mut about = project.about.clone();
            about["id"] = json!(id.parse::<i64>().unwrap());

            Json(about).into_response()
        }
        ["merge_requests"] => list(changed(&project.merge_requests)),
        ["pipelines"] => list(changed(&project.pipelines)),
        ["repository", "branches"] => list(project.branches.clone()),
        ["repository", "branches", name] => match project.branches.iter().find(|branch| branch["name"] == name) {
            Some(branch) => Json(branch.clone()).into_response(),
            None => missing(),
        },
        ["repository", "commits"] => match query.get("ref_name") {
            None => list(project.commits.clone()),
            Some(range) => match project.ranges.get(range) {
                Some(commits) => list(commits.clone()),
                None => missing(),
            },
        },
        ["merge_requests", number, ref of @ ..] => {
            let number: i64 = number.parse().unwrap();
            let Some(request) = project.merge_requests.iter().find(|request| request["iid"] == number) else { return missing() };

            match *of {
                [] => {
                    let mut request = request.clone();
                    request["head_pipeline"] = project.head_pipelines.get(&number).cloned().unwrap_or(Value::Null);

                    Json(request).into_response()
                }
                // A project that asks for no approvals counts every merge request as approved.
                ["approvals"] => Json(json!({ "approved": true, "approved_by": project.approved_by.get(&number).cloned().unwrap_or(json!([])) })).into_response(),
                ["reviewers"] => list(project.reviewers.get(&number).and_then(Value::as_array).cloned().unwrap_or_default()),
                _ => missing(),
            }
        }
        _ => missing(),
    }
}

/// An instance with the module switched on and a stand-in GitLab, not connected to it yet.
pub struct Lab {
    pub app: App,
    /// Organization 1's owner and the instance's administrator, signed in.
    pub admin: Client,
    pub gitlab: FakeGitlab,
}

impl Lab {
    /// With the projects WEB and API, and the issues WEB-1 and WEB-2.
    pub async fn start() -> Self {
        let gitlab = FakeGitlab::start().await;
        let app = test_app(modules());
        let mut admin = Client::new(build_router(app.clone()));
        admin.setup(false).await;

        for key in ["WEB", "API"] {
            admin.post("/api/projects", json!({ "key": key, "name": key })).await;
        }

        for summary in ["Sync me", "Old work"] {
            admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await;
        }

        admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;

        Self { app, admin, gitlab }
    }

    pub fn connection(&self) -> Value {
        json!({ "baseUrl": self.gitlab.url, "token": TOKEN })
    }

    /// Connected to the stand-in, and project 7 to WEB, read once.
    pub async fn connected() -> Self {
        let mut lab = Self::start().await;
        lab.admin.put("/api/m/gitlab/connection", lab.connection()).await;
        lab.connect("WEB", 7).await;

        lab
    }

    /// Connects project `remote` of GitLab to `project` and waits until it was read; answers its id here.
    pub async fn connect(&mut self, project: &str, remote: i64) -> i64 {
        self.admin.post(&format!("/api/m/gitlab/projects/{project}/repositories"), json!({ "remoteId": remote })).await;
        let id = self.repo(remote);
        self.first_read(id).await;

        id
    }

    /// Waits until the first read of a project just connected, which nobody waits for, has ended, and the
    /// projects may be read again.
    pub async fn first_read(&self, id: i64) {
        let until = Instant::now() + Duration::from_secs(20);
        let waiting = format!("SELECT count(*) FROM gh_repo WHERE id = {id} AND last_synced_at IS NULL AND sync_error IS NULL");

        while self.one(&waiting) == 1 || hub_mod_gitlab::at_work(&self.app) {
            assert!(Instant::now() < until, "the first read of {id} ends");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn repo(&self, remote: i64) -> i64 {
        self.one(&format!("SELECT repo_id FROM gl_project WHERE remote_id = {remote}"))
    }

    /// The number a query answers.
    pub fn one(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
    }

    /// The text a query answers, "" for none.
    pub fn text(&self, sql: &str) -> String {
        self.app
            .read(|connection| Ok(connection.query_row(sql, [], |row| row.get::<_, Option<String>>(0))?))
            .unwrap_or_else(|error| panic!("{sql}: {}", error.message))
            .unwrap_or_default()
    }

    pub fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute(sql, [])?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    /// Reads every connected project once, as the module does on its timer.
    pub async fn poll(&self) {
        self.poll_within(Limits::LONG).await;
    }

    pub async fn poll_within(&self, limits: Limits) {
        let app = self.app.clone();
        tokio::task::spawn_blocking(move || hub_mod_gitlab::poll(&app, limits)).await.unwrap();
    }

    pub async fn code(&mut self, project: &str) -> Value {
        self.admin.get(&format!("/api/m/github/projects/{project}")).await
    }

    /// The name of the status of an issue.
    pub async fn status(&mut self, key: &str) -> String {
        let id = self.admin.get(&format!("/api/issues/{key}")).await["statusId"].as_i64().unwrap();

        self.text(&format!("SELECT name FROM status WHERE id = {id}"))
    }
}
