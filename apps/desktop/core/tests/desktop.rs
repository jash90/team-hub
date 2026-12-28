//! The whole core against a fake team-hub, real git repositories and the fake agent:
//! connection and offline copy, the life of a thread, the runner's side of the runs contract,
//! and the rule that nothing leaves without a click.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use hub_desktop_core::commands;
use hub_desktop_core::config::{self, Paths};
use hub_desktop_core::model::{AppEvent, EventKind, NewThread, ProposalKind, ProposalState, ThreadKind, ThreadOrigin, ThreadState};
use hub_desktop_core::{CoreError, Desktop};
use serde_json::{json, Value};
use support::{git, open, open_in, repo, write, Bench, FakeHub, TOKEN};

fn new_thread(key: &str, kind: ThreadKind, instructions: &str) -> NewThread {
    NewThread { issue_key: key.to_string(), kind, instructions: instructions.to_string(), model: None, repo_id: None, branch: None }
}

async fn start(bench: &Bench, key: &str, kind: ThreadKind, instructions: &str) -> i64 {
    let new = new_thread(key, kind, instructions);

    bench.desktop.run(move |core| core.start_thread(&new)).await.unwrap().id
}

async fn ready(label: &str) -> (Bench, FakeHub, support::Repo) {
    ready_with(label, |_| {}).await
}

/// `ready`, with something of the options changed first.
async fn ready_with(label: &str, change: impl FnOnce(&mut hub_desktop_core::OpenOptions)) -> (Bench, FakeHub, support::Repo) {
    let hub = FakeHub::start().await;
    let bench = support::open_with(support::TempDir::new(label), change);
    let repo = repo(label);

    bench.connect(&hub).await;
    bench.map(&repo).await;

    (bench, hub, repo)
}

fn texts(events: &[Value], kind: &str) -> Vec<String> {
    events.iter().filter(|event| event["kind"] == kind).map(|event| event["text"].as_str().unwrap_or_default().to_string()).collect()
}

fn files_under(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();

    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            found.extend(files_under(&entry.path()));
        } else {
            found.push(entry.path());
        }
    }

    found
}

// ---------- settings ----------

/// TEAM-123: at the next start the tray menu and the first dialogs come before the interface.
#[tokio::test(flavor = "multi_thread")]
async fn the_language_the_interface_said_is_there_at_the_next_start() {
    let bench = open("language");
    let paths = Paths::under(bench.data.path());
    let shown = bench.desktop.core().settings();

    assert_eq!(shown.language, None, "nothing was said yet");

    bench.desktop.core().set_language("pl").unwrap();
    // The settings page saves whole what it read before.
    commands::invoke(&bench.desktop, "save_settings", serde_json::to_value(&shown).unwrap()).await.unwrap();

    assert_eq!(bench.desktop.core().settings().language.as_deref(), Some("pl"));
    assert_eq!(config::load_settings(&paths).unwrap().language.as_deref(), Some("pl"));

    // A word this version does not know costs none of the other settings.
    bench.desktop.core().set_language("tlh").unwrap();

    assert_eq!(config::load_settings(&paths).unwrap().runner_id, shown.runner_id);
}

// ---------- connection ----------

#[tokio::test(flavor = "multi_thread")]
async fn the_token_lives_in_the_keychain_and_in_no_file() {
    let hub = FakeHub::start().await;
    let bench = open("token");
    let url = hub.url.clone();
    let refused = bench.desktop.run(move |core| core.connect(&url, "th_wrong")).await.unwrap_err();

    assert!(refused.to_string().contains("did not accept"), "{refused}");

    bench.connect(&hub).await;

    let status = bench.desktop.run(|core| Ok(core.status())).await.unwrap();

    assert!(status.online && status.has_token);
    assert_eq!(status.user.unwrap().name, "Ada Nowak");
    assert_eq!(status.server_url.as_deref(), Some(hub.url.as_str()));

    use hub_desktop_core::secrets::Keychain;

    assert_eq!(bench.keychain.get("api-token").unwrap().unwrap().expose(), TOKEN);

    bench.desktop.run(|core| core.dashboard()).await.unwrap();

    for file in files_under(bench.data.path()) {
        let bytes = std::fs::read(&file).unwrap();

        assert!(!bytes.windows(TOKEN.len()).any(|window| window == TOKEN.as_bytes()), "the token is in {}", file.display());
    }

    let json = serde_json::to_string(&bench.desktop.run(|core| Ok((core.status(), core.settings()))).await.unwrap()).unwrap();

    assert!(!json.contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_with_a_password_makes_the_app_a_token_and_keeps_the_password_nowhere() {
    use hub_desktop_core::secrets::Keychain;

    let hub = FakeHub::start().await;
    let bench = open("password");

    // A wrong password is the server's refusal, and connects nothing.
    let url = hub.url.clone();
    let refused = bench.desktop.run(move |core| core.sign_in(&url, support::EMAIL, "not it")).await.unwrap_err();
    assert!(refused.to_string().contains("Wrong e-mail or password"), "{refused}");
    assert!(bench.desktop.run(|core| core.sign_in("http://127.0.0.1:1", " ", "")).await.is_err());
    assert_eq!((bench.keychain.get("api-token").unwrap(), hub.state().made_tokens.len()), (None, 0));

    // The right one: a token named after this app, connected like a pasted one.
    let url = hub.url.clone();
    let (status, session) = bench.desktop.run(move |core| core.sign_in(&url, &format!(" {} ", support::EMAIL), support::PASSWORD)).await.unwrap();

    assert!(status.online && status.has_token);
    assert_eq!(status.user.unwrap().name, "Ada Nowak");
    assert!(hub.state().made_tokens[0].starts_with("Desktop"));
    assert_eq!(bench.keychain.get("api-token").unwrap().unwrap().expose(), TOKEN);
    assert_eq!(
        bench.keychain.get("api-token-id").unwrap().unwrap().expose(),
        support::PAIRED_TOKEN_ID.to_string(),
        "the token made now, not the older one"
    );

    // The session is the caller's: the window gives it to the tracker, anyone else ends it.
    assert_eq!((session.cookie.expose(), hub.state().sessions), ("session-of-ada", 1));
    assert!(!format!("{session:?}").contains("session-of-ada"));
    session.end();
    assert_eq!(hub.state().sessions, 0);

    // Neither the password nor the session is in a file.
    for file in files_under(bench.data.path()) {
        let bytes = std::fs::read(&file).unwrap();

        for secret in [support::PASSWORD, "session-of-ada", TOKEN] {
            assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{secret} is in {}", file.display());
        }
    }

    // Disconnecting takes the token back on the server.
    bench.desktop.run(|core| core.disconnect()).await.unwrap();
    assert_eq!(hub.state().revoked_tokens, [support::PAIRED_TOKEN_ID]);

    // Through the commands (a browser, the command line) nobody shows the tracker: the
    // session is ended there, and the answer is the status alone.
    let args = json!({ "url": hub.url, "email": support::EMAIL, "password": support::PASSWORD });
    let answer = commands::invoke(&bench.desktop, "sign_in", args).await.unwrap();
    assert_eq!((&answer["hasToken"], hub.state().sessions), (&json!(true), 0));
    assert!(!answer.to_string().contains("session-of-ada") && !answer.to_string().contains(support::PASSWORD));
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_from_the_window_gets_the_token_once_a_person_has_said_yes() {
    use hub_desktop_core::secrets::Keychain;

    let hub = FakeHub::start().await;
    let bench = open("pairing");
    let url = format!("{}/", hub.url);

    // Nothing to wait for before anything was asked.
    assert!(bench.desktop.run(|core| core.pair_wait()).await.unwrap_err().to_string().contains("Nothing is waiting"));

    let pairing = bench.desktop.run(move |core| core.pair_start(&url)).await.unwrap();
    let asked = hub.state().pairings.values().next().cloned().expect("the server was asked");

    // The server heard which app this is; the window heard the code and where to say yes.
    assert!(asked.name.starts_with("Desktop") && asked.runner_id.starts_with("desktop-"), "{asked:?}");
    assert_eq!((pairing.code.as_str(), pairing.path.as_str()), (asked.code.as_str(), format!("/desktop/pair?code={}", asked.code).as_str()));
    assert_eq!(pairing.server_url, hub.url);
    assert!(!serde_json::to_string(&pairing).unwrap().contains(&asked.secret), "the secret stays in the core");

    // The address is kept, so the window can show the server's sign-in; connected it is not.
    let status = bench.desktop.run(|core| Ok(core.status())).await.unwrap();
    assert_eq!((status.server_url.as_deref(), status.has_token, status.user.is_none()), (Some(hub.url.as_str()), false, true));
    assert_eq!(bench.keychain.get("api-token").unwrap(), None);

    // The app asks, and asks again, until the person has said yes.
    let waiting = bench.desktop.clone();
    let waiter = tokio::spawn(async move { waiting.run(|core| core.pair_wait()).await });

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waiter.is_finished());
    hub.answer_pairings(true);

    let status = waiter.await.unwrap().unwrap();

    assert!(status.online && status.has_token);
    assert_eq!(status.user.unwrap().name, "Ada Nowak");
    assert_eq!(bench.keychain.get("api-token").unwrap().unwrap().expose(), TOKEN);
    assert_eq!(bench.keychain.get("api-token-id").unwrap().unwrap().expose(), support::PAIRED_TOKEN_ID.to_string());
    bench.desktop.run(|core| core.dashboard()).await.unwrap();

    for file in files_under(bench.data.path()) {
        let bytes = std::fs::read(&file).unwrap();

        for secret in [TOKEN, asked.secret.as_str()] {
            assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{secret} is in {}", file.display());
        }
    }

    // Asking again while connected is refused: one server, one token.
    let again = hub.url.clone();
    assert!(bench.desktop.run(move |core| core.pair_start(&again)).await.unwrap_err().to_string().contains("connected already"));

    // Disconnecting takes the token back on the server, since the app was given it there.
    let status = bench.desktop.run(|core| core.disconnect()).await.unwrap();

    assert!(!status.has_token);
    assert_eq!(hub.state().revoked_tokens, [support::PAIRED_TOKEN_ID]);
    assert_eq!((bench.keychain.get("api-token").unwrap(), bench.keychain.get("api-token-id").unwrap()), (None, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_connect_ends_when_declined_or_given_up_and_a_pasted_token_stays_on_the_server() {
    let hub = FakeHub::start().await;
    let bench = open("pairing-no");

    // Declined in the tracker.
    let url = hub.url.clone();
    bench.desktop.run(move |core| core.pair_start(&url)).await.unwrap();
    hub.answer_pairings(false);
    let declined = bench.desktop.run(|core| core.pair_wait()).await.unwrap_err();
    assert!(declined.to_string().contains("declined or ran out of time"), "{declined}");
    assert!(!bench.desktop.run(|core| Ok(core.status())).await.unwrap().has_token);

    // Given up in the app: whoever waits hears it at once, and the server is left alone.
    let url = hub.url.clone();
    bench.desktop.run(move |core| core.pair_start(&url)).await.unwrap();
    let waiting = bench.desktop.clone();
    let waiter = tokio::spawn(async move { waiting.run(|core| core.pair_wait()).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = Instant::now();
    bench
        .desktop
        .run(|core| {
            core.pair_cancel();
            Ok(())
        })
        .await
        .unwrap();
    assert!(waiter.await.unwrap().unwrap_err().to_string().contains("cancelled"));
    assert!(before.elapsed() < Duration::from_secs(1), "noticed without waiting for the next question");
    hub.answer_pairings(true);
    assert!(bench.desktop.run(|core| core.pair_wait()).await.is_err(), "a yes that comes after giving up connects nothing");
    assert!(!bench.desktop.run(|core| Ok(core.status())).await.unwrap().has_token);

    // A server from before there was such a thing says what to do instead.
    hub.state().no_pairing = true;
    let url = hub.url.clone();
    let old = bench.desktop.run(move |core| core.pair_start(&url)).await.unwrap_err();
    assert!(old.to_string().contains("API token"), "{old}");
    assert!(bench.desktop.run(|core| core.pair_start("ftp://hub.example.com")).await.is_err());

    // A token somebody pasted is theirs: disconnecting removes nothing on the server.
    bench.connect(&hub).await;
    bench.desktop.run(|core| core.disconnect()).await.unwrap();
    assert!(hub.state().revoked_tokens.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_server_the_stored_copy_is_shown_and_it_is_sealed_on_disk() {
    let hub = FakeHub::start().await;
    let data = support::TempDir::new("offline");
    let bench = open_in(data);

    bench.connect(&hub).await;

    let fresh = bench.desktop.run(|core| core.dashboard()).await.unwrap();
    let issue = bench.desktop.run(|core| core.issue("web-2")).await.unwrap();

    assert!(!fresh.offline);
    assert_eq!(fresh.dashboard.assigned.len(), 2);
    assert_eq!(fresh.projects[0].summary.key, "WEB");
    assert_eq!(issue.issue.row.summary, "Błąd logowania: 500");

    // The server goes away: same address, nobody listening.
    hub.state().token = "th_rotated".to_string();

    let unauthorised = bench.desktop.run(|core| core.dashboard()).await.unwrap_err();

    assert!(unauthorised.is_unauthorized(), "a refused token is an error, not a reason to show old data: {unauthorised}");

    let dead = "http://127.0.0.1:9";
    let keychain = bench.keychain.clone();
    let mut settings: Value = serde_json::from_slice(&std::fs::read(bench.data.path().join("state/settings.json")).unwrap()).unwrap();

    settings["serverUrl"] = json!(dead);
    std::fs::write(bench.data.path().join("state/settings.json"), settings.to_string()).unwrap();

    let mut options = hub_desktop_core::OpenOptions::new(hub_desktop_core::config::Paths::under(bench.data.path()), keychain);

    options.helper = Some(support::fake_agent());

    let offline = Desktop::open(options).unwrap();
    let status = offline.run(|core| Ok(core.reconnect())).await.unwrap();

    assert!(!status.online);
    assert_eq!(status.user.unwrap().name, "Ada Nowak");

    let stored = offline.run(|core| core.dashboard()).await.unwrap();
    let stored_issue = offline.run(|core| core.issue("WEB-2")).await.unwrap();

    assert!(stored.offline && stored_issue.offline);
    assert_eq!(stored.dashboard.assigned.len(), 2);
    assert_eq!(stored_issue.issue.description, "Fails for long passwords.");
    assert!(offline.run(|core| core.issue("WEB-1")).await.unwrap_err().is_offline());
    assert!(offline.run(|core| core.comment("WEB-2", "hello")).await.unwrap_err().is_offline());

    for file in files_under(&bench.data.path().join("state")) {
        let bytes = std::fs::read(&file).unwrap();

        assert!(!bytes.windows(12).any(|window| window == b"long passwor"), "the copy is readable in {}", file.display());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_basics_on_an_issue_go_through_the_api_as_the_person() {
    let (bench, hub, _repo) = ready("basics").await;
    let commented = bench.desktop.run(|core| core.comment("WEB-1", "Looking at it.")).await.unwrap();
    let moved = bench.desktop.run(|core| core.transition("WEB-1", 2)).await.unwrap();
    let assigned = bench.desktop.run(|core| core.assign_to_me("WEB-1")).await.unwrap();
    let logged = bench.desktop.run(|core| core.log_work("WEB-1", "1h 30m", "reading")).await.unwrap();
    let nonsense = bench.desktop.run(|core| core.log_work("WEB-1", "soon", "")).await.unwrap_err();
    let found = bench.desktop.run(|core| core.search("login")).await.unwrap();

    assert_eq!(commented.issue.comments[0].body, "Looking at it.");
    assert_eq!(moved.issue.row.status_id, 2);
    assert_eq!(assigned.issue.row.assignee_id, Some(1));
    assert_eq!(logged.issue.spent_minutes, 90);
    assert!(nonsense.to_string().contains("1h 30m"));
    assert_eq!(found.result.total, 1);

    let writes: Vec<(String, String)> = hub.state().writes.iter().map(|(method, path, _)| (method.clone(), path.clone())).collect();

    assert_eq!(
        writes,
        vec![
            ("POST".to_string(), "/api/issues/WEB-1/comments".to_string()),
            ("PATCH".to_string(), "/api/issues/WEB-1".to_string()),
            ("PATCH".to_string(), "/api/issues/WEB-1".to_string()),
            ("POST".to_string(), "/api/issues/WEB-1/worklogs".to_string()),
        ]
    );
    assert_eq!(hub.state().writes[1].2, json!({ "statusId": 2 }));
}

// ---------- repositories ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_is_mapped_only_when_its_origin_is_the_named_one() {
    let hub = FakeHub::start().await;
    let bench = open("repos");
    let repo = repo("repos");
    let path = repo.clone.to_string_lossy().into_owned();

    bench.connect(&hub).await;
    git(&repo.clone, &["remote", "set-url", "origin", "git@github.com:acme/web.git"]);

    let (wrong, not_a_repo, right) = {
        let path = path.clone();
        let outside = repo.root.path().to_string_lossy().into_owned();

        bench
            .desktop
            .run(move |core| {
                Ok((
                    core.map_repo("WEB", Some("acme/api"), &path).unwrap_err(),
                    core.map_repo("WEB", None, &outside).unwrap_err(),
                    core.map_repo("web", Some("Acme/Web"), &format!("{path}/src"))?,
                ))
            })
            .await
            .unwrap()
    };

    assert!(wrong.to_string().contains("not acme/api"), "{wrong}");
    assert!(not_a_repo.to_string().contains("Not a git repository"));
    assert_eq!((right.project_key.as_str(), right.path.as_str()), ("WEB", path.as_str()));

    write(&repo.clone, "src/login.ts", "dirty\n");

    let listed = bench.desktop.run(|core| core.repos()).await.unwrap();

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].default_branch.as_deref(), Some("origin/main"));
    assert_eq!(listed[0].changed_files, 1);
    assert_eq!(listed[0].remote_matches, Some(true));
    assert!(listed[0].worktrees.is_empty());
}

/// A desktop app that clones from `base`, connected to a hub on which project WEB has the
/// repository Acme/Web.
async fn cloning_from(label: &str, base: &str) -> (Bench, FakeHub) {
    let hub = FakeHub::start().await;
    let base = base.to_string();
    let bench = support::open_with(support::TempDir::new(label), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/api", "defaultBranch": "main" }, { "fullName": "Acme/Web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    (bench, hub)
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();

    names.sort();
    names
}

/// The fake GitHub's repository as GitHub has it: `Acme/Web`, spelled as the server lists it,
/// whose default branch is `develop` and not `main`.
fn as_github_has_it(root: &Path) {
    let bare = root.join("acme/web.git");

    git(&root.join("seed"), &["push", "origin", "HEAD:develop"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
    // In two steps, so that a file system that ignores the letters' case takes it too.
    std::fs::rename(root.join("acme"), root.join("Acme")).unwrap();
    std::fs::rename(root.join("Acme/web.git"), root.join("Acme/Web.git")).unwrap();
}

async fn clone_into(bench: &Bench, github_repo: &str, parent: &Path) -> Result<Value, String> {
    commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": github_repo, "parent": parent.to_string_lossy() })).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_repository_is_cloned_into_a_new_folder_with_its_default_branch_and_mapped() {
    let github = support::cloud::github("clone").await;

    as_github_has_it(github.root.path());

    let (bench, _hub) = cloning_from("clone", &github.root.path().to_string_lossy()).await;
    let parent = support::TempDir::new("clone-into");
    let mapping = clone_into(&bench, "acme/web", parent.path()).await.unwrap();
    let clone = parent.path().join("Web");

    // Mapped exactly as a folder chosen by hand, under the server's name of the repository.
    assert_eq!(mapping["projectKey"], "WEB");
    assert_eq!(mapping["githubRepo"], "Acme/Web");
    assert_eq!(mapping["path"], clone.to_string_lossy().as_ref());

    // A working copy the person can use: the default branch is checked out, nothing changed.
    assert_eq!(std::fs::read_to_string(clone.join("README.md")).unwrap(), "# web\n");
    assert_eq!(git(&clone, &["rev-parse", "--abbrev-ref", "HEAD"]), "develop");
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
    assert_eq!(names_in(parent.path()), ["Web"], "the unfinished folder is gone");

    let listed = bench.desktop.run(|core| core.repos()).await.unwrap();

    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].remote_matches, listed[0].default_branch.as_deref()), (Some(true), Some("origin/develop")));

    // The folder is there now and not empty: refused, and the clone in it is left as it was.
    std::fs::write(clone.join("mine.txt"), "my own work\n").unwrap();

    let refused = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    assert!(refused.contains("already exists and is not empty"), "{refused}");
    assert_eq!(std::fs::read_to_string(clone.join("mine.txt")).unwrap(), "my own work\n");
    assert_eq!(names_in(parent.path()), ["Web"]);
    assert_eq!(bench.desktop.run(|core| core.repos()).await.unwrap().len(), 1);

    // An empty folder of that name is taken for the clone.
    let other = support::TempDir::new("clone-into-empty");

    std::fs::create_dir(other.path().join("Web")).unwrap();
    clone_into(&bench, "Acme/Web", other.path()).await.unwrap();
    assert!(other.path().join("Web/src/login.ts").exists());
    assert_eq!(names_in(other.path()), ["Web"]);
    assert_eq!(bench.desktop.run(|core| core.repos()).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_git_may_not_read_says_how_to_sign_git_in_and_leaves_no_folder() {
    // GitHub that answers only to a token: the app sends none of its own.
    let github = support::cloud::github("clone-refused").await;
    let (bench, _hub) = cloning_from("clone-refused", &github.url).await;
    let parent = support::TempDir::new("clone-refused-into");
    let refused = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    assert!(refused.contains("could not read Acme/Web with your own git sign-in"), "{refused}");
    assert!(refused.contains("gh auth setup-git") && refused.contains("choose the folder of your clone"), "{refused}");
    assert!(names_in(parent.path()).is_empty(), "{:?}", names_in(parent.path()));
    // Git did ask GitHub, and with no token.
    let asked = github.requests.lock().unwrap().clone();

    assert!(!asked.is_empty() && asked.iter().all(|(_, authorised)| !authorised), "{asked:?}");
    // At the address spelled as the server lists the repository, not as the person typed it.
    assert!(asked.iter().all(|(path, _)| path.starts_with("/Acme/Web.git/")), "{asked:?}");
    assert!(bench.desktop.run(|core| core.repos()).await.unwrap().is_empty());

    // A clone that fails for another reason says it as it is, and leaves nothing behind
    // either; an empty folder of that name that was there is there again, still empty.
    let nowhere = support::TempDir::new("clone-nowhere");
    let (bench, _hub) = cloning_from("clone-nowhere-app", &nowhere.path().to_string_lossy()).await;

    std::fs::create_dir(parent.path().join("Web")).unwrap();

    let failed = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    assert!(failed.contains("Acme/Web could not be cloned") && !failed.contains("Sign git in"), "{failed}");
    assert_eq!(names_in(parent.path()), ["Web"]);
    assert!(names_in(&parent.path().join("Web")).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_comes_from_the_code_host_the_server_names_for_the_repository() {
    // The server's GitHub App was made on a GitHub Enterprise Server: that is where git goes,
    // not to the app's own default (here a folder with nothing in it).
    let github = support::cloud::github("clone-enterprise").await;
    let nowhere = support::TempDir::new("clone-enterprise-nowhere");
    let (bench, hub) = cloning_from("clone-enterprise", &nowhere.path().to_string_lossy()).await;

    hub.state().repositories = Some(json!([{ "fullName": "Acme/Web", "defaultBranch": "main", "gitBase": format!("{}/", github.url) }]));

    let parent = support::TempDir::new("clone-enterprise-into");
    let refused = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    // That server answers only to a sign-in, so git did ask it.
    assert!(refused.contains("could not read Acme/Web with your own git sign-in"), "{refused}");
    let asked = github.requests.lock().unwrap().clone();

    assert!(!asked.is_empty() && asked.iter().all(|(path, _)| path.starts_with("/Acme/Web.git/")), "{asked:?}");
    assert!(names_in(parent.path()).is_empty(), "{:?}", names_in(parent.path()));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_repository_of_the_project_is_cloned_and_only_into_a_folder_that_is_there() {
    let github = support::cloud::github("clone-checks").await;
    let (bench, hub) = cloning_from("clone-checks", &github.root.path().to_string_lossy()).await;
    let parent = support::TempDir::new("clone-checks-into");

    let other = clone_into(&bench, "acme/mobile", parent.path()).await.unwrap_err();
    assert!(other.contains("acme/mobile is not connected to project WEB"), "{other}");

    // The project's repository name under another owner is another repository.
    let other_owner = clone_into(&bench, "other/web", parent.path()).await.unwrap_err();
    assert!(other_owner.contains("other/web is not connected to project WEB"), "{other_owner}");
    assert!(names_in(parent.path()).is_empty(), "{:?}", names_in(parent.path()));

    for bad in ["../web", "acme/web/../../x", "web"] {
        let refused = clone_into(&bench, bad, parent.path()).await.unwrap_err();

        assert!(refused.contains("is not a repository name"), "{bad}: {refused}");
    }

    let missing = parent.path().join("missing");

    for folder in [missing.as_path(), Path::new("relative/folder")] {
        let refused = clone_into(&bench, "acme/web", folder).await.unwrap_err();

        assert!(refused.contains("is not a folder on this computer"), "{refused}");
    }

    assert!(!missing.exists());

    // A folder left in the way is the person's: named, and not removed.
    std::fs::create_dir(parent.path().join("Web.unfinished")).unwrap();
    std::fs::write(parent.path().join("Web.unfinished/keep.txt"), "keep\n").unwrap();

    let in_the_way = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    assert!(in_the_way.contains("Web.unfinished is in the way"), "{in_the_way}");
    assert!(parent.path().join("Web.unfinished/keep.txt").exists());
    std::fs::remove_dir_all(parent.path().join("Web.unfinished")).unwrap();

    // A server too old to list a project's repositories: nothing is cloned on trust.
    hub.state().repositories = None;

    let unlisted = clone_into(&bench, "acme/web", parent.path()).await.unwrap_err();

    assert!(unlisted.contains("does not list the repositories of project WEB"), "{unlisted}");
    assert!(names_in(parent.path()).is_empty(), "{:?}", names_in(parent.path()));
    assert!(bench.desktop.run(|core| core.repos()).await.unwrap().is_empty());
}

// ---------- the life of a thread ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_works_in_its_own_tree_and_shows_up_on_the_server_as_a_run() {
    let (bench, hub, repo) = ready("lifecycle").await;

    write(&repo.clone, "src/login.ts", "my own unfinished work\n");

    let main_before = (git(&repo.clone, &["rev-parse", "HEAD"]), git(&repo.clone, &["status", "--porcelain"]));
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "Keep it small.").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let branch = "feature/WEB-1-login-form-validation";
    let tree = std::path::PathBuf::from(thread.worktree.clone().unwrap());

    assert_eq!(thread.branch.as_deref(), Some(branch));
    assert_eq!(thread.origin, ThreadOrigin::App);
    assert_eq!(thread.session_id.as_deref(), Some(format!("fake-session-{id}").as_str()));
    assert!(tree.starts_with(bench.data.path().join("worktrees")), "{}", tree.display());
    assert!(!tree.starts_with(&repo.clone));
    assert_eq!((thread.input_tokens, thread.output_tokens, thread.turns), (1200, 340, 3));
    assert_eq!(thread.pending_proposals, 3);

    // The agent's commit is on the thread's branch; the main clone is exactly as it was.
    assert_eq!(git(&repo.clone, &["log", "-1", "--format=%s", branch]), "WEB-1: implement Login form validation");
    assert_eq!((git(&repo.clone, &["rev-parse", "HEAD"]), git(&repo.clone, &["status", "--porcelain"])), main_before);
    assert_eq!(git(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(&repo.origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");

    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let said: Vec<&str> = detail.events.iter().filter(|event| event.kind == EventKind::Message).map(|event| event.text.as_str()).collect();
    let tools: Vec<&str> =
        detail.events.iter().filter(|event| event.kind == EventKind::Tool).map(|event| event.data["name"].as_str().unwrap()).collect();
    let kinds: Vec<ProposalKind> = detail.proposals.iter().map(|proposal| proposal.kind).collect();

    assert_eq!(said, vec!["Reading WEB-1 before touching the code.", "The change is committed locally."]);
    assert_eq!(tools[..3], ["mcp__team-hub__get_issue", "Write", "Bash"]);
    assert_eq!(kinds, vec![ProposalKind::Comment, ProposalKind::Push, ProposalKind::PullRequest]);
    assert!(detail.proposals.iter().all(|proposal| proposal.remote_id.is_some()), "the run on the server shows all three");

    let diff = bench.desktop.run(move |core| core.thread_diff(id)).await.unwrap();

    assert_eq!(diff.base, "origin/main");
    assert_eq!(diff.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), vec!["agent-notes/WEB-1.md"]);
    assert_eq!((diff.commits.len(), diff.uncommitted), (1, 0));

    // The same thread, as the web interface sees it.
    let run_id = thread.run_id.unwrap();
    let run = hub.run(run_id);
    let events = run["events"].as_array().unwrap();

    // Done here, but the push and the pull request still wait for the person: so does the run.
    assert_eq!(run["run"]["state"], "waiting");
    assert_eq!(run["run"]["kind"], "implement");
    assert_eq!(run["run"]["instructions"], "Keep it small.");
    assert_eq!(run["run"]["branch"], branch);
    assert_eq!(run["run"]["inputTokens"], 1200);
    assert_eq!(run["run"]["outputTokens"], 340);
    assert_eq!(run["run"]["costUsd"], 0.0123);
    assert_eq!(run["run"]["runnerName"], bench.desktop.core().settings().runner_name);
    assert!(run["run"]["summary"].as_str().unwrap().starts_with("Implemented WEB-1"));
    assert_eq!(texts(events, "message"), said);
    // The web can decide the comment; the push and the pull request it only shows.
    let shown: Vec<(&str, &str)> = run["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|proposal| (proposal["kind"].as_str().unwrap(), proposal["state"].as_str().unwrap()))
        .collect();

    assert_eq!(shown, vec![("comment", "pending"), ("push", "pending"), ("pull_request", "pending")]);
    assert_eq!(run["proposals"][1]["payload"]["branch"], branch);
    assert_eq!(run["proposals"][2]["payload"]["head"], branch);
    assert!(texts(events, "status").iter().any(|text| text.contains("pushing the branch")));
    // Mirrored once: another round sends nothing again.
    let sent = hub.state().events.len();

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.state().events.len(), sent);
    // The description's injected "instruction" reached the agent only inside a data fence.
    assert_eq!(hub.state().tool_calls, vec!["get_issue"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_fetches_its_clone_first_and_continues_its_branch_as_origin_has_it() {
    let (bench, _hub, repo) = ready("fetch-first").await;
    let branch = "feature/WEB-1-login-form-validation";
    let other = repo.root.path().join("colleague");

    // The issue's case: the branch's pull request is on origin, and the mapped clone has neither
    // fetched it nor anything but a stale local branch of that name, left at main.
    git(repo.root.path(), &["clone", "-q", repo.origin.to_str().unwrap(), "colleague"]);
    git(&other, &["checkout", "-q", "-b", branch]);
    write(&other, "REVIEW.md", "from the pull request\n");
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-qm", "WEB-1: the pull request's commit"]);
    git(&other, &["push", "-q", "origin", branch]);
    git(&repo.clone, &["branch", branch]);

    let pushed = git(&other, &["rev-parse", "HEAD"]);
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let tree = std::path::PathBuf::from(thread.worktree.clone().unwrap());
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let statuses: Vec<&str> = detail.events.iter().filter(|event| event.kind == EventKind::Status).map(|event| event.text.as_str()).collect();

    assert_eq!(thread.branch.as_deref(), Some(branch));
    assert!(tree.join("REVIEW.md").exists());
    git(&repo.clone, &["merge-base", "--is-ancestor", &pushed, branch]);
    assert!(
        statuses.contains(&format!("Working tree ready: continuing branch {branch} from origin/main, brought up to date with origin/{branch}").as_str()),
        "{statuses:?}"
    );
    assert!(!statuses.iter().any(|text| text.starts_with("Could not fetch")), "{statuses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_clone_cannot_be_fetched_says_so_and_carries_on() {
    let (bench, _hub, repo) = ready("fetch-offline").await;

    git(&repo.clone, &["remote", "set-url", "origin", repo.root.path().join("gone.git").to_str().unwrap()]);

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let statuses: Vec<&str> = detail.events.iter().filter(|event| event.kind == EventKind::Status).map(|event| event.text.as_str()).collect();
    let said = statuses.iter().position(|text| text.starts_with("Could not fetch origin, so this thread works with the branches as the clone last fetched them: git fetch"));
    let ready = statuses.iter().position(|text| text.starts_with("Working tree ready: new branch feature/WEB-1-login-form-validation from origin/main"));

    assert!(said.is_some() && ready.is_some() && said < ready, "{statuses:?}");
    assert_eq!(thread.base.as_deref(), Some("origin/main"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delegated_run_names_its_branch_the_projects_way() {
    let (bench, hub, _repo) = ready("pattern").await;
    hub.state().project.branch_pattern = "dev/{key}_{summary}".to_string();
    hub.delegate("WEB-2", "implement", "From the web. [fake:analyse]");

    bench.desktop.tick(true).await.unwrap();

    let thread = bench.desktop.run(|core| core.threads()).await.unwrap().remove(0);
    let done = bench.until_state(thread.id, ThreadState::Done).await;

    assert_eq!(done.branch.as_deref(), Some("dev/WEB-2_blad-logowania-500"));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_work_starts_from_the_branch_the_server_names_and_its_pull_request_goes_back_there() {
    let (bench, hub, repo) = ready("server-base").await;
    let path = repo.clone.to_string_lossy().into_owned();

    // The repository's default branch on GitHub is `develop`; the clone's own default is `main`.
    git(&repo.clone, &["checkout", "-q", "-b", "develop"]);
    write(&repo.clone, "DEVELOP.md", "only on develop\n");
    git(&repo.clone, &["add", "--all"]);
    git(&repo.clone, &["commit", "-qm", "Develop work"]);
    git(&repo.clone, &["push", "-q", "origin", "develop"]);
    git(&repo.clone, &["checkout", "-q", "main"]);
    git(&repo.clone, &["config", &format!("url.{}.pushInsteadOf", repo.origin.to_string_lossy()), "https://github.com/acme/web.git"]);
    git(&repo.clone, &["config", "remote.origin.url", "https://github.com/acme/web.git"]);
    // The thread's fetch of that address fails here at once instead of going out to GitHub.
    git(&repo.clone, &["config", "protocol.https.allow", "never"]);
    bench.desktop.run(move |core| core.map_repo("WEB", Some("acme/web"), &path)).await.unwrap();
    hub.state().repositories =
        Some(json!([{ "fullName": "acme/api", "defaultBranch": "trunk" }, { "fullName": "Acme/Web", "defaultBranch": "develop" }]));

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let push = bench.desktop.run(move |core| core.push_preview(id)).await.unwrap();
    let preview = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();

    assert_eq!(thread.base.as_deref(), Some("origin/develop"));
    // Only the thread's own work is sent: develop's commits are already on the server.
    assert_eq!(push.base, git(&repo.clone, &["rev-parse", "origin/develop"]));
    assert!(push.blocked.is_none() && !push.commits.is_empty());
    assert!(push.commits.iter().all(|commit| commit.subject != "Develop work"), "{:?}", push.commits);
    assert_eq!(thread.base_commit.as_deref(), Some(git(&repo.clone, &["rev-parse", "origin/develop"]).as_str()));
    assert!(Path::new(thread.worktree.as_deref().unwrap()).join("DEVELOP.md").exists());
    assert_eq!(preview.base, "develop");

    // A server too old to list its repositories leaves the clone's own default.
    hub.state().repositories = None;
    hub.delegate("WEB-2", "implement", "From the web. [fake:analyse]");
    bench.desktop.tick(true).await.unwrap();

    let delegated = bench.desktop.run(|core| core.threads()).await.unwrap().into_iter().find(|thread| thread.issue_key == "WEB-2").unwrap();
    let done = bench.until_state(delegated.id, ThreadState::Done).await;

    assert_eq!(done.base.as_deref(), Some("origin/main"));
    assert!(!Path::new(done.worktree.as_deref().unwrap()).join("DEVELOP.md").exists());
}

/// The version of the desktop release, as the app states it: `src-tauri/tauri.conf.json`,
/// which `scripts/check-version.mjs` holds equal to `src-tauri/Cargo.toml` and the rest.
fn release_version() -> String {
    let src_tauri = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src-tauri");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(src_tauri.join("tauri.conf.json")).unwrap()).unwrap();
    let manifest = std::fs::read_to_string(src_tauri.join("Cargo.toml")).unwrap();
    let package = manifest.split("\n[").find(|table| table.starts_with("[package]") || table.starts_with("package]")).unwrap();
    let in_manifest = package.lines().find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"')).unwrap();
    let version = config["version"].as_str().unwrap().to_string();

    assert_eq!(in_manifest, version, "src-tauri/Cargo.toml and tauri.conf.json differ");

    version
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_the_server_and_the_runner_are_told_the_release_version_not_the_workspace_one() {
    let release = release_version();

    assert_eq!(hub_desktop_core::VERSION, release, "apps/desktop/core/Cargo.toml has to state the app's version");

    let (bench, hub, _repo) = ready("version").await;
    let status = bench.desktop.run(|core| Ok(core.status())).await.unwrap();

    assert_eq!(status.app_version, release);
    assert_eq!(hub.state().user_agents.last().map(String::as_str), Some(format!("team-hub-desktop/{release}").as_str()));

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.state().runners.last().expect("a heartbeat")["version"], json!(release));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_delegated_on_the_web_is_claimed_and_carried_out() {
    let (bench, hub, _repo) = ready("delegated").await;
    let run_id = hub.delegate("WEB-2", "implement", "From the web. [fake:analyse]");

    bench.desktop.tick(true).await.unwrap();

    let claimed = hub.run(run_id);

    assert_eq!(claimed["run"]["runnerId"], bench.desktop.core().settings().runner_id);
    assert_eq!(hub.state().runners[0]["kinds"], json!(["implement", "review", "custom"]));
    assert_eq!(hub.state().runners[0]["projects"], json!(["WEB"]));

    let thread = bench.desktop.run(|core| core.threads()).await.unwrap().remove(0);
    let done = bench.until_state(thread.id, ThreadState::Done).await;

    assert_eq!(done.origin, ThreadOrigin::Delegated);
    assert_eq!(done.run_id, Some(run_id));
    assert_eq!(done.branch.as_deref(), Some("fix/WEB-2-blad-logowania-500"));
    assert_eq!(done.instructions, "From the web. [fake:analyse]");
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
    // A run of a kind this runner does not carry out stays queued.
    let refine = hub.delegate("WEB-2", "refine", "");
    // A run for a repository this machine has no clone of is given back as failed, with the reason.
    let elsewhere = hub.delegate_in("WEB-2", "review", "", Some("acme/other"));

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.run(refine)["run"]["state"], "queued");
    assert_eq!(hub.run(elsewhere)["run"]["state"], "failed");
    assert!(hub.run(elsewhere)["run"]["summary"].as_str().unwrap().contains("acme/other has no local clone mapped"));
    assert_eq!(bench.desktop.run(|core| core.threads()).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_waits_for_a_person_and_the_answer_from_the_web_resumes_the_same_session() {
    let (bench, hub, _repo) = ready("question-web").await;
    let mut events = bench.desktop.subscribe();
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:question]").await;
    let waiting = bench.until_state(id, ThreadState::Waiting).await;
    let run_id = waiting.run_id.unwrap();

    assert!(waiting.pending_question);
    assert_eq!(hub.run(run_id)["run"]["state"], "waiting");
    assert_eq!(texts(hub.run(run_id)["events"].as_array().unwrap(), "question"), vec!["Should the limit be 10 or 20 attempts?"]);

    let mut notified = false;

    while let Ok(event) = events.try_recv() {
        notified |= matches!(event, AppEvent::Notify { title, .. } if title == "WEB-1 is waiting for your answer");
    }

    assert!(notified, "a waiting thread raises a notification");

    hub.answer_on_web(run_id, "Twenty.");

    let done = bench.until_state(id, ThreadState::Done).await;
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    assert!(!done.pending_question);
    assert_eq!(done.session_id, waiting.session_id);
    assert_eq!(done.worktree, waiting.worktree);
    assert!(detail.events.iter().any(|event| event.kind == EventKind::Answer && event.text == "Twenty."));
    assert!(detail.events.iter().any(|event| event.kind == EventKind::Message && event.text == "Continuing. You said: Twenty."));
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
    // The answer came from the server, so it is not sent back to it.
    assert_eq!(texts(hub.run(run_id)["events"].as_array().unwrap(), "answer"), vec!["Twenty."]);
}

/// How long a helper that lingers is given in the two tests below: long enough that a busy machine sees
/// it still there after its question.
const LINGERS: Duration = Duration::from_secs(3);

/// TEAM-226: the agent asked and its turn is over, but its process is still ending when the answer comes.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_given_while_the_last_turn_still_ends_starts_the_next_turn_after_it() {
    let (bench, hub, _repo) = ready_with("answer-early", |options| options.stop_grace = LINGERS).await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:ends-late]").await;
    let run_id = bench.until_state(id, ThreadState::Waiting).await.run_id.unwrap();
    let first = bench.desktop.helper_pid(id).expect("the process of the turn that asked is still there");

    bench.desktop.run(move |core| core.say_to_thread(id, Some("Twenty."))).await.unwrap();
    bench.until(id, "the answer to be heard", |thread| thread.last_text.as_deref() == Some("Continuing. You said: Twenty.")).await;

    let second = bench.desktop.helper_pid(id).expect("the turn with the answer can be reached");

    assert_ne!(first, second);

    #[cfg(unix)]
    assert!(!support::group_alive(first), "one turn at a time works in the thread's tree");

    // The end of the first process is not taken for the end of this turn, neither now nor in a while.
    tokio::time::sleep(Duration::from_millis(900)).await;

    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    assert_eq!(detail.thread.state, ThreadState::Running, "{:?}", detail.thread);
    assert!(!detail.events.iter().any(|event| event.kind == EventKind::Error), "{:?}", detail.events);
    assert_eq!(bench.desktop.helper_pid(id), Some(second));

    // And a stop still reaches the turn that works.
    assert_eq!(bench.desktop.stop_thread(id).await.unwrap().state, ThreadState::Stopped);

    #[cfg(unix)]
    assert!(!support::group_alive(second));

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.run(run_id)["run"]["state"], "cancelled");
}

/// TEAM-226: the same moment, and the person stops the thread instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_that_waits_for_an_answer_is_stopped_also_while_its_last_turn_still_ends() {
    let (bench, _hub, _repo) = ready_with("stop-early", |options| options.stop_grace = LINGERS).await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:ends-late]").await;

    bench.until_state(id, ThreadState::Waiting).await;

    assert!(bench.desktop.helper_pid(id).is_some(), "the process of the turn that asked is still there");
    assert_eq!(bench.desktop.stop_thread(id).await.unwrap().state, ThreadState::Stopped);
    assert_eq!(bench.desktop.helper_pid(id), None);
}

/// TEAM-197: the language may change while the app runs, so every notification looks it up.
#[tokio::test(flavor = "multi_thread")]
async fn notifications_about_threads_are_in_the_language_of_the_interface() {
    let (mut bench, hub, _repo) = ready("notification-language").await;
    let english = [
        "WEB-1 was delegated to this computer",
        "WEB-1 is done",
        "WEB-1 has proposals to decide",
        "WEB-1 is waiting for your answer",
        "WEB-1 failed",
        "The agent process ended without a result (exit code 3).\nfake agent: simulated crash",
    ];
    let polish = [
        "WEB-2 zlecono temu komputerowi",
        "WEB-2: wątek gotowy",
        "WEB-2 ma propozycje do decyzji",
        "WEB-2 czeka na Twoją odpowiedź",
        "WEB-2: wątek nieudany",
        "Proces agenta zakończył się bez wyniku (kod wyjścia 3).\nfake agent: simulated crash",
    ];

    for (language, key, expected) in [("en", "WEB-1", english), ("pl", "WEB-2", polish)] {
        bench.desktop.core().set_language(language).unwrap();
        hub.delegate(key, "custom", "[fake:write-tool]");
        bench.desktop.tick(true).await.unwrap();

        let delegated = bench.desktop.run(|core| core.threads()).await.unwrap().iter().map(|thread| thread.id).max().unwrap();

        bench.until_state(delegated, ThreadState::Done).await;

        for (marker, state) in
            [("[fake:analyse]", ThreadState::Done), ("[fake:question]", ThreadState::Waiting), ("[fake:crash]", ThreadState::Failed)]
        {
            let id = start(&bench, key, ThreadKind::Custom, marker).await;

            bench.until_state(id, state).await;
        }

        let mut said = Vec::new();
        let mut last_body = String::new();

        while let Ok(event) = bench.events.try_recv() {
            if let AppEvent::Notify { title, body, .. } = event {
                said.push(title);
                last_body = body;
            }
        }

        said.push(last_body);

        assert_eq!(said, expected);
    }
}

/// TEAM-202: the server writes these texts in English, and the app says them in the interface's language.
#[tokio::test(flavor = "multi_thread")]
async fn notifications_about_mentions_and_assignments_are_in_the_language_of_the_interface() {
    let (mut bench, hub, _repo) = ready("news-language").await;
    // The words of `issues/create.rs`, `issues/update.rs` and `issues/comments.rs`, and one unknown text.
    let news = [
        ("assigned", "WEB-1 was assigned to you: You were mentioned in WEB-1: a summary"),
        ("mention", "You were mentioned in WEB-1: Bob mentioned you in WEB-1: a summary"),
        ("mention", "Anna Nowak mentioned you in WEB-1: WEB-1 was assigned to you: a comment"),
        ("mention", "Something new about WEB-1: a summary"),
    ];
    let polish = [
        "Przypisano Ci WEB-1: You were mentioned in WEB-1: a summary",
        "Wspomniano o Tobie w WEB-1: Bob mentioned you in WEB-1: a summary",
        "Anna Nowak wspomina o Tobie w WEB-1: WEB-1 was assigned to you: a comment",
        "Something new about WEB-1: a summary",
    ];

    // The first look only sets the mark.
    bench.desktop.tick(true).await.unwrap();

    for (round, (language, expected)) in [("en", news.map(|(_, text)| text)), ("pl", polish)].into_iter().enumerate() {
        bench.desktop.core().set_language(language).unwrap();
        hub.state().notifications = news
            .iter()
            .enumerate()
            .map(|(index, (kind, text))| {
                serde_json::from_value(json!({
                    "id": round * news.len() + index + 1, "kind": kind, "issueKey": "WEB-1", "text": text,
                    "createdAt": "2026-12-24T12:00:00.000Z", "readAt": null,
                }))
                .unwrap()
            })
            .collect();
        bench.desktop.tick(true).await.unwrap();

        let mut said = Vec::new();

        while let Ok(event) = bench.events.try_recv() {
            if let AppEvent::Notify { title, body, .. } = event {
                assert_eq!(title, "WEB-1");
                said.push(body);
            }
        }

        assert_eq!(said, expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_given_in_the_app_goes_to_the_run_first() {
    let (bench, hub, _repo) = ready("question-app").await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:question]").await;
    let run_id = bench.until_state(id, ThreadState::Waiting).await.run_id.unwrap();

    bench.desktop.run(move |core| core.say_to_thread(id, Some("Ten is enough."))).await.unwrap();
    bench.until_state(id, ThreadState::Done).await;

    assert_eq!(texts(hub.run(run_id)["events"].as_array().unwrap(), "answer"), vec!["Ten is enough."]);
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_provider_that_refuses_is_named_on_the_run_while_the_turn_goes_on() {
    let (bench, hub, _repo) = ready("refused").await;
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:refused]").await;
    let failed = bench.until_state(id, ThreadState::Failed).await;

    bench.desktop.tick(true).await.unwrap();

    let run = hub.run(failed.run_id.unwrap());
    let said: Vec<(&str, &str)> = run["events"].as_array().unwrap().iter().map(|event| (event["kind"].as_str().unwrap(), event["text"].as_str().unwrap())).collect();
    let refused = said.iter().position(|event| *event == ("status", "The model provider did not accept the key (401). Asking again."));
    let ended = said.iter().position(|event| *event == ("error", "Invalid API key"));

    assert!(refused.is_some() && refused < ended, "{said:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_request_from_the_web_stops_the_thread() {
    let (bench, hub, _repo) = ready("cancel").await;
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;
    let running = bench.until(id, "saying it will take a while", |thread| thread.last_text.is_some()).await;

    hub.cancel_on_web(running.run_id.unwrap());

    let stopped = bench.until_state(id, ThreadState::Stopped).await;

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.run(stopped.run_id.unwrap())["run"]["state"], "cancelled");
    assert!(bench.desktop.helper_pid(id).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_two_threads_work_at_once_and_the_third_takes_the_freed_slot() {
    let (bench, _hub, _repo) = ready("limit").await;
    let first = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;
    let second = start(&bench, "WEB-2", ThreadKind::Custom, "[fake:slow]").await;

    bench.until(first, "working", |thread| thread.last_text.is_some()).await;
    bench.until(second, "working", |thread| thread.last_text.is_some()).await;

    let third = {
        let mut new = new_thread("WEB-1", ThreadKind::Analyse, "[fake:analyse]");

        new.branch = Some("feature/WEB-1-analysis".to_string());
        bench.desktop.run(move |core| core.start_thread(&new)).await.unwrap().id
    };

    tokio::time::sleep(Duration::from_millis(300)).await;

    let queued = bench.thread(third).await;

    assert_eq!(queued.state, ThreadState::Queued);
    assert_eq!(queued.worktree, None);

    bench.desktop.stop_thread(first).await.unwrap();

    let done = bench.until_state(third, ThreadState::Done).await;

    assert_eq!(done.branch.as_deref(), Some("feature/WEB-1-analysis"));
    assert_eq!(bench.thread(second).await.state, ThreadState::Running);

    bench.desktop.stop_thread(second).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_thread_on_the_same_branch_takes_over_the_tree_of_one_at_rest_and_waits_for_one_at_work() {
    let (bench, _hub, repo) = ready("same-branch").await;
    let first = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(first, ThreadState::Done).await;
    let second = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;
    let working = bench.until(second, "working", |thread| thread.last_text.is_some()).await;

    // The earlier thread was at rest: the new one continues in its tree, on its branch.
    assert_eq!(working.worktree, done.worktree);
    assert_eq!(working.branch, done.branch);
    assert_eq!(working.base_commit, done.base_commit);
    assert_eq!(bench.thread(first).await.worktree, None);
    assert_eq!(git(&repo.clone, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 2);

    // A third one while the second is working cannot have the tree.
    let third = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    let refused = bench.until_state(third, ThreadState::Failed).await;
    let reason = bench.desktop.run(move |core| core.thread(third)).await.unwrap().events.pop().unwrap().text;

    assert_eq!(reason, format!("Thread #{second} is already working on branch feature/WEB-1-login-form-validation; stop it or wait for it"));
    assert_eq!(refused.worktree, None);

    bench.desktop.stop_thread(second).await.unwrap();

    let diff = bench.desktop.run(move |core| core.thread_diff(second)).await.unwrap();

    assert_eq!(diff.commits.len(), 1, "the second thread sees the first one's commit on the branch");
}

/// The statuses a thread said, in order.
async fn statuses_of(bench: &Bench, id: i64) -> Vec<String> {
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    detail.events.iter().filter(|event| event.kind == EventKind::Status).map(|event| event.text.clone()).collect()
}

/// A thread done on the issue's branch, whose branch then went to origin, where a colleague
/// pushed a commit on top of it while the thread was at rest. Gives the thread, its tree and the
/// colleague's commit.
async fn rested_with_a_colleagues_push(bench: &Bench, repo: &support::Repo, branch: &str) -> (i64, std::path::PathBuf, String) {
    let first = start(bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(first, ThreadState::Done).await;
    let other = repo.root.path().join("colleague");

    git(&repo.clone, &["push", "-q", "origin", branch]);
    git(repo.root.path(), &["clone", "-q", "-b", branch, repo.origin.to_str().unwrap(), "colleague"]);
    write(&other, "COLLEAGUE.md", "pushed while the thread was at rest\n");
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-qm", "WEB-1: a colleague's commit"]);
    git(&other, &["push", "-q", "origin", branch]);

    (first, std::path::PathBuf::from(done.worktree.unwrap()), git(&other, &["rev-parse", "HEAD"]))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_taken_over_is_first_brought_up_to_date_with_origin() {
    let (bench, _hub, repo) = ready("takeover-behind").await;
    let branch = "feature/WEB-1-login-form-validation";
    let (first, tree, pushed) = rested_with_a_colleagues_push(&bench, &repo, branch).await;
    let second = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    let done = bench.until_state(second, ThreadState::Done).await;
    let statuses = statuses_of(&bench, second).await;

    assert_eq!(done.worktree.as_deref(), Some(tree.to_str().unwrap()));
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), pushed);
    assert!(tree.join("COLLEAGUE.md").exists());
    assert!(
        statuses.contains(&format!("Working tree ready: continuing branch {branch} in the tree of thread #{first}, brought up to date with origin/{branch}")),
        "{statuses:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_taken_over_with_changes_is_left_behind_origin_and_the_thread_says_so() {
    let (bench, _hub, repo) = ready("takeover-dirty").await;
    let branch = "feature/WEB-1-login-form-validation";
    let (first, tree, pushed) = rested_with_a_colleagues_push(&bench, &repo, branch).await;
    let before = git(&tree, &["rev-parse", "HEAD"]);

    write(&tree, "src/login.ts", "export const limit = 7;\n");

    let second = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;

    bench.until_state(second, ThreadState::Done).await;

    let statuses = statuses_of(&bench, second).await;
    let behind = format!(
        "Branch {branch} is behind origin/{branch} (the tree is at {}, origin's at {}), and the tree could not be fast-forwarded to it",
        &before[..12],
        &pushed[..12]
    );

    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), before);
    assert_eq!(std::fs::read_to_string(tree.join("src/login.ts")).unwrap(), "export const limit = 7;\n");
    assert!(statuses.iter().any(|text| text.starts_with(&behind)), "{statuses:?}");
    assert!(statuses.contains(&format!("Working tree ready: continuing branch {branch} in the tree of thread #{first}")), "{statuses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_whose_branch_has_diverged_from_origin_is_not_taken_over() {
    let (bench, _hub, repo) = ready("takeover-diverged").await;
    let branch = "feature/WEB-1-login-form-validation";
    let first = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(first, ThreadState::Done).await;
    let other = repo.root.path().join("colleague");

    // The branch on origin was started from main by someone else: it shares nothing with the
    // thread's commit.
    git(repo.root.path(), &["clone", "-q", repo.origin.to_str().unwrap(), "colleague"]);
    git(&other, &["checkout", "-q", "-b", branch]);
    write(&other, "COLLEAGUE.md", "another start of the branch\n");
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-qm", "WEB-1: a colleague's start"]);
    git(&other, &["push", "-q", "origin", branch]);

    let second = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    let refused = bench.until_state(second, ThreadState::Failed).await;
    let reason = bench.desktop.run(move |core| core.thread(second)).await.unwrap().events.pop().unwrap().text;

    assert!(reason.contains(&format!("branch {branch} has diverged from origin/{branch}")), "{reason}");
    assert_eq!(refused.worktree, None);
    assert_eq!(bench.thread(first).await.worktree, done.worktree);
}

// ---------- a diverged branch on a runner nobody sits at (TEAM-129) ----------

/// A headless runner (docs/cloud-runner.md), the fake team-hub and a stand-in for GitHub.
async fn unattended(label: &str) -> (Bench, FakeHub, support::cloud::GitHost) {
    let hub = FakeHub::start().await;
    let host = support::cloud::github(label).await;
    let bench = support::cloud::open_headless(label, &hub, &host, &[], |_| {}).await;

    (bench, hub, host)
}

/// A run on WEB-1 delegated to the runner and carried out to its end, as its thread.
async fn carried_out_on_the_runner(bench: &Bench, hub: &FakeHub) -> hub_desktop_core::model::Thread {
    let run_id = hub.delegate_in("WEB-1", "implement", "", Some("Acme/Web"));

    for _ in 0..200 {
        bench.desktop.tick(true).await.unwrap();

        let found = bench.desktop.run(move |core| Ok(core.threads()?.into_iter().find(|thread| thread.run_id == Some(run_id)))).await.unwrap();

        if let Some(thread) = found {
            return bench.until_state(thread.id, ThreadState::Done).await;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("run {run_id} never became a thread");
}

/// The branch started again from main on GitHub by somebody else: it shares nothing with what a
/// thread committed on it. Origin's commit.
fn started_again_on_github(host: &support::cloud::GitHost, branch: &str) -> String {
    let seed = host.seed();

    git(&seed, &["checkout", "-q", "-b", branch]);
    write(&seed, "COLLEAGUE.md", "another start of the branch\n");
    git(&seed, &["add", "--all"]);
    git(&seed, &["commit", "-qm", "WEB-1: a colleague's start"]);
    git(&seed, &["push", "-q", "origin", branch]);

    host.tip(branch)
}

/// The backups a reset to origin's left of `branch` in `clone`, as ref name and commit.
fn backups_in(clone: &Path, branch: &str) -> Vec<(String, String)> {
    git(clone, &["for-each-ref", "--format=%(refname) %(objectname)", &format!("refs/teamhub/backup/{branch}/")])
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(name, commit)| (name.to_string(), commit.to_string())))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_runner_a_tree_whose_branch_has_diverged_is_backed_up_reset_to_origin_and_taken_over() {
    let (bench, hub, host) = unattended("takeover-diverged-reset").await;
    let branch = "feature/WEB-1-login-form-validation";
    let first = carried_out_on_the_runner(&bench, &hub).await;
    let tree = std::path::PathBuf::from(first.worktree.clone().unwrap());
    let clone = std::path::PathBuf::from(&first.repo_path);
    let ours = git(&tree, &["rev-parse", "HEAD"]);
    // Main moves on, and the colleague starts the branch again from where it is now.
    let main_now = host.commit_on_main("NEWS.md", "main moved on\n", "Main moves on");
    let theirs = started_again_on_github(&host, branch);
    let second = carried_out_on_the_runner(&bench, &hub).await;
    let statuses = statuses_of(&bench, second.id).await;
    let kept = backups_in(&clone, branch);
    let reset = format!(
        "Branch {branch} had diverged from origin/{branch} (the local branch was at {}, origin's at {}); nobody is at this runner to bring them together, so the local tip is kept at {} and the branch now continues from origin's",
        &ours[..12],
        &theirs[..12],
        kept.first().map(|(name, _)| name.as_str()).unwrap_or_default()
    );

    // The tree changed hands, now at origin's commit with the second run's own on top of it.
    assert_eq!(second.worktree, first.worktree);
    assert_eq!(bench.thread(first.id).await.worktree, None);
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), theirs);
    assert!(tree.join("COLLEAGUE.md").exists());
    // The first run's commit is kept, and nothing else was: the tree had no changes.
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].1, ours);
    assert!(statuses.contains(&reset), "{statuses:?}");
    assert!(
        statuses.contains(&format!("Working tree ready: continuing branch {branch} in the tree of thread #{}, reset to origin/{branch}", first.id)),
        "{statuses:?}"
    );
    // The fork point is the one of the branch as it is now, not the one the first run had.
    assert_eq!(git(&clone, &["rev-parse", "origin/main"]), main_now);
    assert_ne!(first.base_commit, Some(main_now.clone()));
    assert_eq!(second.base_commit, Some(main_now));
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_runner_a_diverged_branch_whose_tree_is_gone_is_backed_up_and_reset_before_a_new_tree_is_made() {
    let (bench, hub, host) = unattended("new-tree-diverged-reset").await;
    let branch = "feature/WEB-1-login-form-validation";
    let first = carried_out_on_the_runner(&bench, &hub).await;
    let tree = std::path::PathBuf::from(first.worktree.clone().unwrap());
    let clone = std::path::PathBuf::from(&first.repo_path);
    let ours = git(&tree, &["rev-parse", "HEAD"]);

    // The tree is gone, so no thread hands one over: the local branch stays in the clone.
    git(&clone, &["worktree", "remove", "--force", tree.to_str().unwrap()]);

    let theirs = started_again_on_github(&host, branch);
    let second = carried_out_on_the_runner(&bench, &hub).await;
    let made = std::path::PathBuf::from(second.worktree.clone().unwrap());
    let detail = bench.desktop.run(move |core| core.thread(second.id)).await.unwrap();
    let statuses: Vec<&hub_desktop_core::model::ThreadEvent> = detail.events.iter().filter(|event| event.kind == EventKind::Status).collect();
    let kept = backups_in(&clone, branch);
    let reset = statuses.iter().position(|event| event.text.starts_with(&format!("Branch {branch} had diverged from origin/{branch}")));
    let ready = statuses.iter().position(|event| event.text.starts_with("Working tree ready:"));

    assert_ne!(made, tree);
    assert_eq!(git(&made, &["rev-parse", "HEAD^"]), theirs);
    assert!(made.join("COLLEAGUE.md").exists());
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].1, ours);
    assert!(matches!((reset, ready), (Some(reset), Some(ready)) if reset < ready), "{statuses:?}");

    let (reset, ready) = (statuses[reset.unwrap()], statuses[ready.unwrap()]);

    assert!(reset.text.contains(&format!("the local tip is kept at {} and the branch now continues from origin's", kept[0].0)), "{}", reset.text);
    assert_eq!(reset.data, json!({ "caughtUp": true, "diverged": true, "backup": kept[0].0, "changes": null }));
    assert_eq!(ready.text, format!("Working tree ready: continuing branch {branch} from origin/main, reset to origin/{branch}"));
    assert_eq!(ready.data["caughtUp"], true);
    assert_eq!(ready.data["continued"], true);
    assert_eq!(second.base_commit, Some(git(&clone, &["rev-parse", "origin/main"])));
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_runner_the_uncommitted_changes_of_a_diverged_tree_are_kept_before_it_is_reset_and_no_stash_is_used() {
    let (bench, hub, host) = unattended("takeover-diverged-dirty").await;
    let branch = "feature/WEB-1-login-form-validation";
    let first = carried_out_on_the_runner(&bench, &hub).await;
    let tree = std::path::PathBuf::from(first.worktree.clone().unwrap());
    let clone = std::path::PathBuf::from(&first.repo_path);
    let ours = git(&tree, &["rev-parse", "HEAD"]);
    let admin = std::path::PathBuf::from(git(&tree, &["rev-parse", "--absolute-git-dir"]));

    // Left in the tree: a change to a tracked file and a file git does not know yet.
    write(&tree, "src/login.ts", "export const limit = 7;\n");
    write(&tree, "notes/draft.md", "not added yet\n");

    let theirs = started_again_on_github(&host, branch);
    let second = carried_out_on_the_runner(&bench, &hub).await;
    let statuses = statuses_of(&bench, second.id).await;
    let kept = backups_in(&clone, branch);
    let (tip, changes) = match kept.as_slice() {
        [tip, changes] if changes.0 == format!("{}-changes", tip.0) => (tip.clone(), changes.clone()),
        _ => panic!("{kept:?}"),
    };

    assert_eq!(tip.1, ours);
    assert_eq!(git(&clone, &["rev-parse", &format!("{}^", changes.0)]), ours);
    assert_eq!(git(&clone, &["show", &format!("{}:src/login.ts", changes.0)]), "export const limit = 7;");
    assert_eq!(git(&clone, &["show", &format!("{}:notes/draft.md", changes.0)]), "not added yet");
    assert_eq!(git(&clone, &["show", &format!("{}:agent-notes/WEB-1.md", changes.0)]), git(&clone, &["show", &format!("{ours}:agent-notes/WEB-1.md")]));
    // The tree is origin's: the change undone, the untracked file gone, no stash and no index of
    // the backup left behind.
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), theirs);
    assert_eq!(std::fs::read_to_string(tree.join("src/login.ts")).unwrap(), "export const limit = 5;\n");
    assert!(!tree.join("notes/draft.md").exists());
    assert_eq!(git(&clone, &["for-each-ref", "refs/stash"]), "");
    assert!(
        !std::fs::read_dir(&admin).unwrap().flatten().any(|entry| entry.file_name().to_string_lossy().starts_with("teamhub-backup-index")),
        "{admin:?}"
    );
    assert!(
        statuses.iter().any(|text| text.starts_with(&format!("Branch {branch} had diverged from origin/{branch}"))
            && text.contains(&format!("kept at {}, the tree's uncommitted changes at {},", tip.0, changes.0))),
        "{statuses:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_runner_a_thread_resumed_in_its_own_tree_whose_branch_has_diverged_is_never_reset() {
    let (bench, hub, host) = unattended("resume-diverged-runner").await;
    let branch = "feature/WEB-1-login-form-validation";
    let first = carried_out_on_the_runner(&bench, &hub).await;
    let tree = std::path::PathBuf::from(first.worktree.clone().unwrap());
    let clone = std::path::PathBuf::from(&first.repo_path);
    let ours = git(&tree, &["rev-parse", "HEAD"]);
    let theirs = started_again_on_github(&host, branch);
    let again = resumed(&bench, first.id).await;
    let statuses = statuses_of(&bench, first.id).await;
    let diverged = format!(
        "Branch {branch} has diverged from origin/{branch} (the tree is at {}, origin's at {}); nothing was reset, and this thread continues from the tree as it is",
        &ours[..12],
        &theirs[..12]
    );

    // The thread's own work stays under it: the turn ran on its commit, nothing was backed up.
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), ours);
    assert!(!tree.join("COLLEAGUE.md").exists());
    assert!(backups_in(&clone, branch).is_empty());
    assert_eq!((again.worktree, again.base_commit), (first.worktree, first.base_commit));
    assert!(statuses.iter().any(|text| text.starts_with(&diverged)), "{statuses:?}");
}

/// Says something to a thread at rest in its own tree, and waits for the turn that starts.
async fn resumed(bench: &Bench, id: i64) -> hub_desktop_core::model::Thread {
    let turns = bench.thread(id).await.turns;

    bench.desktop.run(move |core| core.say_to_thread(id, Some("Once more."))).await.unwrap();
    bench.until(id, "the turn after its resume", move |thread| thread.state == ThreadState::Done && thread.turns > turns).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_resumed_in_its_tree_is_first_brought_up_to_date_with_origin() {
    let (bench, _hub, repo) = ready("resume-behind").await;
    let branch = "feature/WEB-1-login-form-validation";
    let (id, tree, pushed) = rested_with_a_colleagues_push(&bench, &repo, branch).await;
    let before = bench.thread(id).await;
    let done = resumed(&bench, id).await;
    let statuses = statuses_of(&bench, id).await;

    assert_eq!(done.worktree, before.worktree);
    assert!(tree.join("COLLEAGUE.md").exists());
    // The resume fetched the colleague's commit, the tree was fast-forwarded to it, and the
    // turn's own commit came on top of it.
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), pushed);
    assert!(statuses.contains(&format!("Working tree brought up to date with origin/{branch}")), "{statuses:?}");
    assert!(!statuses.iter().any(|text| text.starts_with("Could not fetch")), "{statuses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_resumed_in_its_tree_with_changes_is_left_behind_origin_and_says_so() {
    let (bench, _hub, repo) = ready("resume-dirty").await;
    let branch = "feature/WEB-1-login-form-validation";
    let (id, tree, pushed) = rested_with_a_colleagues_push(&bench, &repo, branch).await;
    let before = git(&tree, &["rev-parse", "HEAD"]);

    write(&tree, "src/login.ts", "export const limit = 7;\n");
    resumed(&bench, id).await;

    let statuses = statuses_of(&bench, id).await;
    let behind = format!(
        "Branch {branch} is behind origin/{branch} (the tree is at {}, origin's at {}), and the tree could not be fast-forwarded to it",
        &before[..12],
        &pushed[..12]
    );

    // The tree was not moved: the turn committed the change it found on the commit it was at.
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), before);
    assert_eq!(git(&tree, &["show", "HEAD:src/login.ts"]), "export const limit = 7;");
    assert!(!tree.join("COLLEAGUE.md").exists());
    assert!(statuses.iter().any(|text| text.starts_with(&behind)), "{statuses:?}");
    assert!(!statuses.iter().any(|text| text.starts_with("Working tree brought up to date")), "{statuses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_resumed_in_its_tree_with_its_own_unpushed_commits_keeps_them() {
    let (bench, _hub, repo) = ready("resume-ahead").await;
    let branch = "feature/WEB-1-login-form-validation";
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(id, ThreadState::Done).await;
    let tree = std::path::PathBuf::from(done.worktree.clone().unwrap());

    // The branch is on origin, and the tree has a commit on top of it that is not pushed yet.
    git(&repo.clone, &["push", "-q", "origin", branch]);
    write(&tree, "UNPUSHED.md", "not on origin yet\n");
    git(&tree, &["add", "--all"]);
    git(&tree, &["commit", "-qm", "WEB-1: not pushed yet"]);

    let unpushed = git(&tree, &["rev-parse", "HEAD"]);
    let on_origin = git(&repo.clone, &["rev-parse", &format!("origin/{branch}")]);
    let again = resumed(&bench, id).await;
    let statuses = statuses_of(&bench, id).await;

    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), unpushed);
    assert_eq!(git(&tree, &["rev-parse", "HEAD~2"]), on_origin);
    assert_eq!(git(&repo.clone, &["rev-parse", &format!("origin/{branch}")]), on_origin);
    assert_eq!((again.worktree, again.base_commit), (done.worktree, done.base_commit));
    assert!(
        !statuses.iter().any(|text| text.starts_with("Working tree brought up to date") || text.contains("is behind origin/")),
        "{statuses:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_resumed_in_its_tree_whose_branch_has_diverged_from_origin_goes_on_from_its_tree_and_says_so() {
    let (bench, _hub, repo) = ready("resume-diverged").await;
    let branch = "feature/WEB-1-login-form-validation";
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(id, ThreadState::Done).await;
    let tree = std::path::PathBuf::from(done.worktree.clone().unwrap());
    let other = repo.root.path().join("colleague");
    let ours = git(&tree, &["rev-parse", "HEAD"]);

    git(repo.root.path(), &["clone", "-q", repo.origin.to_str().unwrap(), "colleague"]);
    git(&other, &["checkout", "-q", "-b", branch]);
    write(&other, "COLLEAGUE.md", "another start of the branch\n");
    git(&other, &["add", "--all"]);
    git(&other, &["commit", "-qm", "WEB-1: a colleague's start"]);
    git(&other, &["push", "-q", "origin", branch]);

    let theirs = git(&other, &["rev-parse", "HEAD"]);
    let again = resumed(&bench, id).await;
    let statuses = statuses_of(&bench, id).await;
    let diverged = format!(
        "Branch {branch} has diverged from origin/{branch} (the tree is at {}, origin's at {}); nothing was reset, and this thread continues from the tree as it is",
        &ours[..12],
        &theirs[..12]
    );

    // The turn ran in the tree as it was: nothing reset, nothing taken from origin.
    assert_eq!(git(&tree, &["rev-parse", "HEAD^"]), ours);
    assert!(!tree.join("COLLEAGUE.md").exists());
    assert_eq!(git(&repo.clone, &["rev-parse", &format!("origin/{branch}")]), theirs);
    assert_eq!((again.worktree, again.base_commit), (done.worktree, done.base_commit));
    assert!(statuses.iter().any(|text| text.starts_with(&diverged)), "{statuses:?}");
    assert!(!statuses.iter().any(|text| text.starts_with("Working tree brought up to date")), "{statuses:?}");
}

/// Makes every fetch of the clone take `seconds` before origin answers, and gives the file in
/// which each fetch leaves a line when it begins.
#[cfg(unix)]
fn slow_fetches(repo: &support::Repo, seconds: u32) -> std::path::PathBuf {
    let begun = repo.root.path().join("fetches-begun");
    let script = repo.root.path().join("slow-upload-pack");

    support::write_program(&script, &format!("#!/bin/sh\necho fetch >> '{}'\nsleep {seconds}\nexec git-upload-pack \"$@\"\n", begun.display()));
    git(&repo.clone, &["config", "remote.origin.uploadpack", script.to_str().unwrap()]);

    begun
}

/// Waits until `count` fetches have begun.
#[cfg(unix)]
async fn fetches_begun(begun: &Path, count: usize) {
    for _ in 0..200 {
        if std::fs::read_to_string(begun).map(|lines| lines.lines().count()).unwrap_or(0) >= count {
            return;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    panic!("fetch {count} never began");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_stopped_while_its_clone_is_fetched_starts_nothing_and_others_do_not_wait_for_that_fetch() {
    let (bench, _hub, repo) = ready("fetch-stopped").await;
    // Another clone of the project, whose fetches are not slow: a thread there does not wait for
    // the fetch of the first clone.
    let elsewhere = support::repo("fetch-stopped-elsewhere");
    let (here, there) = (repo.clone.to_string_lossy().into_owned(), elsewhere.clone.to_string_lossy().into_owned());
    let here = bench.desktop.run(move |core| core.map_repo("WEB", None, &here)).await.unwrap().id;
    let there = bench.desktop.run(move |core| core.map_repo("WEB", None, &there)).await.unwrap().id;
    let in_repo = |key: &str, kind: ThreadKind, instructions: &str, repo_id: i64| NewThread { repo_id: Some(repo_id), ..new_thread(key, kind, instructions) };
    let other = in_repo("WEB-2", ThreadKind::Analyse, "[fake:analyse]", there);
    let earlier = bench.desktop.run(move |core| core.start_thread(&other)).await.unwrap().id;

    bench.until_state(earlier, ThreadState::Done).await;

    let begun = slow_fetches(&repo, 5);
    let first = in_repo("WEB-1", ThreadKind::Implement, "", here);
    let id = bench.desktop.run(move |core| core.start_thread(&first)).await.unwrap().id;

    fetches_begun(&begun, 1).await;

    // The fetch does not hold up the queue: the other thread starts and ends meanwhile.
    bench.desktop.run(move |core| core.say_to_thread(earlier, Some("Once more."))).await.unwrap();
    bench.until_state(earlier, ThreadState::Done).await;

    assert_eq!(bench.thread(id).await.worktree, None, "the first thread is still fetching");

    let stopped = bench.desktop.stop_thread(id).await.unwrap();

    assert_eq!(stopped.state, ThreadState::Stopped);
    assert!(bench.desktop.wait_idle(Duration::from_secs(20)).await);

    let after = bench.desktop.run(move |core| core.thread(id)).await.unwrap();

    assert_eq!(after.thread.state, ThreadState::Stopped);
    assert_eq!(after.thread.worktree, None);
    assert!(bench.desktop.helper_pid(id).is_none());
    assert!(!after.events.iter().any(|event| event.text.starts_with("Working tree ready")), "{:?}", after.events);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn threads_of_one_clone_that_start_together_share_one_fetch() {
    let (bench, _hub, repo) = ready("fetch-shared").await;
    let begun = slow_fetches(&repo, 3);
    let first = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    let second = start(&bench, "WEB-2", ThreadKind::Analyse, "[fake:analyse]").await;

    bench.until_state(first, ThreadState::Done).await;
    bench.until_state(second, ThreadState::Done).await;

    assert_eq!(std::fs::read_to_string(&begun).unwrap().lines().count(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_stopped_and_resumed_while_its_clone_is_fetched_starts_once() {
    let (bench, _hub, repo) = ready("fetch-resumed").await;
    let begun = slow_fetches(&repo, 2);
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;

    fetches_begun(&begun, 1).await;
    bench.desktop.stop_thread(id).await.unwrap();
    bench.desktop.run(move |core| core.say_to_thread(id, None)).await.unwrap();

    // Once its first start has seen it stopped, it starts again, with a fetch of its own. A
    // second start beside the first would have had a helper of its own by the time that is over.
    fetches_begun(&begun, 2).await;
    bench.until(id, "working", |thread| thread.last_text.is_some()).await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let events = bench.desktop.run(move |core| core.thread(id)).await.unwrap().events;
    let ready = events.iter().filter(|event| event.text.starts_with("Working tree ready")).count();
    let turns = events.iter().filter(|event| event.text == "This will take a while.").count();

    assert_eq!(bench.thread(id).await.state, ThreadState::Running);
    assert_eq!((ready, turns), (1, 1), "{events:?}");

    bench.desktop.stop_thread(id).await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_thread_leaves_no_process_behind_even_when_the_agent_hangs() {
    let (bench, _hub, _repo) = ready("stop").await;

    for marker in ["[fake:slow]", "[fake:hang]"] {
        let id = start(&bench, "WEB-1", ThreadKind::Custom, marker).await;

        bench.until(id, "working", |thread| thread.last_text.is_some()).await;

        let pid = bench.desktop.helper_pid(id).expect("a working thread has a process");

        assert!(support::group_alive(pid));

        let stopped = bench.desktop.stop_thread(id).await.unwrap();

        assert_eq!(stopped.state, ThreadState::Stopped, "{marker}");
        assert!(!support::group_alive(pid), "{marker}: the helper or something it started is still alive");
        assert!(bench.desktop.helper_pid(id).is_none());

        let last = bench.desktop.run(move |core| core.thread(id)).await.unwrap().events.pop().unwrap();

        assert_eq!((last.kind, last.text.as_str()), (EventKind::Status, "Stopped."));

        // The tree is clean, so it can go; the thread on the same issue then starts afresh.
        bench.desktop.remove_worktree(id).await.unwrap();
    }
}

/// A program the agent leaves in a session of its own is out of the helper's process group,
/// as Claude Code leaves every background command; on Linux the helper's keeper ends it with
/// the turn, whether the turn ends by itself or is stopped (TEAM-94, `process_tree`).
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_the_agent_left_in_a_session_of_its_own_ends_with_its_turn() {
    let (bench, _hub, _repo) = ready("detached").await;
    let running = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')));

    for (key, marker) in [("WEB-1", "[fake:detach]"), ("WEB-2", "[fake:detach-and-wait]")] {
        let id = start(&bench, key, ThreadKind::Custom, marker).await;
        if marker == "[fake:detach-and-wait]" {
            bench.until(id, "working", |thread| thread.last_text.as_deref() == Some("This will take a while.")).await;
            assert_eq!(bench.desktop.stop_thread(id).await.unwrap().state, ThreadState::Stopped);
        } else {
            bench.until_state(id, ThreadState::Done).await;
        }

        for _ in 0..100 {
            if bench.desktop.helper_pid(id).is_none() {
                break;
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let events = bench.desktop.run(move |core| core.thread(id)).await.unwrap().events;
        let pid: u32 = events
            .iter()
            .find_map(|event| event.text.strip_prefix("Left a program running in a session of its own: "))
            .and_then(|rest| rest.trim_end_matches('.').parse().ok())
            .expect("the agent says which program it left");
        let session = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| stat.rsplit_once(") ")?.1.split_whitespace().nth(3).map(String::from));

        assert!(bench.desktop.helper_pid(id).is_none(), "{marker}: the helper still runs");

        for _ in 0..50 {
            if !running(pid) {
                break;
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        assert!(!running(pid), "{marker}: the program {pid} (session {:?}) outlived its turn", session(pid));
    }
}

/// A turn still under way when the core's runtime ends, as when the `hub` CLI returns from
/// `main` while a helper winds down, is ended as on a stop: the helper's keeper is asked to end
/// it, not killed, so a program the agent left in a session of its own does not go to the
/// system (TEAM-94).
#[cfg(target_os = "linux")]
#[test]
fn a_turn_under_way_when_the_runtime_ends_leaves_no_program_behind() {
    let running = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let (keeper, program, kept) = runtime.block_on(async {
        let (bench, hub, repo) = ready("runtime-ends").await;
        let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:detach-and-wait]").await;

        bench.until(id, "working", |thread| thread.last_text.as_deref() == Some("This will take a while.")).await;

        let keeper = bench.desktop.helper_pid(id).expect("the turn is under way");
        let events = bench.desktop.run(move |core| core.thread(id)).await.unwrap().events;
        let program: u32 = events
            .iter()
            .find_map(|event| event.text.strip_prefix("Left a program running in a session of its own: "))
            .and_then(|rest| rest.trim_end_matches('.').parse().ok())
            .expect("the agent says which program it left");

        (keeper, program, (bench, hub, repo))
    });

    assert!(running(program));

    runtime.shutdown_timeout(Duration::from_secs(5));

    for _ in 0..50 {
        if !running(program) && !running(keeper) {
            break;
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    assert!(!running(keeper), "the keeper {keeper} outlived the runtime");
    assert!(!running(program), "the program {program} outlived the runtime that ran its turn");

    drop(kept);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_a_failure_and_an_error_each_end_the_thread_as_failed_with_the_reason() {
    let (bench, hub, _repo) = ready("failures").await;
    let expectations = [
        ("[fake:crash]", "The agent process ended without a result (exit code 3).\nfake agent: simulated crash"),
        ("[fake:fail]", "The tests of the project do not pass and I could not find out why."),
        ("[fake:error]", "The model could not be reached."),
    ];

    for (marker, reason) in expectations {
        let id = start(&bench, "WEB-1", ThreadKind::Custom, marker).await;
        let failed = bench.until_state(id, ThreadState::Failed).await;
        let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
        let errors: Vec<&str> = detail.events.iter().filter(|event| event.kind == EventKind::Error).map(|event| event.text.as_str()).collect();

        assert_eq!(errors, vec![reason], "{marker}");
        assert_eq!(hub.run(failed.run_id.unwrap())["run"]["state"], "failed", "{marker}");
        assert!(bench.desktop.helper_pid(id).is_none());

        bench.desktop.remove_worktree(id).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_reads_through_the_servers_read_only_tools_and_cannot_call_the_rest() {
    let (bench, hub, _repo) = ready("read-only").await;
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:write-tool]").await;

    bench.until_state(id, ThreadState::Done).await;

    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let report = detail.events.iter().rev().find(|event| event.kind == EventKind::Message).unwrap();

    assert_eq!(
        report.text,
        "add_comment: add_comment is not a read-only tool of the server. To change something, propose it.; delete_everything: There is no tool called delete_everything"
    );
    // Only the read reached the server; the comment was never written.
    assert_eq!(hub.state().tool_calls, vec!["get_issue"]);
    assert!(hub.state().issues["WEB-1"].comments.is_empty());
    assert!(!hub.state().writes.iter().any(|(_, path, _)| path.contains("comments")));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_agent_commits_is_by_whom_git_names_on_this_computer() {
    let (bench, _hub, repo) = ready("author").await;

    git(&repo.clone, &["config", "user.name", "Ada Lovelace"]);
    git(&repo.clone, &["config", "user.email", "ada@example.invalid"]);

    // The agent commits in its own shell, under a name of its own making: Codex, whose sandbox closes the
    // person's configuration to it, does (TEAM-237).
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(id, ThreadState::Done).await;

    assert_eq!(
        git(&repo.clone, &["log", "-1", "--format=%an <%ae> / %cn <%ce>", done.branch.as_deref().unwrap()]),
        "Ada Lovelace <ada@example.invalid> / Ada Lovelace <ada@example.invalid>"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_without_a_shell_commits_through_the_app_and_a_reading_thread_cannot() {
    let (bench, _hub, repo) = ready("no-shell").await;

    git(&repo.clone, &["config", "commit.gpgsign", "false"]);
    git(&repo.clone, &["config", "user.name", "Ada"]);
    git(&repo.clone, &["config", "user.email", "ada@example.invalid"]);

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:no-shell]").await;
    let done = bench.until_state(id, ThreadState::Done).await;
    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let said = detail.events.iter().rev().find(|event| event.kind == EventKind::Message).unwrap();
    let short = git(&repo.clone, &["rev-parse", "--short", done.branch.as_deref().unwrap()]);

    assert_eq!(said.text, format!("commit_changes offered: true; answer: Committed {short} WEB-1: note the change"));
    assert_eq!(git(&repo.clone, &["log", "-1", "--format=%s", done.branch.as_deref().unwrap()]), "WEB-1: note the change");
    assert!(detail.events.iter().any(|event| event.text.contains("works without a shell")));

    let reading = {
        let mut new = new_thread("WEB-2", ThreadKind::Review, "[fake:no-shell]");

        new.branch = Some("feature/WEB-2-review".to_string());
        bench.desktop.run(move |core| core.start_thread(&new)).await.unwrap().id
    };

    bench.until_state(reading, ThreadState::Done).await;

    let refused = bench.desktop.run(move |core| core.thread(reading)).await.unwrap();
    let said = refused.events.iter().rev().find(|event| event.kind == EventKind::Message).unwrap();

    assert_eq!(said.text, "commit_changes offered: false; answer: This thread only reads; it has nothing to commit");
    assert_eq!(git(&repo.clone, &["rev-list", "--count", "origin/main..feature/WEB-2-review"]), "0");
}

// ---------- nothing leaves without a click ----------

#[tokio::test(flavor = "multi_thread")]
async fn proposals_change_nothing_until_decided_in_the_app_or_on_the_web() {
    let (bench, hub, _repo) = ready("proposals").await;
    let id = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:subtasks]").await;
    let done = bench.until_state(id, ThreadState::Done).await;
    let run_id = done.run_id.unwrap();
    let proposals = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals;

    assert_eq!(proposals.iter().map(|proposal| proposal.kind).collect::<Vec<_>>(), vec![ProposalKind::CreateSubtasks, ProposalKind::Transition]);
    assert_eq!(hub.state().issues.len(), 2);
    assert_eq!(hub.state().issues["WEB-1"].row.status_id, 1);
    assert_eq!(hub.run(run_id)["run"]["pendingProposals"], 2);

    // Subtasks: approved in the app, applied by the server.
    let subtasks = proposals[0].id;
    let decided = bench.desktop.run(move |core| core.decide_proposal(subtasks, true, None)).await.unwrap();

    assert_eq!(decided.state, ProposalState::Approved);
    assert_eq!(decided.result, json!({ "keys": ["WEB-3", "WEB-4"] }));
    assert_eq!(hub.state().issues["WEB-3"].row.parent_key.as_deref(), Some("WEB-1"));
    assert!(bench.desktop.run(move |core| core.decide_proposal(subtasks, true, None)).await.is_err());

    // The status change: rejected on the web, and the app learns of it.
    hub.decide_on_web(proposals[1].remote_id.unwrap(), false);
    bench.until(id, "no pending proposals", |thread| thread.pending_proposals == 0).await;

    let transition = proposals[1].id;
    let rejected = bench.desktop.run(move |core| core.pending_proposals().map(|pending| pending.len())).await.unwrap();

    assert_eq!(rejected, 0);
    assert_eq!(bench.desktop.run(move |core| Ok(core.thread(id)?.proposals[1].state)).await.unwrap(), ProposalState::Rejected);
    assert_eq!(hub.state().issues["WEB-1"].row.status_id, 1);
    assert!(bench.desktop.run(move |core| core.decide_proposal(transition, true, None)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_goes_out_only_after_the_click_and_only_the_commit_that_was_shown() {
    let (bench, hub, repo) = ready("push").await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let branch = thread.branch.clone().unwrap();

    assert_eq!(git(&repo.origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");

    let push_proposal = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals[1].id;
    let approve_blindly = bench.desktop.run(move |core| core.decide_proposal(push_proposal, true, None)).await.unwrap_err();

    assert!(approve_blindly.to_string().contains("from its preview"));

    let preview = bench.desktop.run(move |core| core.push_preview(id)).await.unwrap();

    assert_eq!(preview.branch, branch);
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.files[0].path, "agent-notes/WEB-1.md");
    assert!(preview.findings.is_empty() && preview.blocked.is_none());

    // The thread adds a commit after the preview was shown.
    let tree = std::path::PathBuf::from(thread.worktree.unwrap());

    write(&tree, "later.txt", "added after the person looked\n");
    git(&tree, &["add", "--all"]);
    git(&tree, &["commit", "-m", "WEB-1: later"]);

    let commit = preview.commit.clone();
    let pushed = bench.desktop.run(move |core| core.push(id, &commit, false)).await.unwrap();

    assert_eq!(git(&repo.origin, &["rev-parse", &format!("refs/heads/{branch}")]), preview.commit);
    assert_eq!(pushed.commit, preview.commit);
    assert_eq!(git(&repo.origin, &["rev-parse", "refs/heads/main"]), git(&repo.clone, &["rev-parse", "origin/main"]));

    let proposals = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals;

    assert_eq!(proposals[1].state, ProposalState::Approved);
    assert_eq!(proposals[2].state, ProposalState::Pending);

    // The pull request waits for the newer commit to be pushed too.
    let pull_request = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();

    assert_eq!((pull_request.base.as_str(), pull_request.head.as_str()), ("main", branch.as_str()));
    assert_eq!(pull_request.title, "WEB-1 Login form validation");
    assert!(!pull_request.pushed);
    assert!(bench
        .desktop
        .run(move |core| core.open_pull_request(id, "WEB-1 Login", ""))
        .await
        .unwrap_err()
        .to_string()
        .contains("Push the branch first"));

    // While the pull request is undecided the run waits; once it is there, the run ends with it.
    let run_id = thread.run_id.unwrap();

    bench.desktop.tick(true).await.unwrap();

    assert_eq!(hub.run(run_id)["run"]["state"], "waiting");
    assert!(bench.desktop.run(move |core| core.record_pull_request(id, "javascript:alert(1)")).await.is_err());

    // The run was told how the push went as soon as it was done.
    let on_run = |kind: &str| hub.run(run_id)["proposals"].as_array().unwrap().iter().find(|proposal| proposal["kind"] == kind).cloned().unwrap();

    assert_eq!((&on_run("push")["state"], &on_run("push")["result"]["commit"]), (&json!("approved"), &json!(preview.commit)));
    assert_eq!(on_run("pull_request")["state"], "pending");

    bench.desktop.run(move |core| core.record_pull_request(id, "https://github.com/acme/web/pull/7")).await.unwrap();
    assert_eq!(
        (&on_run("pull_request")["state"], &on_run("pull_request")["result"]["url"]),
        (&json!("approved"), &json!("https://github.com/acme/web/pull/7"))
    );
    bench.desktop.tick(true).await.unwrap();

    let run = hub.run(run_id);

    assert_eq!(run["run"]["state"], "succeeded");
    assert_eq!(run["run"]["branch"], branch);
    assert_eq!(run["run"]["pullRequestUrl"], "https://github.com/acme/web/pull/7");
    assert!(texts(run["events"].as_array().unwrap(), "status").iter().any(|text| text.starts_with("Pushed feature/WEB-1-login-form-validation at ")));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_gh_the_pull_request_is_opened_by_the_server_or_finished_in_the_browser() {
    let (bench, hub, repo) = ready("server-pr").await;
    let path = repo.clone.to_string_lossy().into_owned();

    // The clone's origin reads as a GitHub address; pushes still go to the folder.
    git(&repo.clone, &["config", &format!("url.{}.pushInsteadOf", repo.origin.to_string_lossy()), "https://github.com/acme/web.git"]);
    git(&repo.clone, &["config", "remote.origin.url", "https://github.com/acme/web.git"]);
    // The thread's fetch of that address fails here at once instead of going out to GitHub.
    git(&repo.clone, &["config", "protocol.https.allow", "never"]);
    bench.desktop.run(move |core| core.map_repo("WEB", Some("acme/web"), &path)).await.unwrap();

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let branch = thread.branch.clone().unwrap();
    let commit = bench.desktop.run(move |core| core.push_preview(id)).await.unwrap().commit;

    bench.desktop.run(move |core| core.push(id, &commit, false)).await.unwrap();

    // The server does not know the repository: only the browser is left.
    let preview = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();
    assert_eq!((preview.pushed, preview.can_create, preview.server_repo), (true, false, None));

    // It knows it but no GitHub App reaches it: the person still gets the page to finish on, and nothing is recorded.
    hub.state().issues.get_mut("WEB-1").unwrap().panels.insert("github".into(), json!({ "prs": [], "repos": [{ "id": 3, "fullName": "Acme/Web" }] }));
    hub.state().no_github_app = true;

    let preview = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();
    assert_eq!((preview.can_create, preview.server_repo), (true, Some(3)));

    let by_hand = bench.desktop.run(move |core| core.open_pull_request(id, "WEB-1 Login", "Adds validation.")).await.unwrap();
    assert_eq!(by_hand.url, None);
    assert!(by_hand.browser_url.as_deref().is_some_and(|url| url.starts_with("https://github.com/acme/web/compare/main...")), "{by_hand:?}");
    assert_eq!(bench.thread(id).await.pull_request_url, None);

    // With the App the server opens it, for exactly the branch that was pushed, and in the
    // name of whoever asked for the thread's run when their GitHub account is linked.
    hub.state().no_github_app = false;

    let opened = bench.desktop.run(move |core| core.open_pull_request(id, "WEB-1 Login", "Adds validation.")).await.unwrap();
    assert_eq!((opened.url.as_deref(), opened.browser_url), (Some("https://github.com/acme/web/pull/12"), None));
    assert_eq!(bench.thread(id).await.pull_request_url.as_deref(), Some("https://github.com/acme/web/pull/12"));

    let asked = hub.state().writes.iter().rev().find(|(_, path, _)| path.ends_with("/pull-request")).map(|(_, _, body)| body.clone()).unwrap();
    assert_eq!(
        asked,
        json!({ "repoId": 3, "head": branch, "base": "main", "title": "WEB-1 Login", "body": "Adds validation.", "runId": thread.run_id })
    );

    bench.desktop.tick(true).await.unwrap();
    assert_eq!(hub.run(thread.run_id.unwrap())["run"]["pullRequestUrl"], "https://github.com/acme/web/pull/12");
}

/// The app opens pull requests on GitHub, so a merge request on another host is not the thread's
/// own, even from a branch of the same name (TEAM-219).
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_request_on_gitlab_is_not_taken_for_the_threads_pull_request() {
    let (bench, hub, _repo) = ready("other-host-pr").await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let branch = bench.until_state(id, ThreadState::Done).await.branch.unwrap();
    let on_gitlab = json!({ "host": "gitlab", "headRef": branch, "state": "open", "url": "https://gitlab.example/acme/web/-/merge_requests/5" });
    let known = |prs: Value| hub.state().issues.get_mut("WEB-1").unwrap().panels.insert("github".into(), json!({ "prs": prs, "repos": [] }));

    known(json!([on_gitlab]));
    let preview = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();
    assert_eq!((preview.existing_url, bench.thread(id).await.pull_request_url), (None, None));

    // A server of before there were two hosts gives none: its pull requests are on GitHub.
    known(json!([on_gitlab, { "headRef": branch, "state": "open", "url": "https://github.com/acme/web/pull/7" }]));
    let preview = bench.desktop.run(move |core| core.pull_request_preview(id)).await.unwrap();
    assert_eq!(preview.existing_url.as_deref(), Some("https://github.com/acme/web/pull/7"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_declined_here_is_declined_on_the_run_and_an_older_server_is_simply_not_told() {
    let (bench, hub, _repo) = ready("declined").await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let run_id = thread.run_id.unwrap();
    let push = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals[1].clone();
    let push_id = push.id;

    // The settlement does not get through; the next round catches up.
    hub.state().runs_api = false;
    bench.desktop.run(move |core| core.decide_proposal(push_id, false, Some("Not this week."))).await.unwrap();
    hub.state().runs_api = true;

    let on_run =
        |hub: &FakeHub| hub.run(run_id)["proposals"].as_array().unwrap().iter().find(|proposal| proposal["kind"] == "push").cloned().unwrap();

    assert_eq!(on_run(&hub)["state"], "pending");
    bench.desktop.tick(true).await.unwrap();
    assert_eq!((&on_run(&hub)["state"], &on_run(&hub)["note"]), (&json!("rejected"), &json!("Not this week.")));

    // A server that cannot show such proposals: they are decided here all the same.
    let (bench, hub, _repo) = ready("declined-old-server").await;

    hub.state().shows_no_pushes = true;

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let thread = bench.until_state(id, ThreadState::Done).await;
    let proposals = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals;

    assert_eq!(proposals.iter().map(|proposal| proposal.remote_id.is_some()).collect::<Vec<_>>(), vec![true, false, false]);
    assert_eq!(hub.run(thread.run_id.unwrap())["proposals"].as_array().unwrap().len(), 1);

    let push_id = proposals[1].id;
    let declined = bench.desktop.run(move |core| core.decide_proposal(push_id, false, None)).await.unwrap();

    assert_eq!(declined.state, ProposalState::Rejected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_touches_ci_or_looks_like_a_secret_needs_a_second_confirmation() {
    let (bench, _hub, repo) = ready("risky").await;
    let id = start(&bench, "WEB-1", ThreadKind::Implement, "[fake:risky]").await;

    bench.until_state(id, ThreadState::Done).await;

    let preview = bench.desktop.run(move |core| core.push_preview(id)).await.unwrap();
    let found: Vec<(&str, Option<&str>)> = preview.findings.iter().map(|found| (found.kind.as_str(), found.path.as_deref())).collect();

    assert_eq!(found, vec![("ci", Some(".github/workflows/ci.yml")), ("secret", Some("src/config.txt"))]);

    let commit = preview.commit.clone();
    let refused = bench.desktop.run(move |core| core.push(id, &commit, false)).await.unwrap_err();

    assert!(matches!(refused, CoreError::NeedsConfirmation(_)), "{refused}");
    assert_eq!(git(&repo.origin, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");

    let commit = preview.commit.clone();

    bench.desktop.run(move |core| core.push(id, &commit, true)).await.unwrap();

    assert_eq!(git(&repo.origin, &["rev-parse", "refs/heads/feature/WEB-1-login-form-validation"]), preview.commit);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_the_server_refuses_goes_back_to_the_agent_and_a_trusted_kind_is_applied_at_once() {
    let (bench, hub, _repo) = ready("refused").await;

    hub.state().trusted = vec!["comment".to_string()];

    let id = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:bad-status]").await;

    bench.until_state(id, ThreadState::Done).await;

    let detail = bench.desktop.run(move |core| core.thread(id)).await.unwrap();
    let said = detail.events.iter().rev().find(|event| event.kind == EventKind::Message).unwrap();

    assert_eq!(said.text, "The first try was refused: Unknown status \"Shipped\" (valid: To Do, In Progress, In Review, Done)");
    assert_eq!(detail.proposals.len(), 1);
    assert_eq!(detail.proposals[0].payload, json!({ "status": "In Review" }));

    let other = start(&bench, "WEB-2", ThreadKind::Analyse, "[fake:analyse]").await;
    let done = bench.until_state(other, ThreadState::Done).await;
    let trusted = bench.desktop.run(move |core| core.thread(other)).await.unwrap().proposals.remove(0);

    assert_eq!((trusted.kind, trusted.state), (ProposalKind::Comment, ProposalState::Approved));
    assert_eq!(done.pending_proposals, 0);
    assert_eq!(hub.state().issues["WEB-2"].comments.len(), 1);
}

// ---------- without the runs API, after a restart, through the window's commands ----------

#[tokio::test(flavor = "multi_thread")]
async fn on_a_server_without_the_runs_api_threads_work_locally_and_approved_proposals_go_through_the_ordinary_api() {
    let (bench, hub, _repo) = ready("no-runs-api").await;

    hub.state().runs_api = false;

    let id = start(&bench, "WEB-1", ThreadKind::Implement, "").await;
    let done = bench.until_state(id, ThreadState::Done).await;
    let status = bench.desktop.run(|core| Ok(core.status())).await.unwrap();

    assert_eq!(done.run_id, None);
    assert_eq!(status.runner.runs_api, Some(false));
    assert!(hub.state().issues["WEB-1"].comments.is_empty());

    let comment = bench.desktop.run(move |core| core.thread(id)).await.unwrap().proposals[0].clone();

    assert_eq!((comment.kind, comment.remote_id), (ProposalKind::Comment, None));

    let comment_id = comment.id;
    let decided = bench.desktop.run(move |core| core.decide_proposal(comment_id, true, Some("fine"))).await.unwrap();

    assert_eq!(decided.state, ProposalState::Approved);
    assert_eq!(hub.state().issues["WEB-1"].comments[0].body, "Implemented on a branch; see the pull request. (WEB-1)");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_thread_can_be_told_more_in_the_same_session_and_gets_a_new_run() {
    let (bench, hub, _repo) = ready("follow-up").await;
    let id = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    let first = bench.until_state(id, ThreadState::Done).await;

    bench.desktop.tick(true).await.unwrap();
    bench.desktop.run(move |core| core.say_to_thread(id, Some("Also cover the empty password."))).await.unwrap();

    let second = bench.until(id, "a second turn", |thread| thread.state == ThreadState::Done && thread.turns == 6).await;
    let (first_run, second_run) = (first.run_id.unwrap(), second.run_id.unwrap());

    assert_ne!(first_run, second_run);
    assert_eq!(second.session_id, first.session_id);
    assert_eq!(second.worktree, first.worktree);
    assert_eq!(hub.run(first_run)["run"]["state"], "succeeded");
    assert_eq!(hub.run(second_run)["run"]["state"], "succeeded");
    assert_eq!(hub.run(second_run)["run"]["instructions"], "Also cover the empty password.");
    assert_eq!(texts(hub.run(second_run)["events"].as_array().unwrap(), "message"), vec!["Continuing. You said: Also cover the empty password."]);
    // What was said here is on the run as said by the person, and is not heard a second time.
    assert_eq!(texts(hub.run(second_run)["events"].as_array().unwrap(), "answer"), vec!["Also cover the empty password."]);
    assert!(!texts(hub.run(second_run)["events"].as_array().unwrap(), "status").iter().any(|line| line.starts_with("Said in the desktop app")));
    bench.desktop.tick(true).await.unwrap();
    assert_eq!(bench.desktop.run(move |core| core.thread(id)).await.unwrap().thread.turns, 6, "the thread does not answer its own echo");
    assert_eq!(git(std::path::Path::new(&second.repo_path), &["rev-list", "--count", "origin/main..feature/WEB-1-login-form-validation"]), "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_server_that_takes_no_answers_from_runners_what_was_said_is_a_line_of_the_runner() {
    let (bench, hub, _repo) = ready("follow-up-old-server").await;
    hub.state().refuses_runner_answers = true;
    let id = start(&bench, "WEB-1", ThreadKind::Analyse, "[fake:analyse]").await;
    bench.until_state(id, ThreadState::Done).await;

    bench.desktop.tick(true).await.unwrap();
    bench.desktop.run(move |core| core.say_to_thread(id, Some("Also cover the empty password."))).await.unwrap();

    let second = bench.until(id, "a second turn", |thread| thread.state == ThreadState::Done && thread.turns == 6).await;
    let events = hub.run(second.run_id.unwrap())["events"].clone();

    assert_eq!(texts(events.as_array().unwrap(), "status")[0], "Said in the desktop app: Also cover the empty password.");
    assert!(texts(events.as_array().unwrap(), "answer").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_left_working_when_the_app_died_is_marked_interrupted_and_can_be_resumed() {
    let (bench, _hub, _repo) = ready("restart").await;
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;

    bench.until(id, "working", |thread| thread.last_text.is_some()).await;

    // What the disk holds at the moment the app dies: a thread that says it is working.
    let died = support::TempDir::new("restart-died");

    for entry in std::fs::read_dir(bench.data.path().join("state")).unwrap().flatten() {
        std::fs::create_dir_all(died.path().join("state")).unwrap();
        std::fs::copy(entry.path(), died.path().join("state").join(entry.file_name())).unwrap();
    }

    bench.desktop.shutdown().await;

    let mut options = hub_desktop_core::OpenOptions::new(hub_desktop_core::config::Paths::under(died.path()), bench.keychain.clone());

    options.helper = Some(support::fake_agent());
    options.stop_grace = Duration::from_millis(400);

    let reopened = Desktop::open(options).unwrap();
    let detail = reopened.run(move |core| core.thread(id)).await.unwrap();

    assert_eq!(detail.thread.state, ThreadState::Stopped);
    assert!(detail.events.last().unwrap().text.starts_with("Interrupted"));
    assert_eq!(detail.thread.session_id.as_deref(), Some("fake-session-1"));

    // Resumed, it continues the same session in the same tree.
    reopened.run(|core| Ok(core.reconnect())).await.unwrap();
    reopened.run(move |core| core.say_to_thread(id, Some("Go on."))).await.unwrap();

    assert!(reopened.wait_idle(Duration::from_secs(10)).await);

    let resumed = reopened.run(move |core| core.thread(id)).await.unwrap();

    assert_eq!(resumed.thread.state, ThreadState::Done);
    assert_eq!(resumed.thread.worktree, detail.thread.worktree);
    assert!(resumed.events.iter().any(|event| event.text == "Continuing. You said: Go on."));
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_the_app_stops_every_working_thread() {
    let (bench, hub, _repo) = ready("shutdown").await;
    let id = start(&bench, "WEB-1", ThreadKind::Custom, "[fake:slow]").await;
    let working = bench.until(id, "working", |thread| thread.last_text.is_some()).await;
    let pid = bench.desktop.helper_pid(id).unwrap();

    bench.desktop.shutdown().await;

    assert_eq!(bench.thread(id).await.state, ThreadState::Stopped);
    assert_eq!(hub.run(working.run_id.unwrap())["run"]["state"], "cancelled");

    #[cfg(unix)]
    assert!(!support::group_alive(pid));
}

/// The helper's side of the contract: when its input closes, its parent is gone, and it ends
/// together with whatever it started.
#[cfg(unix)]
#[test]
fn a_helper_whose_parent_is_gone_ends_and_takes_its_children_along() {
    use std::io::{BufRead, Write};
    use std::os::unix::process::CommandExt;

    let folder = support::TempDir::new("orphan");
    let (program, _) = support::fake_agent();
    let mut child = std::process::Command::new(program)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id();
    // Built from the core's own types, so the test cannot drift from the protocol.
    let start = serde_json::to_string(&hub_desktop_core::protocol::ToSidecar::Start(Box::new(hub_desktop_core::protocol::StartThread {
        engine: None,
        thread: 1,
        prompt: "Issue WEB-1: x\n\n[fake:slow]".to_string(),
        cwd: folder.path().to_string_lossy().into_owned(),
        model: "m".to_string(),
        resume: None,
        max_turns: 5,
        rules: String::new(),
        allowed_tools: Vec::new(),
        denied_tools: Vec::new(),
        sandbox: None,
        hub_tools: Vec::new(),
        commit_tool: false,
        env: Default::default(),
    })))
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();

    writeln!(stdin, "{start}").unwrap();

    // Wait until it says it is working, which is after it started its child process.
    while let Some(Ok(line)) = lines.next() {
        if line.contains("This will take a while") {
            break;
        }
    }

    std::thread::sleep(Duration::from_millis(200));
    assert!(support::group_alive(pid));

    drop(stdin);
    child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    assert!(!support::group_alive(pid), "the helper's child outlived it");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_windows_commands_reach_the_same_core() {
    let (bench, _hub, repo) = ready("commands").await;
    let desktop = &bench.desktop;
    let status = commands::invoke(desktop, "status", Value::Null).await.unwrap();
    let dashboard = commands::invoke(desktop, "dashboard", Value::Null).await.unwrap();
    let issue = commands::invoke(desktop, "issue", json!({ "key": "WEB-1" })).await.unwrap();
    let check = commands::invoke(desktop, "check_repo", json!({ "path": repo.clone, "githubRepo": "acme/web" })).await.unwrap();
    let thread =
        commands::invoke(desktop, "start_thread", json!({ "issueKey": "WEB-1", "kind": "analyse", "instructions": "[fake:analyse]" })).await.unwrap();
    let id = thread["id"].as_i64().unwrap();

    bench.until_state(id, ThreadState::Done).await;

    let detail = commands::invoke(desktop, "thread", json!({ "id": id })).await.unwrap();
    let diff = commands::invoke(desktop, "thread_diff", json!({ "id": id })).await.unwrap();
    let unknown = commands::invoke(desktop, "format_disk", Value::Null).await.unwrap_err();
    let bad = commands::invoke(desktop, "issue", json!({})).await.unwrap_err();
    let missing = commands::invoke(desktop, "issue", json!({ "key": "WEB-99" })).await.unwrap_err();

    assert_eq!(status["online"], true);
    assert_eq!(status["runner"]["id"], desktop.core().settings().runner_id);
    assert_eq!(dashboard["dashboard"]["assigned"].as_array().unwrap().len(), 2);
    assert_eq!(issue["issue"]["key"], "WEB-1");
    assert_eq!(issue["project"]["statuses"].as_array().unwrap().len(), 4);
    assert_eq!(check["matches"], false);
    assert_eq!(thread["kind"], "analyse");
    assert_eq!(detail["thread"]["state"], "done");
    assert_eq!(detail["proposals"][0]["kind"], "comment");
    assert_eq!(diff["files"], json!([]));
    assert!(unknown.contains("no command called format_disk"));
    assert!(bad.contains("missing field"));
    assert_eq!(missing, "No such issue");

    for command in commands::COMMANDS {
        let answer = commands::invoke(desktop, command, json!({ "nonsense": true })).await;

        assert!(!answer.is_err_and(|error| error.contains("no command called")), "{command} is listed but not handled");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_on_the_server_arrive_through_the_live_stream_and_delegated_runs_start_by_themselves() {
    let (bench, hub, _repo) = ready("live").await;
    let mut events = bench.desktop.subscribe();

    bench.desktop.start_background();
    tokio::time::sleep(Duration::from_millis(400)).await;
    bench.desktop.run(|core| core.comment("WEB-1", "From somewhere.")).await.unwrap();

    let run_id = hub.delegate("WEB-2", "custom", "[fake:analyse]");
    let mut saw_issue = false;
    let mut delegated = None;

    for _ in 0..200 {
        while let Ok(event) = events.try_recv() {
            match event {
                AppEvent::DataChanged { scope, issue_key } if scope == "issue" && issue_key.as_deref() == Some("WEB-1") => saw_issue = true,
                AppEvent::Notify { title, thread_id, .. } if title.contains("delegated") => delegated = thread_id,
                _ => {}
            }
        }

        let finished = hub.run(run_id)["run"]["state"] == "succeeded";

        if saw_issue && delegated.is_some() && finished {
            break;
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(saw_issue, "the comment was announced on the live stream");
    assert_eq!(hub.run(run_id)["run"]["state"], "succeeded");
    assert_eq!(bench.thread(delegated.unwrap()).await.state, ThreadState::Done);

    bench.desktop.close();
}
