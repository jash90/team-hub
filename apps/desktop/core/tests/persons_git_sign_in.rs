//! Alone in its own test binary, because it changes the environment of the process: git's
//! global config is the person's own, with a credential helper that signs in to GitHub.

mod support;

use hub_desktop_core::commands;
use serde_json::json;
use support::cloud::PERSON_GITHUB_TOKEN;
use support::{git, FakeHub};

#[tokio::test(flavor = "multi_thread")]
async fn clone_reads_a_repository_with_the_persons_own_git_sign_in() {
    // GitHub that answers only to a token, and a person who signed git in with a credential
    // helper in their global git config (as `gh auth setup-git` does).
    let github = support::cloud::github("persons-sign-in").await;
    let home = support::TempDir::new("persons-sign-in-home");
    let config = home.path().join(".gitconfig");
    let helper = format!("!f() {{ test \"$1\" = get && echo username=x-access-token && echo password={PERSON_GITHUB_TOKEN}; }}; f");

    git(home.path(), &["config", "--file", &config.to_string_lossy(), "credential.helper", &helper]);
    std::env::set_var("GIT_CONFIG_GLOBAL", &config);

    let hub = FakeHub::start().await;
    let base = github.url.clone();
    let bench = support::open_with(support::TempDir::new("persons-sign-in"), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    let parent = support::TempDir::new("persons-sign-in-into");
    let cloned = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web", "parent": parent.path().to_string_lossy() })).await;

    assert!(cloned.is_ok(), "{cloned:?}");
    assert_eq!(std::fs::read_to_string(parent.path().join("web/README.md")).unwrap(), "# web\n");
    // Git signed in with the person's helper; the clone keeps no trace of the token.
    assert!(github.authorised_requests() > 0, "{:?}", github.requests.lock().unwrap());
    assert!(!std::fs::read_to_string(parent.path().join("web/.git/config")).unwrap().contains(PERSON_GITHUB_TOKEN));
}
