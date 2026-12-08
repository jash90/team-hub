//! Alone in its own test binary, because it changes the environment of the process: the
//! credential helpers of git's system-wide config come before the person's global config, as
//! in git itself, so an empty `credential.helper` there still clears them.

mod support;

use hub_desktop_core::commands;
use serde_json::json;
use support::cloud::PERSON_GITHUB_TOKEN;
use support::{git, FakeHub};

#[tokio::test(flavor = "multi_thread")]
async fn a_global_empty_credential_helper_still_clears_the_system_wide_ones() {
    let github = support::cloud::github("system-order").await;
    let home = support::TempDir::new("system-order-home");
    let system = home.path().join("gitconfig");
    let global = home.path().join(".gitconfig");
    let helper = format!("!f() {{ test \"$1\" = get && echo username=x-access-token && echo password={PERSON_GITHUB_TOKEN}; }}; f");

    git(home.path(), &["config", "--file", &system.to_string_lossy(), "credential.helper", &helper]);
    git(home.path(), &["config", "--file", &global.to_string_lossy(), "credential.helper", ""]);
    std::env::remove_var("GIT_CONFIG_NOSYSTEM");
    std::env::set_var("GIT_CONFIG_SYSTEM", &system);
    std::env::set_var("GIT_CONFIG_GLOBAL", &global);

    let hub = FakeHub::start().await;
    let base = github.url.clone();
    let bench = support::open_with(support::TempDir::new("system-order"), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    let parent = support::TempDir::new("system-order-into");
    let cloned = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web", "parent": parent.path().to_string_lossy() })).await;

    assert!(cloned.as_ref().is_err_and(|error| error.to_string().contains("Sign git in")), "{cloned:?}");
    assert_eq!(github.authorised_requests(), 0, "{:?}", github.requests.lock().unwrap());
}
