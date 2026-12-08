//! Alone in its own test binary, because it changes the environment of the process: the
//! person signed git in only in git's system-wide config, as Homebrew's git (`osxkeychain`)
//! and Git for Windows (`manager`) do by default, and their global config has no helper.

mod support;

use hub_desktop_core::commands;
use serde_json::json;
use support::cloud::PERSON_GITHUB_TOKEN;
use support::{git, FakeHub};

#[tokio::test(flavor = "multi_thread")]
async fn clone_reads_a_repository_with_a_credential_helper_of_the_system_wide_config() {
    let github = support::cloud::github("system-sign-in").await;
    let home = support::TempDir::new("system-sign-in-home");
    let system = home.path().join("gitconfig");
    let global = home.path().join(".gitconfig");
    let helper = format!("!f() {{ test \"$1\" = get && echo username=x-access-token && echo password={PERSON_GITHUB_TOKEN}; }}; f");

    git(home.path(), &["config", "--file", &system.to_string_lossy(), "credential.helper", &helper]);
    std::fs::write(&global, "").unwrap();
    std::env::remove_var("GIT_CONFIG_NOSYSTEM");
    std::env::set_var("GIT_CONFIG_SYSTEM", &system);
    std::env::set_var("GIT_CONFIG_GLOBAL", &global);

    let hub = FakeHub::start().await;
    let base = github.url.clone();
    let bench = support::open_with(support::TempDir::new("system-sign-in"), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    let parent = support::TempDir::new("system-sign-in-into");
    let copies_before = helper_copies();
    let cloned = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web", "parent": parent.path().to_string_lossy() })).await;

    assert!(cloned.is_ok(), "{cloned:?}");
    assert_eq!(std::fs::read_to_string(parent.path().join("web/README.md")).unwrap(), "# web\n");
    assert!(github.authorised_requests() > 0, "{:?}", github.requests.lock().unwrap());
    assert!(!std::fs::read_to_string(parent.path().join("web/.git/config")).unwrap().contains(PERSON_GITHUB_TOKEN));
    // The copy of the system-wide helpers git read is gone with the command.
    assert_eq!(helper_copies(), copies_before);
}

fn helper_copies() -> usize {
    std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|entry| entry.file_name().to_string_lossy().starts_with("hub-git-system-helpers-")).count()
}
