//! Alone in its own test binary, because it changes the environment of the process: of git's
//! system-wide config, the person's own sign-in reads the credential helpers and nothing else.

mod support;

use hub_desktop_core::commands;
use serde_json::json;
use support::cloud::PERSON_GITHUB_TOKEN;
use support::{git, FakeHub};

#[tokio::test(flavor = "multi_thread")]
async fn clone_reads_only_the_credential_helpers_of_the_system_wide_config() {
    let github = support::cloud::github("system-ignored").await;
    let home = support::TempDir::new("system-ignored-home");
    let system = home.path().join("gitconfig");
    let global = home.path().join(".gitconfig");
    let file = system.to_string_lossy().to_string();
    let helper = format!("!f() {{ test \"$1\" = get && echo username=x-access-token && echo password={PERSON_GITHUB_TOKEN}; }}; f");

    // The helper is offered to this host only. Were the rest of the file read, git would send
    // the clone to an address where nothing answers.
    git(home.path(), &["config", "--file", &file, &format!("credential.{}.helper", github.url), &helper]);
    git(home.path(), &["config", "--file", &file, "url.http://127.0.0.1:1/.insteadOf", &format!("{}/", github.url)]);
    std::fs::write(&global, "").unwrap();
    std::env::remove_var("GIT_CONFIG_NOSYSTEM");
    std::env::set_var("GIT_CONFIG_SYSTEM", &system);
    std::env::set_var("GIT_CONFIG_GLOBAL", &global);

    let hub = FakeHub::start().await;
    let base = github.url.clone();
    let bench = support::open_with(support::TempDir::new("system-ignored"), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    let parent = support::TempDir::new("system-ignored-into");
    let cloned = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web", "parent": parent.path().to_string_lossy() })).await;

    assert!(cloned.is_ok(), "{cloned:?}");
    assert_eq!(std::fs::read_to_string(parent.path().join("web/README.md")).unwrap(), "# web\n");
    assert!(github.authorised_requests() > 0, "{:?}", github.requests.lock().unwrap());
}
