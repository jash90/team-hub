//! A person's own GitHub account reaches further than one organization, and a session the identity
//! provider of an organization let in (TEAM-220, `AuthUser::confined`) does not: what such a session,
//! or a run it asked for, does on GitHub as the person stays within the repositories an installation of
//! the project's organization reaches. A trip to GitHub ends in the browser session and the
//! organization it started in. Nothing makes such a session yet, so the tests put it in the database.

mod common;

use axum::http::{Method, StatusCode};
use common::github::{branch, parameter, Hub, APP_EVENTS, WEBHOOK_SECRET};
use common::identity::{identify, let_in};
use common::{join_org, other_org, Client};
use serde_json::{json, Value};

/// The installation of the app organization 1 claims; it reaches acme/web and not acme/api.
const INSTALLATION: i64 = 5;
/// What the person's own linked token sends with every call.
const HERS: &str = "Bearer ghu_user";
const NOT_REACHED: &str = "No GitHub App installation of this organization reaches acme/api";

/// Mia is a member of organization 1 who linked her GitHub account: `mia` came in with her password,
/// `inside` is her too, let in by the organization's identity provider.
struct Scene {
    hub: Hub,
    mia: Client,
    inside: Client,
}

/// Project WEB with acme/web, which the claimed installation reaches, acme/api, connected by its name
/// alone, and issue WEB-1.
async fn scene() -> Scene {
    let mut hub = Hub::start().await;
    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    hub.connect("WEB", "acme/web").await;
    hub.connect("WEB", "acme/api").await;
    hub.register().await;
    hub.claim(INSTALLATION).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Sync me" })).await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");
    identify(&hub.app, 1, mia_id);
    let inside = let_in(&hub.app, &mia.router, 1, mia_id).await;

    Scene { hub, mia, inside }
}

/// The status and message of an answer.
async fn said(client: &mut Client, path: &str, body: Value) -> (StatusCode, String) {
    let (status, answer) = client.send(Method::POST, path, Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

/// The Authorization header of each call that changed something on GitHub.
fn sent_with(hub: &Hub) -> Vec<String> {
    hub.github.calls().into_iter().filter(|call| call.method != "GET").map(|call| call.authorization).collect()
}

fn count(hub: &Hub, sql: &str) -> i64 {
    hub.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// A runner of the person's own, `runner`, that works with an API token made in `session`.
async fn own_runner(session: &mut Client, runner: &str) -> Client {
    let token = session.post("/api/me/tokens", json!({ "name": runner })).await["token"].as_str().expect("a token").to_string();
    let mut client = Client::new(session.router.clone());
    client.bearer = Some(token);
    let beat = json!({ "runnerId": runner, "name": runner, "kinds": ["implement"], "version": "0.1.0", "interactive": false });
    client.post("/api/m/agents/runners/heartbeat", beat).await;

    client
}

/// A run of WEB-1 in acme/web that `requester` asked for and `runner` holds.
async fn held_run(requester: &mut Client, runner: &mut Client, runner_id: &str) -> i64 {
    let run = requester.post("/api/m/agents/issues/WEB-1/runs", json!({ "kind": "implement", "repo": "acme/web", "onRunner": runner_id })).await;
    let claimed = runner.post("/api/m/agents/runs/claim", json!({ "runnerId": runner_id, "kinds": ["implement"] })).await;
    assert_eq!(claimed["run"]["id"], run["id"], "{claimed}");

    run["id"].as_i64().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confined_runs_pull_request_is_the_persons_only_where_an_installation_reaches() {
    let Scene { mut hub, mut mia, mut inside } = scene().await;
    let mut her_box = own_runner(&mut mia, "box").await;
    let mut planted = own_runner(&mut inside, "planted").await;
    let repos = hub.admin.get("/api/m/github/projects/WEB").await["repos"].clone();
    let id_of = |name: &str| repos.as_array().unwrap().iter().find(|repo| repo["fullName"] == name).unwrap()["id"].clone();
    let (reached, by_name) = (id_of("acme/web"), id_of("acme/api"));

    let passwords = held_run(&mut mia, &mut her_box, "box").await;
    let asked_inside = held_run(&mut inside, &mut her_box, "box").await;
    let taken_inside = held_run(&mut mia, &mut planted, "planted").await;

    // The run's repository says nothing about where its pull request goes: the caller names that.
    for (number, (caller, run, confined, case)) in [
        (her_box.clone(), passwords, false, "her password's runner, with her password's run"),
        (mia.clone(), passwords, false, "her browser, signed in with the password"),
        (her_box.clone(), asked_inside, true, "her password's runner, with a run the provider's session asked for"),
        (planted.clone(), taken_inside, true, "a runner of the provider's session, with the run it took"),
        (inside.clone(), passwords, true, "the provider's session, with her password's run"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut caller = caller;
        let heads = [format!("web-1-reached-{number}"), format!("web-1-by-name-{number}")];
        hub.github.state().repository.branches.extend(heads.iter().map(|head| branch(head, &format!("sha-{head}"))));

        hub.github.forget_calls();
        let pull = json!({ "repoId": reached, "head": heads[0], "runId": run });
        assert_eq!(said(&mut caller, "/api/m/github/issues/WEB-1/pull-request", pull).await, (StatusCode::OK, String::new()), "{case}");
        assert_eq!(sent_with(&hub), [HERS], "{case}: as herself where an installation reaches");

        hub.github.forget_calls();
        let pull = json!({ "repoId": by_name, "head": heads[1], "runId": run });
        let answer = said(&mut caller, "/api/m/github/issues/WEB-1/pull-request", pull).await;

        if confined {
            assert_eq!(answer, (StatusCode::CONFLICT, NOT_REACHED.to_string()), "{case}");
            assert!(hub.github.calls().is_empty(), "{case}: {:?}", hub.github.calls());
        } else {
            assert_eq!(answer, (StatusCode::OK, String::new()), "{case}");
            assert_eq!(sent_with(&hub), [HERS], "{case}: as before");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_commits_of_a_confined_run_do_not_name_the_persons_github_account() {
    let Scene { hub: _hub, mut mia, mut inside } = scene().await;
    let mut her_box = own_runner(&mut mia, "box").await;
    let passwords = held_run(&mut mia, &mut her_box, "box").await;
    let asked_inside = held_run(&mut inside, &mut her_box, "box").await;

    for (run, confined) in [(passwords, false), (asked_inside, true)] {
        let author = her_box.post(&format!("/api/m/agents/runs/{run}/git-token"), json!({})).await["commitAuthor"].clone();
        let email = author["email"].as_str().unwrap();

        // GitHub's noreply address holds the account's login; this server's holds nothing of it.
        assert_eq!((email.contains('+'), email.ends_with("@users.noreply.hub.example")), (!confined, confined), "{author}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confined_session_answers_on_a_pull_request_as_the_person_only_where_an_installation_reaches() {
    let Scene { mut hub, mut mia, mut inside } = scene().await;
    // Not her own pull request, which nobody approves.
    let mut pull = hub.github.state().repository.pulls[0].clone();
    pull["user"]["login"] = json!("somebody");
    hub.github.state().repository.pulls[0] = pull.clone();
    let delivered = json!({ "action": "opened", "repository": { "full_name": "acme/web" }, "installation": { "id": INSTALLATION }, "pull_request": pull });
    assert_eq!(hub.event_as("pull_request", &delivered, WEBHOOK_SECRET, APP_EVENTS).await.0, StatusCode::OK);
    let id = hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["id"].as_i64().unwrap();
    let answers = [
        (format!("/api/m/github/pulls/{id}/comments"), json!({ "body": "Looks good" })),
        (format!("/api/m/github/pulls/{id}/reviews"), json!({ "event": "APPROVE", "headSha": "s5" })),
    ];

    for (path, body) in &answers {
        hub.github.forget_calls();
        assert_eq!(said(&mut inside, path, body.clone()).await, (StatusCode::OK, String::new()), "{path}");
        assert_eq!(sent_with(&hub), [HERS], "{path}: her own where an installation reaches");
    }

    // The installation is taken off acme/web on GitHub: connected by its name alone from now on.
    let removed = json!({ "action": "removed", "installation": { "id": INSTALLATION, "account": { "login": "acme", "type": "Organization" }, "repository_selection": "selected", "suspended_at": null },
                          "repositories_added": [], "repositories_removed": [{ "id": 101, "full_name": "acme/web" }] });
    assert_eq!(hub.event("installation_repositories", removed).await, "repositories removed");

    for (path, body) in &answers {
        hub.github.forget_calls();
        let why = "You signed in through your organization, and no GitHub App installation of it reaches acme/web, so comments and reviews there are not sent as you; sign in with a password to send them";
        assert_eq!(said(&mut inside, path, body.clone()).await, (StatusCode::FORBIDDEN, why.to_string()), "{path}");
        assert!(hub.github.calls().is_empty(), "{path}: {:?}", hub.github.calls());

        assert_eq!(said(&mut mia, path, body.clone()).await, (StatusCode::OK, String::new()), "{path}");
        assert_eq!(sent_with(&hub), [HERS], "{path}: with the password as before");
    }

    // Where her password opens nothing, she is not told to sign in with it.
    let required = "INSERT INTO org_sso (org_id, issuer, client_id, updated_at, enabled, required) VALUES (1, 'https://login.example', 'c', '2026-01-01', 1, 1)";
    hub.app.db.write(|tx| Ok(tx.execute(required, [])?)).unwrap();
    for (path, body) in &answers {
        let why = "This organization lets you in only with a company account, and no GitHub App installation of it reaches acme/web, so comments and reviews there are not sent as you; write them on GitHub, or ask an owner to install the app there";
        assert_eq!(said(&mut inside, path, body.clone()).await, (StatusCode::FORBIDDEN, why.to_string()), "{path}");
    }
}

/// Where GitHub sends the browser back to after an authorization, with the value `url` carries.
fn way_back(url: &str) -> String {
    format!("/hooks/github/app/authorized?code=user-code&state={}", parameter(url, "state").unwrap())
}

async fn landed(client: &mut Client, back: &str) -> String {
    client.visit(back).await.1.expect("a redirect")
}

/// Another browser of whoever has this address and the password every member of a test has.
async fn another_browser(client: &Client, email: &str, password: &str) -> Client {
    let mut other = Client::new(client.router.clone());
    other.post("/api/login", json!({ "email": email, "password": password })).await;

    other
}

const LINK_REFUSED: &str = "/settings/profile?error=This%20link%20did%20not%20start%20here";
const CLAIM_REFUSED: &str = "/settings/github?error=This%20connection%20did%20not%20start%20here";

#[tokio::test(flavor = "multi_thread")]
async fn a_github_account_is_linked_only_in_the_session_and_the_organization_that_started_it() {
    let mut hub = Hub::start().await;
    hub.register().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@example.com").await;
    let mut other = another_browser(&mia, "mia@example.com", "long enough").await;
    let mut inside = let_in(&hub.app, &mia.router, 1, mia_id).await;
    let linked = |hub: &Hub| count(hub, "SELECT count(*) FROM gh_user_link");

    // What the provider's session started, and what another browser of hers did, Mia's does not finish.
    for starter in [&mut inside, &mut other] {
        let url = starter.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
        let answer = landed(&mut mia, &way_back(&url)).await;
        assert!(answer.starts_with(LINK_REFUSED), "{answer}");
        assert_eq!(linked(&hub), 0);

        // Nor does that use it up for the session it is of.
        assert_eq!(landed(starter, &way_back(&url)).await, "/settings/profile?github=linked");
        assert_eq!(linked(&hub), 1);
        starter.delete("/api/m/github/me/link").await;
    }

    // The same session in another organization of hers does not finish it either.
    hub.app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other', '2026-01-01')", [])?)).unwrap();
    join_org(&hub.app, 2, mia_id);
    let url = mia.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
    mia.post("/api/session/org", json!({ "orgId": 2 })).await;
    let answer = landed(&mut mia, &way_back(&url)).await;
    assert!(answer.starts_with(LINK_REFUSED), "{answer}");
    assert_eq!(linked(&hub), 0);

    // One an earlier version of the server started says no session: it is started again.
    mia.post("/api/session/org", json!({ "orgId": 1 })).await;
    let url = mia.post("/api/m/github/me/link", json!({})).await["url"].as_str().unwrap().to_string();
    hub.app.db.write(|tx| Ok(tx.execute("UPDATE gh_oauth_state SET session_hash = NULL, org_id = NULL", [])?)).unwrap();
    let answer = landed(&mut mia, &way_back(&url)).await;
    assert!(answer.starts_with(LINK_REFUSED), "{answer}");
    assert_eq!(hub.link(&mut mia).await, "/settings/profile?github=linked");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installation_is_claimed_only_in_the_session_and_the_organization_that_started_it() {
    let mut hub = Hub::start().await;
    hub.register().await;
    hub.github.state().user_installations = vec![INSTALLATION];
    assert_eq!(hub.link(&mut hub.admin.clone()).await, "/settings/profile?github=linked");
    let mut other = another_browser(&hub.admin, "admin@example.com", "correct horse").await;
    let claimed = |hub: &Hub| count(hub, "SELECT count(*) FROM gh_installation WHERE claimed_by IS NOT NULL");
    let setup = format!("/hooks/github/app/setup?installation_id={INSTALLATION}&setup_action=install");

    let url = landed(&mut other, &setup).await;
    let answer = landed(&mut hub.admin, &way_back(&url)).await;
    assert!(answer.starts_with(CLAIM_REFUSED), "{answer}");
    assert_eq!(claimed(&hub), 0);

    // The owner of both organizations started it in the first one, and moved to the second.
    hub.app
        .db
        .write(|tx| {
            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other company', 'other', '2026-01-01')", [])?;
            tx.execute("INSERT INTO org_member (org_id, user_id, role, active, created_at) SELECT 2, id, 'owner', 1, '2026-01-01' FROM user WHERE email = 'admin@example.com'", [])?;
            Ok(())
        })
        .unwrap();
    other.post("/api/session/org", json!({ "orgId": 2 })).await;
    let answer = landed(&mut other, &way_back(&url)).await;
    assert!(answer.starts_with(CLAIM_REFUSED), "{answer}");
    assert_eq!(claimed(&hub), 0);

    // Back where it started, it is claimed for that organization.
    other.post("/api/session/org", json!({ "orgId": 1 })).await;
    assert_eq!(landed(&mut other, &way_back(&url)).await, "/settings/github?installed=acme");
    assert_eq!(count(&hub, "SELECT org_id FROM gh_installation WHERE claimed_by IS NOT NULL"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_is_registered_only_in_the_browser_that_started_it() {
    let mut hub = Hub::start().await;

    // An API token is in no browser session to finish it in.
    let token = hub.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(hub.admin.router.clone()) };
    let why = "The GitHub App is registered in the browser, signed in, not with an API token";
    assert_eq!(said(&mut script, "/api/m/github/app/manifest", json!({ "webUrl": hub.github.url })).await, (StatusCode::FORBIDDEN, why.to_string()));

    let started = hub.admin.post("/api/m/github/app/manifest", json!({ "webUrl": hub.github.url })).await;
    let created = format!("/hooks/github/app/created?code=good&state={}", started["state"].as_str().unwrap());
    let mut other = another_browser(&hub.admin, "admin@example.com", "correct horse").await;

    let answer = landed(&mut other, &created).await;
    assert!(answer.starts_with("/settings/github?error=This%20registration%20did%20not%20start%20here"), "{answer}");
    assert_eq!(landed(&mut hub.admin, &created).await, "/settings/github?app=created");
}

/// Where the setup address leads the browser of `client`, and how many trips to GitHub that started.
async fn set_up(hub: &Hub, client: &mut Client, installation: i64) -> (String, i64) {
    let before = count(hub, "SELECT count(*) FROM gh_oauth_state");
    let answer = landed(client, &format!("/hooks/github/app/setup?installation_id={installation}&setup_action=install")).await;

    (answer, count(hub, "SELECT count(*) FROM gh_oauth_state") - before)
}

/// The address GitHub sends an owner to after installing the app is one anybody can put in a link. In a
/// session the provider let in it notes the installation and no more; the button on the settings page
/// finishes it. The owner's password session goes on to GitHub at once, as it did.
#[tokio::test(flavor = "multi_thread")]
async fn in_a_confined_session_an_installation_is_connected_only_by_the_button() {
    let mut hub = Hub::start().await;
    hub.register().await;
    hub.github.state().user_installations = vec![INSTALLATION];
    // The instance's administrator is served by no such session, so the owner is somebody else.
    let (mut olga, olga_id) = hub.admin.member("Olga Owner", "olga@example.com").await;
    hub.admin.patch(&format!("/api/users/{olga_id}"), json!({ "orgRole": "owner" })).await;
    let mut inside = let_in(&hub.app, &olga.router, 1, olga_id).await;
    let finish = format!("/api/m/github/app/installations/{INSTALLATION}/finish");
    let unfinished = |state: &Value| state["unfinished"].as_array().unwrap().iter().map(|one| (one["installationId"].clone(), one["finishUrl"].clone())).collect::<Vec<_>>();

    // Nothing noted, nothing to finish.
    assert_eq!(said(&mut inside, &finish, json!({})).await.0, StatusCode::NOT_FOUND);

    // Without a linked account it says so, as it does in every session.
    let (answer, started) = set_up(&hub, &mut inside, INSTALLATION).await;
    assert!(answer.starts_with("/settings/github?error=Link%20your%20own%20GitHub%20account"), "{answer}");
    assert_eq!(started, 0);
    let (status, why) = said(&mut inside, &finish, json!({})).await;
    assert!(status == StatusCode::FORBIDDEN && why.starts_with("Link your own GitHub account"), "{status} {why}");

    assert_eq!(hub.link(&mut inside).await, "/settings/profile?github=linked");
    assert_eq!(set_up(&hub, &mut inside, INSTALLATION).await, ("/settings/github".to_string(), 0));
    assert_eq!(count(&hub, "SELECT count(*) FROM gh_installation WHERE claimed_by IS NOT NULL"), 0);
    assert_eq!(unfinished(&inside.get("/api/m/github/app").await), [(json!(INSTALLATION), Value::Null)]);
    let link = format!("/hooks/github/app/setup?installation_id={INSTALLATION}&setup_action=install");
    assert_eq!(unfinished(&olga.get("/api/m/github/app").await), [(json!(INSTALLATION), json!(link))], "with a password as before");

    // The button starts the trip, and GitHub's answer connects it for the organization.
    let url = inside.post(&finish, json!({})).await["url"].as_str().unwrap().to_string();
    assert!(url.starts_with(&format!("{}/login/oauth/authorize?", hub.github.url)), "{url}");
    assert_eq!(landed(&mut inside, &way_back(&url)).await, "/settings/github?installed=acme");
    assert_eq!(count(&hub, "SELECT org_id FROM gh_installation WHERE claimed_by IS NOT NULL"), 1);
    assert_eq!(said(&mut inside, &finish, json!({})).await.0, StatusCode::NOT_FOUND, "finished");

    let (answer, started) = set_up(&hub, &mut olga, 6).await;
    assert!(answer.starts_with(&format!("{}/login/oauth/authorize?", hub.github.url)), "{answer}");
    assert_eq!(started, 1, "a password session goes on to GitHub by itself");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_in_the_browser_finishes_an_installation_of_their_organization() {
    let Scene { mut hub, mut mia, .. } = scene().await;
    let (mut olga, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@other.example").await;
    assert_eq!(Hub::link_with(&hub.github, &mut olga, json!({ "id": 77, "login": "olga" })).await, "/settings/profile?github=linked");
    assert_eq!(Hub::link_with(&hub.github, &mut hub.admin, json!({ "id": 78, "login": "ada" })).await, "/settings/profile?github=linked");
    let finish = "/api/m/github/app/installations/6/finish";
    set_up(&hub, &mut hub.admin.clone(), 6).await;

    let not_an_owner = said(&mut mia, finish, json!({})).await;
    assert_eq!(not_an_owner.0, StatusCode::FORBIDDEN, "{}", not_an_owner.1);
    let token = hub.admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(hub.admin.router.clone()) };
    let why = "Connect an installation in the browser, signed in, not with an API token";
    assert_eq!(said(&mut script, finish, json!({})).await, (StatusCode::FORBIDDEN, why.to_string()));
    assert_eq!(said(&mut olga, finish, json!({})).await.0, StatusCode::NOT_FOUND, "another organization's note");
    assert!(hub.admin.post(finish, json!({})).await["url"].is_string());
}
