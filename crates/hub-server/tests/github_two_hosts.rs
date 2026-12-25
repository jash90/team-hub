//! The code tables with repositories of two hosts in them (TEAM-219): a project of GitLab named as a
//! repository on GitHub stands next to it on every page, and nothing that reads GitHub, writes to
//! it, hands out its tokens or takes its deliveries touches it.

mod common;

use axum::http::{Method, StatusCode};
use common::github::Hub;
use hub_app::{Actor, App};
use hub_core::dev::{CodeHost, PrState};
use hub_mod_github::actions::run_actions;
use hub_mod_github::drift::recompute_drift;
use hub_mod_github::ingest::{project_keys, upsert_branch, upsert_commits, upsert_pr, Action, CommitAuthor, NewCommit, NewPull};
use hub_mod_github::model::GithubTrigger;
use serde_json::{json, Value};

/// The installation of the app organization 1 claims; it reaches acme/web on GitHub.
const INSTALLATION: i64 = 5;

/// A project of GitLab as the tables hold it.
#[derive(Clone, Copy)]
struct OnGitlab {
    repo: i64,
    pull: i64,
}

/// Merge request !5 of acme/web on GitLab: the number, the head commit and the author that pull
/// request #5 of acme/web on the stand-in GitHub has as well.
fn merge_request<'a>(title: &'a str, body: &'a str, state: PrState) -> NewPull<'a> {
    NewPull {
        number: 5,
        title,
        body,
        state,
        draft: false,
        author: Some("octocat"),
        head_ref: "gitlab-work",
        head_sha: Some("s5"),
        base_ref: "main",
        url: None,
        additions: None,
        deletions: None,
        created_at: None,
        updated_at: None,
        merged_at: None,
        closed_at: None,
    }
}

/// Connects acme/web of GitLab to `project`, with a merge request, a branch and a commit of `issue`.
fn connect_gitlab(app: &App, project: &str, issue: &str) -> OnGitlab {
    app.write(Actor::system("GitLab"), |tx| {
        tx.execute(
            "INSERT INTO gh_repo (project_id, owner, name, created_at, host, web_url)
             SELECT id, 'acme', 'web', ?2, 'gitlab', 'https://gitlab.example/acme/web' FROM project WHERE key = ?1",
            (project, &tx.now),
        )?;
        let repo = tx.last_insert_rowid();
        let keys = project_keys(tx, 1)?;
        let (title, body) = (format!("{issue} On GitLab"), format!("Partial: {issue} — the docs are left"));
        let pull = upsert_pr(tx, repo, "acme/web", &merge_request(&title, &body, PrState::Open), &keys)?;
        upsert_branch(tx, repo, "acme/web", &format!("feature/{issue}-sync"), Some("s5"), &tx.now, &keys)?;
        let message = format!("{issue} on GitLab");
        let commit = NewCommit { sha: "g1", message: &message, url: None, at: tx.now.clone(), author: CommitAuthor::default() };
        upsert_commits(tx, repo, "acme/web", &[commit], &keys)?;
        recompute_drift(tx, &pull.issues)?;

        Ok(OnGitlab { repo, pull: pull.id })
    })
    .unwrap()
}

/// What the tables hold of a GitLab repository, to see that nothing changed it.
fn stored(app: &App, gitlab: OnGitlab) -> String {
    app.read(|connection| {
        Ok(connection.query_row(
            "SELECT json_array(r.default_branch, r.last_synced_at, r.last_event_at, r.sync_error, r.pulls_backfilled,
                    (SELECT json_group_array(json_array(title, state, review, checks, commented, rules_ran, updated_at)) FROM gh_pr WHERE repo_id = r.id),
                    (SELECT json_group_array(json_array(name, sha, deleted, updated_at)) FROM gh_branch WHERE repo_id = r.id),
                    (SELECT json_group_array(sha) FROM gh_commit WHERE repo_id = r.id),
                    (SELECT count(*) FROM gh_ref WHERE kind = 'pr' AND ref_id = ?2))
             FROM gh_repo r WHERE r.id = ?1",
            (gitlab.repo, gitlab.pull),
            |row| row.get(0),
        )?)
    })
    .unwrap()
}

/// Two projects with an issue each. WEB has acme/web of GitLab, connected first, and acme/web of
/// GitHub, which the app reaches and has read; LAB has acme/web of GitLab alone.
async fn two_hosts() -> (Hub, OnGitlab, OnGitlab) {
    let mut hub = Hub::start().await;

    for key in ["WEB", "LAB"] {
        hub.admin.post("/api/projects", json!({ "key": key, "name": key })).await;
        hub.admin.post("/api/issues", json!({ "projectKey": key, "summary": "Sync me" })).await;
    }

    let web = connect_gitlab(&hub.app, "WEB", "WEB-1");
    let lab = connect_gitlab(&hub.app, "LAB", "LAB-1");
    hub.register().await;
    hub.claim(INSTALLATION).await;
    hub.connect("WEB", "acme/web").await;
    hub.github.forget_calls();

    (hub, web, lab)
}

impl Hub {
    fn project(&self, key: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = ?1", [key], |row| row.get(0))?)).unwrap()
    }

    /// The id of acme/web on GitHub.
    fn github_repo(&self) -> i64 {
        self.app.read(|connection| Ok(connection.query_row("SELECT id FROM gh_repo WHERE host = 'github'", [], |row| row.get(0))?)).unwrap()
    }

    /// Delivers an event about acme/web to the app's webhook, as GitHub does for the installation.
    async fn about_web(&mut self, event: &str, mut payload: Value) -> String {
        payload["installation"] = json!({ "id": INSTALLATION });
        payload["repository"] = json!({ "full_name": "acme/web" });

        self.event(event, payload).await
    }

    async fn status(&mut self, key: &str) -> String {
        let issue = self.admin.get(&format!("/api/issues/{key}")).await;
        let project = self.admin.get(&format!("/api/projects/{}", key.split('-').next().unwrap())).await;
        let status = project["statuses"].as_array().unwrap().iter().find(|status| status["id"] == issue["statusId"]).unwrap();

        status["name"].as_str().unwrap().to_string()
    }
}

/// The host of each of `rows`.
fn hosts(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|row| row["host"].as_str().unwrap()).collect()
}

fn of_host<'a>(rows: &'a Value, host: &str) -> &'a Value {
    rows.as_array().unwrap().iter().find(|row| row["host"] == host).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn repositories_of_both_hosts_are_shown_with_their_host_and_their_own_addresses() {
    let (mut hub, _, _) = two_hosts().await;

    // GitHub's come first on the project's page, though GitLab's was connected before it.
    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    assert_eq!(hosts(&code["repos"]), ["github", "gitlab"], "{code}");
    assert!(code["repos"].as_array().unwrap().iter().all(|repo| repo["fullName"] == "acme/web"), "{code}");
    assert_eq!((&code["repos"][1]["openPrs"], &code["repos"][1]["branches"]), (&json!(1), &json!(1)));
    let request = of_host(&code["pulls"], "gitlab");
    assert_eq!((&request["number"], &request["url"]), (&json!(5), &json!("https://gitlab.example/acme/web/-/merge_requests/5")));
    let pull = of_host(&code["pulls"], "github");
    assert_eq!((&pull["number"], &pull["url"]), (&json!(5), &json!("https://github.com/acme/web/pull/5")));

    // An issue has the code of both, and offers to make a branch on GitHub alone.
    let issue = hub.admin.get("/api/issues/WEB-1").await;
    let panel = &issue["panels"]["github"];
    assert_eq!(of_host(&panel["prs"], "gitlab")["url"], "https://gitlab.example/acme/web/-/merge_requests/5");
    assert_eq!(of_host(&panel["branches"], "gitlab")["url"], "https://gitlab.example/acme/web/-/tree/feature/WEB-1-sync");
    assert_eq!(of_host(&panel["branches"], "github")["url"], "https://github.com/acme/web/tree/feature/WEB-1-sync");
    assert_eq!(of_host(&panel["commits"], "gitlab")["url"], "https://gitlab.example/acme/web/-/commit/g1");
    assert_eq!(of_host(&panel["commits"], "github")["url"], "https://github.com/acme/web/commit/c1");
    assert_eq!(panel["repos"], json!([{ "id": hub.github_repo(), "fullName": "acme/web" }]));
    assert_eq!(panel["canCreateBranch"], true);
    assert_eq!(panel["remaining"], json!(["!5: the docs are left"]), "a merge request is written as GitLab writes it");
    let mut badges = hosts(&issue["ext"]["github"]["prs"]);
    badges.sort_unstable();
    assert_eq!(badges, ["github", "gitlab"], "a board card says where each one is");

    // With GitLab alone the code still shows, and there is nothing to make a branch in.
    let issue = hub.admin.get("/api/issues/LAB-1").await;
    let panel = &issue["panels"]["github"];
    assert_eq!((hosts(&panel["prs"]), &panel["repos"], &panel["canCreateBranch"]), (vec!["gitlab"], &json!([]), &json!(false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_github_delivery_is_about_the_repository_on_github_alone() {
    let (mut hub, web, lab) = two_hosts().await;
    let before = (stored(&hub.app, web), stored(&hub.app, lab));
    let pull = |title: &str| {
        json!({ "number": 5, "title": title, "state": "open", "user": { "login": "octocat" }, "head": { "ref": "feature/sync", "sha": "s5" },
                "base": { "ref": "trunk" }, "html_url": "https://github.com/acme/web/pull/5", "updated_at": "2026-12-01T10:00:00Z" })
    };

    // A pull request, its review, the checks of a commit both have, and a branch both have.
    hub.about_web("pull_request", json!({ "action": "edited", "pull_request": pull("WEB-1 Renamed") })).await;
    let review = json!({ "id": 9, "state": "approved", "user": { "login": "b" }, "submitted_at": "2026-12-01T10:00:00Z" });
    hub.about_web("pull_request_review", json!({ "action": "submitted", "review": review, "pull_request": pull("WEB-1 Renamed") })).await;
    assert_eq!(hub.about_web("status", json!({ "sha": "s5", "state": "failure" })).await, "checks failing");
    let gone = json!({ "ref": "refs/heads/feature/WEB-1-sync", "deleted": true });
    assert_eq!(hub.about_web("push", gone).await, "branch feature/WEB-1-sync deleted");

    let code = hub.admin.get("/api/m/github/projects/WEB").await;
    let pull_5 = of_host(&code["pulls"], "github");
    assert_eq!(
        (pull_5["title"].as_str(), pull_5["review"].as_str(), pull_5["checks"].as_str()),
        (Some("WEB-1 Renamed"), Some("approved"), Some("failing"))
    );
    assert!(code["repos"][0]["lastEventAt"].is_string() && code["repos"][1]["lastEventAt"].is_null(), "{code}");
    assert_eq!(hosts(&hub.admin.get("/api/issues/WEB-1").await["panels"]["github"]["branches"]), ["gitlab"]);
    assert_eq!((stored(&hub.app, web), stored(&hub.app, lab)), before);

    // Without the one on GitHub, GitHub speaks of a repository nobody connected.
    let repo = hub.github_repo();
    hub.admin.delete(&format!("/api/m/github/repos/{repo}")).await;
    let outcome = hub.about_web("push", json!({ "ref": "refs/heads/WEB-1-more", "after": "s6", "created": true, "commits": [] })).await;
    assert_eq!(outcome, "ignored: this repository is not connected to a project");
    assert_eq!((stored(&hub.app, web), stored(&hub.app, lab)), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_on_another_host_is_neither_polled_nor_synchronised_nor_removed_as_one_of_github() {
    let (mut hub, web, lab) = two_hosts().await;
    let before = (stored(&hub.app, web), stored(&hub.app, lab));

    let polled: Vec<i64> = hub.app.read(hub_mod_github::model::repos_to_poll).unwrap().into_iter().map(|repo| repo.id).collect();
    assert_eq!(polled, [hub.github_repo()]);

    for gitlab in [web, lab] {
        let path = format!("/api/m/github/repos/{}", gitlab.repo);
        assert_eq!(hub.admin.refused(Method::POST, &format!("{path}/sync"), Some(json!({}))).await, StatusCode::NOT_FOUND);
        assert_eq!(hub.admin.refused(Method::DELETE, &path, None).await, StatusCode::NOT_FOUND);
    }

    // Even handed to the synchronisation itself, it is not read from the GitHub repository of its
    // name, and the refusal is not written to it as GitHub's.
    let project = hub.project("WEB");
    let listed = hub.app.read(|connection| hub_mod_github::model::project_repos(connection, project)).unwrap();
    let on_gitlab = listed.into_iter().find(|repo| repo.host == CodeHost::Gitlab).unwrap();
    let app = hub.app.clone();
    assert!(!hub.app.read(|connection| hub_mod_github::client::can_call(connection, &on_gitlab)).unwrap());
    let client = tokio::task::spawn_blocking(move || hub_mod_github::client::GithubClient::for_repo(&app, &on_gitlab).err()).await.unwrap();
    assert!(client.is_some(), "no token of GitHub's is made for it");

    assert!(hub.github.calls().is_empty(), "{:?}", hub.github.calls());
    assert_eq!((stored(&hub.app, web), stored(&hub.app, lab)), before);
}

/// The installation reaches acme/web on GitHub, and LAB has acme/web of GitLab: a token for the
/// first would let LAB's runner into a repository nobody connected to LAB.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_is_given_no_token_of_github_for_a_repository_on_another_host() {
    let (mut hub, _, _) = two_hosts().await;
    let (web, lab) = (hub.project("WEB"), hub.project("LAB"));
    let minted = hub.github.state().tokens_minted;

    let reached = |project| hub.app.read(|connection| hub.app.repository_reachable(connection, project, "acme/web")).unwrap();
    assert_eq!((reached(web), reached(lab)), (true, false));
    let app = hub.app.clone();
    let (token, branches) = tokio::task::spawn_blocking(move || {
        (app.repository_token(lab, "acme/web").map_err(|error| error.message), app.repository_branches(lab, "acme/web").map_err(|error| error.message))
    })
    .await
    .unwrap();
    assert_eq!((token, branches), (Ok(None), Ok(None)));

    // What forms offer to work in, and what the desktop app clones.
    let offered = hub.admin.get("/api/projects/WEB/repositories").await;
    assert_eq!(offered.as_array().unwrap().len(), 1, "{offered}");
    assert_eq!(offered[0]["defaultBranch"], "trunk", "the one on GitHub");
    assert_eq!(hub.admin.get("/api/projects/LAB/repositories").await, json!([]));

    // An agent's run: the shared runner that would take it gets nothing, and the run says why.
    hub.admin.put("/api/me/keys/anthropic_api_key", json!({ "value": "sk-ant-admin-0001" })).await;
    let token = hub.admin.post("/api/me/tokens", json!({ "name": "runner" })).await["token"].as_str().unwrap().to_string();
    let mut cloud = common::Client::new(hub.admin.router.clone());
    cloud.bearer = Some(token);
    let beat = json!({ "runnerId": "cloud-1", "name": "Cloud 1", "kinds": ["implement"], "version": "0.1.0", "interactive": false, "shared": true });
    cloud.post("/api/m/agents/runners/heartbeat", beat).await;
    let run =
        hub.admin.post("/api/m/agents/issues/LAB-1/runs", json!({ "kind": "implement", "repo": "acme/web", "onRunner": "cloud-1" })).await;
    let claim = json!({ "runnerId": "cloud-1", "kinds": ["implement"] });
    assert_eq!(cloud.refused(Method::POST, "/api/m/agents/runs/claim", Some(claim)).await, StatusCode::CONFLICT);
    let ended = hub.admin.get(&format!("/api/m/agents/runs/{}", run["id"])).await;
    assert_eq!(ended["run"]["state"], "failed", "{ended}");
    assert!(ended["run"]["summary"].as_str().unwrap().contains("No GitHub App installation reaches"), "{ended}");

    // The Tests settings take it no more than any repository the app does not reach.
    let (status, body) = hub.admin.send(Method::PUT, "/api/m/e2e/projects/LAB/settings", Some(json!({ "repo": "acme/web" }))).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("repo_unreachable")), "{body}");
    hub.admin.put("/api/m/e2e/projects/LAB/settings", json!({ "repo": "acme/web", "ownRunnersOnly": true })).await;
    assert_eq!(hub.admin.get("/api/m/e2e/projects/LAB/branches").await["available"], false);

    assert_eq!(hub.github.state().tokens_minted, minted, "nothing is asked of the app");
    assert!(hub.github.calls().is_empty(), "{:?}", hub.github.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_written_to_github_for_a_repository_on_another_host() {
    let (mut hub, web, lab) = two_hosts().await;
    // The administrator linked a GitHub account: what they send there would go in their name.
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let admin = hub.admin.get("/api/issues/WEB-1").await["reporterId"].as_i64().unwrap();
    let before = (stored(&hub.app, web), stored(&hub.app, lab));
    hub.github.forget_calls();

    for gitlab in [web, lab] {
        for (method, path, body) in [
            (Method::GET, "", None),
            (Method::GET, "/files", None),
            (Method::GET, "/conversation", None),
            (Method::POST, "/comments", Some(json!({ "body": "Looks good" }))),
            (Method::POST, "/reviews", Some(json!({ "event": "APPROVE", "headSha": "s5" }))),
            (Method::POST, "/merge", Some(json!({ "method": "squash", "headSha": "s5", "deleteBranch": true }))),
            (Method::POST, "/state", Some(json!({ "open": false }))),
        ] {
            let status = hub.admin.refused(method.clone(), &format!("/api/m/github/pulls/{}{path}", gitlab.pull), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }

    // A branch or a pull request in it, asked for by its id.
    for (key, gitlab) in [("WEB-1", web), ("LAB-1", lab)] {
        for (path, body) in [("branch", json!({ "repoId": gitlab.repo })), ("pull-request", json!({ "repoId": gitlab.repo, "head": "feature/sync" }))] {
            let (status, answer) = hub.admin.send(Method::POST, &format!("/api/m/github/issues/{key}/{path}"), Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{key} {path}: {answer}");
            assert_eq!(answer["error"]["message"], "That repository is not connected to this issue's project");
        }
    }

    // Files team-hub wrote itself: LAB has no such repository on GitHub, so nobody takes them.
    let request = hub_app::FilesPullRequest {
        repo: "acme/web".to_string(),
        parent: "explored-commit".to_string(),
        base: None,
        branch: "team-hub/exploration-15-scenarios".to_string(),
        fallback_branch: "team-hub/exploration-15-scenarios-7".to_string(),
        message: "Add the e2e tests".to_string(),
        title: "e2e scenarios".to_string(),
        body: "Verified on a runner.".to_string(),
        files: vec![("e2e/tests/a.e2e.ts".to_string(), "test('a', async () => {});\n".to_string())],
        as_user: Some(admin),
        confined: false,
    };
    let (app, project) = (hub.app.clone(), hub.project("LAB"));
    let opened = tokio::task::spawn_blocking(move || app.open_files_pull_request(project, &request).map_err(|error| error.message)).await.unwrap();
    assert_eq!(opened, Ok(None));

    assert!(hub.github.calls().is_empty(), "{:?}", hub.github.calls());
    assert_eq!((stored(&hub.app, web), stored(&hub.app, lab)), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_on_github_is_connected_next_to_one_of_its_name_on_another_host() {
    let mut hub = Hub::start().await;

    for key in ["WEB", "LAB"] {
        hub.admin.post("/api/projects", json!({ "key": key, "name": key })).await;
        hub.admin.post("/api/issues", json!({ "projectKey": key, "summary": "Sync me" })).await;
    }

    connect_gitlab(&hub.app, "LAB", "LAB-1");
    // What is suggested is a repository on GitHub, and the app reaches none yet.
    assert_eq!(hub.admin.get("/api/m/github/projects/LAB/repo-suggestions").await, json!([]));

    let code = hub.connect("LAB", "Acme/Web").await;
    assert_eq!(hosts(&code["repos"]), ["github", "gitlab"], "{code}");
    assert_eq!(hub.admin.get("/api/m/github/projects/LAB/repo-suggestions").await, json!(["Acme/Web"]));

    // On GitHub it is still connected once.
    let (status, refused) = hub.admin.send(Method::POST, "/api/m/github/projects/WEB/repos", Some(json!({ "fullName": "acme/web" }))).await;
    assert_eq!((status, refused["error"]["message"].as_str()), (StatusCode::CONFLICT, Some("acme/web is already connected to project LAB")));
}

#[tokio::test(flavor = "multi_thread")]
async fn my_pull_requests_are_those_of_my_github_login_on_github() {
    let (mut hub, _, _) = two_hosts().await;
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE user SET github_login = 'octocat' WHERE email = 'admin@example.com'", [])?)).unwrap();

    let dashboard = hub.admin.get("/api/dashboard").await;
    assert_eq!(hosts(&dashboard["ext"]["github"]["pulls"]), ["github"], "octocat on GitLab may be somebody else: {dashboard}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_on_one_host_waits_for_what_is_still_open_on_the_other() {
    let (mut hub, web, _) = two_hosts().await;
    let issue = hub.admin.get("/api/issues/WEB-1").await["id"].as_i64().unwrap();
    let merged = json!({ "number": 5, "title": "WEB-1 Sync me", "state": "closed", "merged": true, "user": { "login": "octocat" },
                         "head": { "ref": "feature/sync", "sha": "s5" }, "base": { "ref": "trunk" }, "updated_at": "2026-12-01T10:00:00Z" });
    let before = hub.status("WEB-1").await;
    hub.about_web("pull_request", json!({ "action": "closed", "pull_request": merged })).await;
    assert_eq!(hub.status("WEB-1").await, before, "!5 is still open on GitLab");

    // The merge request goes in too: the project's rule finishes the issue, and its history says where.
    hub.app
        .write(Actor::system("GitLab"), |tx| {
            let keys = project_keys(tx, 1)?;
            upsert_pr(tx, web.repo, "acme/web", &merge_request("WEB-1 On GitLab", "", PrState::Merged), &keys)
        })
        .unwrap();
    let rule = Action::Rule { issue_id: issue, trigger: GithubTrigger::PrMerged, closes: false };
    assert_eq!(run_actions(&hub.app, CodeHost::Gitlab, vec![rule]), ["WEB-1 moved (pr_merged)"]);
    assert_eq!(hub.status("WEB-1").await, "Done");
    let issue = hub.admin.get("/api/issues/WEB-1").await;
    let labels: Vec<&Value> =
        issue["changes"].as_array().unwrap().iter().filter(|change| change["field"] == "status").map(|change| &change["actorLabel"]).collect();
    assert_eq!(labels, ["GitLab"], "{issue}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_on_another_host_is_a_persons_by_their_email_and_never_by_their_github_login() {
    let (mut hub, _, _) = two_hosts().await;
    let (_, anna) = hub.admin.member("Anna Nowak", "anna@example.com").await;
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE user SET github_login = 'octocat' WHERE id = ?1", [anna])?)).unwrap();
    let issue = hub.admin.get("/api/issues/WEB-1").await;
    let (issue_id, admin) = (issue["id"].as_i64().unwrap(), issue["reporterId"].clone());
    let says = |body: &str, email: &str| Action::Smart {
        issue_id,
        command: hub_core::smart_commits::SmartCommand::Comment(body.to_string()),
        author: CommitAuthor { name: Some("Mona".to_string()), login: Some("octocat".to_string()), email: Some(email.to_string()) },
    };

    run_actions(&hub.app, CodeHost::Github, vec![says("one", "nobody@example.com")]);
    run_actions(&hub.app, CodeHost::Gitlab, vec![says("two", "nobody@example.com"), says("three", "admin@example.com")]);

    let issue = hub.admin.get("/api/issues/WEB-1").await;
    let written = |body: &str| {
        let comment = issue["comments"].as_array().unwrap().iter().find(|comment| comment["body"] == body).unwrap();
        (comment["authorId"].clone(), comment["authorLabel"].clone())
    };
    assert_eq!(written("one").0, json!(anna), "their login on GitHub");
    assert_eq!(written("two"), (Value::Null, json!("GitLab · octocat")));
    assert_eq!(written("three").0, admin);
}
