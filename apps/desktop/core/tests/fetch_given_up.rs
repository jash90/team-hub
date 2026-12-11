//! Alone in its own test binary, because it puts a fake `git` first on the `PATH` of the
//! process: a fetch given up on is asked to end (SIGTERM) before it is killed, so that git can
//! remove the lock files it holds in the clone, and one that does not end is still killed.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use hub_desktop_core::git;
use support::TempDir;

/// A git that holds the locks a fetch takes while it updates the clone's refs, and never ends
/// by itself. `on_term` is what it does on SIGTERM.
fn fake_git(folder: &Path, clone: &Path, on_term: &str) {
    let refs = clone.join(".git/refs/remotes/origin");
    let script = format!(
        "#!/bin/sh\n\
         echo $$ > '{pid}'\n\
         : > '{packed}'\n\
         : > '{branch}'\n\
         {on_term}\n\
         sleep 30 &\n\
         wait $!\n",
        pid = folder.join("pid").display(),
        packed = clone.join(".git/packed-refs.lock").display(),
        branch = refs.join("main.lock").display(),
    );

    std::fs::create_dir_all(&refs).unwrap();
    std::fs::write(folder.join("git"), script).unwrap();
    std::fs::set_permissions(folder.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn locks_under(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();

    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            found.extend(locks_under(&entry.path()));
        } else if entry.path().extension().is_some_and(|extension| extension == "lock") {
            found.push(entry.path());
        }
    }

    found
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|status| status.success())
}

#[test]
fn a_fetch_given_up_on_is_asked_to_end_before_it_is_killed() {
    let limit = Duration::from_secs(1);
    let original = std::env::var_os("PATH").unwrap_or_default();
    let with_fake = |folder: &Path| {
        let mut paths = vec![folder.to_path_buf()];

        paths.extend(std::env::split_paths(&original));
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
    };

    // A git that ends on SIGTERM and removes its locks, as git does.
    let fakes = TempDir::new("fetch-given-up-term");
    let clone = TempDir::new("fetch-given-up-term-clone");
    let marker = fakes.path().join("terminated");
    let on_term = format!(
        "trap 'rm -f \"{}\" \"{}\"; echo TERM > \"{}\"; kill $!; exit 143' TERM",
        clone.path().join(".git/packed-refs.lock").display(),
        clone.path().join(".git/refs/remotes/origin/main.lock").display(),
        marker.display()
    );

    fake_git(fakes.path(), clone.path(), &on_term);
    with_fake(fakes.path());

    let began = Instant::now();
    let given_up = git::fetch_within(clone.path(), None, limit);
    let took = began.elapsed();

    assert!(given_up.as_ref().is_err_and(|error| error.to_string().contains("origin did not answer within 1 seconds")), "{given_up:?}");
    assert!(marker.exists(), "git was not asked to end before it was killed");
    assert_eq!(locks_under(&clone.path().join(".git")), Vec::<std::path::PathBuf>::new());
    assert!(took < limit + Duration::from_millis(1800), "{took:?}");

    // A git that does not end on SIGTERM is killed after the grace.
    let fakes = TempDir::new("fetch-given-up-kill");
    let clone = TempDir::new("fetch-given-up-kill-clone");

    fake_git(fakes.path(), clone.path(), "trap '' TERM\nexec sleep 30");
    with_fake(fakes.path());

    let began = Instant::now();
    let given_up = git::fetch_within(clone.path(), None, limit);
    let took = began.elapsed();
    let pid = std::fs::read_to_string(fakes.path().join("pid")).unwrap();

    std::env::set_var("PATH", &original);

    assert!(given_up.is_err(), "{given_up:?}");
    assert!(took >= limit + Duration::from_secs(2) && took < limit + Duration::from_secs(10), "{took:?}");
    assert!(!alive(pid.trim()), "the git that ignored SIGTERM is still running");
}
