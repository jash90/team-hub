//! The repositories folder of the settings (TEAM-119): clones directly in it are mapped to
//! the projects whose repository they are, a mapping the person made always wins, several
//! clones of one repository are offered instead of guessed, a clone the person removed stays
//! removed, and *Clone…* clones into it.

mod support;

use std::path::{Path, PathBuf};

use hub_desktop_core::commands;
use hub_desktop_core::config::Paths;
use hub_desktop_core::model::{RepoMapping, RepositoriesFolder};
use hub_desktop_core::store::Store;
use serde_json::{json, Value};
use support::{git, Bench, FakeHub, TempDir};

/// A desktop app connected to a hub on which project WEB has the repositories acme/api and
/// Acme/Web.
async fn connected(label: &str) -> (Bench, FakeHub) {
    let hub = FakeHub::start().await;
    let bench = support::open(label);

    hub.state().repositories = Some(json!([{ "fullName": "acme/api", "defaultBranch": "main" }, { "fullName": "Acme/Web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    (bench, hub)
}

/// A clone (nothing committed) at `folder/name` whose origin is `url`.
fn clone_of(folder: &Path, name: &str, url: &str) -> PathBuf {
    let path = folder.join(name);

    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "--quiet"]);
    git(&path, &["remote", "add", "origin", url]);

    path
}

async fn set_folder(bench: &Bench, folder: Option<&Path>) -> Result<Value, String> {
    let mut settings = serde_json::to_value(bench.desktop.core().settings()).unwrap();

    settings["repositoriesFolder"] = folder.map_or(Value::Null, |folder| json!(folder.to_string_lossy()));
    commands::invoke(&bench.desktop, "save_settings", settings).await
}

async fn mappings(bench: &Bench) -> Vec<RepoMapping> {
    bench.desktop.run(|core| core.repos()).await.unwrap().into_iter().map(|status| status.mapping).collect()
}

async fn rescan(bench: &Bench) -> RepositoriesFolder {
    serde_json::from_value(commands::invoke(&bench.desktop, "rescan_repos", Value::Null).await.unwrap()).unwrap()
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_in_the_repositories_folder_is_mapped_to_the_project_whose_repository_it_is() {
    let (bench, _hub) = connected("folder-found").await;
    let folder = TempDir::new("folder-found-clones");
    // The forms of a GitHub address a person's clones have: https with .git, ssh without,
    // the letters' case as they typed it.
    let web = clone_of(folder.path(), "web", "https://github.com/acme/web.git");
    let api = clone_of(folder.path(), "the-api", "git@github.com:Acme/API");

    clone_of(folder.path(), "other", "https://github.com/acme/other.git");
    std::fs::create_dir_all(folder.path().join("notes")).unwrap();
    // Only the top level is looked at.
    clone_of(&folder.path().join("deeper"), "web-2", "https://github.com/acme/web.git");

    // Nothing is mapped before the folder is set.
    assert!(mappings(&bench).await.is_empty());

    let saved = set_folder(&bench, Some(folder.path())).await.unwrap();

    assert_eq!(saved["repositoriesFolder"], text(folder.path()));

    // Saving the folder looked into it at once, before anyone lists the repositories (the
    // runner finds them so): both are mapped, under the server's names, and said to be found there.
    let mut found = Store::open(&Paths::under(bench.data.path()).database()).unwrap().repos().unwrap();

    found.sort_by(|a, b| a.path.cmp(&b.path));

    let found: Vec<_> = found.iter().map(|mapping| (mapping.project_key.as_str(), mapping.github_repo.as_deref(), mapping.path.clone(), mapping.found_in.clone())).collect();

    assert_eq!(
        found,
        vec![
            ("WEB", Some("acme/api"), text(&api), Some(text(folder.path()))),
            ("WEB", Some("Acme/Web"), text(&web), Some(text(folder.path()))),
        ]
    );

    let listed = bench.desktop.run(|core| core.repos()).await.unwrap();

    assert!(listed.iter().all(|status| status.remote_matches == Some(true)), "{listed:?}");

    let view = rescan(&bench).await;

    assert_eq!((view.folder, view.candidates.len(), view.problem), (Some(text(folder.path())), 0, None));
    assert_eq!(mappings(&bench).await.len(), 2, "looking again maps nothing twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mapping_the_person_made_is_never_replaced() {
    let (bench, _hub) = connected("folder-hand").await;
    let elsewhere = TempDir::new("folder-hand-elsewhere");
    let mine = clone_of(elsewhere.path(), "my-web", "https://github.com/acme/web");
    let path = text(&mine);
    let hand = bench.desktop.run(move |core| core.map_repo("WEB", Some("Acme/Web"), &path)).await.unwrap();
    let folder = TempDir::new("folder-hand-clones");

    clone_of(folder.path(), "web", "git@github.com:acme/web.git");
    set_folder(&bench, Some(folder.path())).await.unwrap();
    rescan(&bench).await;

    // A mapping made without the repository's name counts by its clone's origin too.
    let unnamed = TempDir::new("folder-hand-unnamed");
    let api = clone_of(unnamed.path(), "api", "https://github.com/acme/api.git");
    let path = text(&api);
    let unnamed_mapping = bench.desktop.run(move |core| core.map_repo("WEB", None, &path)).await.unwrap();

    clone_of(folder.path(), "api", "https://github.com/acme/api.git");
    rescan(&bench).await;

    let mut kept = mappings(&bench).await;

    kept.sort_by_key(|mapping| mapping.id);
    assert_eq!(kept, vec![hand, unnamed_mapping]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_mapped_to_a_project_while_a_clone_it_mapped_without_a_name_cannot_be_read() {
    let (bench, _hub) = connected("folder-unread").await;
    let drive = TempDir::new("folder-unread-drive");
    let mine = clone_of(drive.path(), "web", "https://github.com/acme/web.git");
    let path = text(&mine);
    let hand = bench.desktop.run(move |core| core.map_repo("WEB", None, &path)).await.unwrap();
    let folder = TempDir::new("folder-unread-clones");

    // The drive with that clone is not mounted now: it may well be a clone of acme/web.
    std::fs::remove_dir_all(&mine).unwrap();
    clone_of(folder.path(), "web", "https://github.com/acme/web.git");
    set_folder(&bench, Some(folder.path())).await.unwrap();
    rescan(&bench).await;
    assert_eq!(mappings(&bench).await, vec![hand.clone()]);

    // A clone mapped without a name that has no origin is no repository's: the folder's clone is mapped.
    let id = hand.id;

    commands::invoke(&bench.desktop, "unmap_repo", json!({ "id": id })).await.unwrap();

    let plain = drive.path().join("plain");

    std::fs::create_dir_all(&plain).unwrap();
    git(&plain, &["init", "--quiet"]);

    let path = text(&plain);

    bench.desktop.run(move |core| core.map_repo("WEB", None, &path)).await.unwrap();
    rescan(&bench).await;

    let found: Vec<_> = mappings(&bench).await.into_iter().filter_map(|mapping| mapping.found_in.map(|_| mapping.path)).collect();

    assert_eq!(found, vec![text(&folder.path().join("web"))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn several_clones_of_one_repository_are_offered_and_the_person_picks_one() {
    let (bench, _hub) = connected("folder-several").await;
    let folder = TempDir::new("folder-several-clones");
    let first = clone_of(folder.path(), "web", "https://github.com/acme/web.git");
    let second = clone_of(folder.path(), "web-old", "ssh://git@github.com/Acme/Web");

    set_folder(&bench, Some(folder.path())).await.unwrap();

    let view = rescan(&bench).await;

    assert!(mappings(&bench).await.is_empty(), "the app does not guess");
    assert_eq!(view.candidates.len(), 1);
    assert_eq!((view.candidates[0].project_key.as_str(), view.candidates[0].github_repo.as_str()), ("WEB", "Acme/Web"));
    assert_eq!(view.candidates[0].paths, vec![text(&first), text(&second)]);

    // The person picks one: a mapping of theirs, and nothing is offered any more.
    let path = text(&second);
    let picked = bench.desktop.run(move |core| core.map_repo("WEB", Some("Acme/Web"), &path)).await.unwrap();

    assert_eq!(picked.found_in, None);

    // Not only after *Rescan*: the list read next knows it at once.
    let view: RepositoriesFolder = serde_json::from_value(commands::invoke(&bench.desktop, "repositories_folder", Value::Null).await.unwrap()).unwrap();

    assert!(view.candidates.is_empty(), "{view:?}");
    assert_eq!(mappings(&bench).await, vec![picked]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_the_person_removed_is_not_mapped_again() {
    let (bench, _hub) = connected("folder-removed").await;
    let folder = TempDir::new("folder-removed-clones");
    // Named as *Clone…* names it, after the server's spelling.
    let web = clone_of(folder.path(), "Web", "https://github.com/acme/web.git");

    set_folder(&bench, Some(folder.path())).await.unwrap();

    let found = mappings(&bench).await;

    assert_eq!(found.len(), 1);

    let id = found[0].id;

    commands::invoke(&bench.desktop, "unmap_repo", json!({ "id": id })).await.unwrap();

    // A clone that came into the folder since is found when the list is read, without
    // *Rescan*; the removed one is not mapped again.
    let api = clone_of(folder.path(), "api", "https://github.com/acme/api.git");
    let listed = mappings(&bench).await;

    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!((listed[0].path.clone(), listed[0].found_in.clone()), (text(&api), Some(text(folder.path()))));

    let view = rescan(&bench).await;

    assert_eq!(mappings(&bench).await, listed, "removed stays removed");
    // Its folder is still there, so *Clone…* has to clone it elsewhere.
    assert_eq!(view.taken, ["Acme/Web", "acme/api"]);

    // Chosen by hand again, it is the person's mapping.
    let path = text(&web);
    let again = bench.desktop.run(move |core| core.map_repo("WEB", Some("Acme/Web"), &path)).await.unwrap();

    assert_eq!(again.found_in, None);
    assert!(mappings(&bench).await.contains(&again));
}

#[tokio::test(flavor = "multi_thread")]
async fn clone_goes_into_the_repositories_folder_unless_another_folder_is_chosen() {
    let github = support::cloud::github("folder-clone").await;
    let hub = FakeHub::start().await;
    let base = text(github.root.path());
    let bench = support::open_with(TempDir::new("folder-clone"), move |options| options.clone_base = Some(base));

    hub.state().repositories = Some(json!([{ "fullName": "acme/web", "defaultBranch": "main" }]));
    bench.connect(&hub).await;

    // Without a folder in the settings, a clone needs a folder chosen.
    let refused = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web" })).await.unwrap_err();

    assert!(refused.contains("set a repositories folder in Settings"), "{refused}");

    let folder = TempDir::new("folder-clone-into");

    set_folder(&bench, Some(folder.path())).await.unwrap();

    let mapping = commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web" })).await.unwrap();
    let clone = folder.path().join("web");

    assert_eq!((mapping["path"].as_str(), &mapping["foundIn"]), (Some(text(&clone).as_str()), &Value::Null));
    assert_eq!(std::fs::read_to_string(clone.join("README.md")).unwrap(), "# web\n");
    assert_eq!(mappings(&bench).await.len(), 1, "the clone is not found a second time");

    // The folder dialog still picks another place.
    let other = TempDir::new("folder-clone-other");
    let unmapped = mapping["id"].as_i64().unwrap();

    commands::invoke(&bench.desktop, "unmap_repo", json!({ "id": unmapped })).await.unwrap();
    commands::invoke(&bench.desktop, "clone_repo", json!({ "projectKey": "web", "githubRepo": "acme/web", "parent": text(other.path()) })).await.unwrap();
    assert!(other.path().join("web/README.md").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_repositories_folder_is_a_folder_on_this_computer_or_nothing() {
    let (bench, _hub) = connected("folder-setting").await;
    let file = TempDir::new("folder-setting-file");

    std::fs::write(file.path().join("a-file"), "").unwrap();

    for bad in [text(&file.path().join("a-file")), text(&file.path().join("missing")), "relative/folder".to_string()] {
        let refused = set_folder(&bench, Some(Path::new(&bad))).await.unwrap_err();

        assert!(refused.contains("is not a folder on this computer"), "{bad}: {refused}");
    }

    assert_eq!(bench.desktop.core().settings().repositories_folder, None);

    // Set, then cleared: an empty one is none, and nothing is looked into.
    let gone = TempDir::new("folder-setting-gone");

    set_folder(&bench, Some(gone.path())).await.unwrap();
    assert_eq!(bench.desktop.core().settings().repositories_folder, Some(text(gone.path())));

    // A folder gone since it was set does not stop the other settings from being saved, and
    // Repositories says why nothing is found there.
    let gone_path = gone.path().to_path_buf();

    drop(gone);

    let mut settings = serde_json::to_value(bench.desktop.core().settings()).unwrap();

    settings["maxTurns"] = json!(42);
    commands::invoke(&bench.desktop, "save_settings", settings).await.unwrap();
    assert_eq!(bench.desktop.core().settings().max_turns, 42);

    let problem = rescan(&bench).await.problem.unwrap_or_default();

    assert!(problem.contains(&format!("{} is not a folder on this computer any more", gone_path.display())), "{problem}");

    let mut settings = serde_json::to_value(bench.desktop.core().settings()).unwrap();

    settings["repositoriesFolder"] = json!("  ");
    commands::invoke(&bench.desktop, "save_settings", settings).await.unwrap();
    assert_eq!(bench.desktop.core().settings().repositories_folder, None);
    assert_eq!(rescan(&bench).await, RepositoriesFolder { folder: None, candidates: Vec::new(), taken: Vec::new(), scanned_at: None, problem: None });
}
