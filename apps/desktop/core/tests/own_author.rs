//! Alone in its own test binary, because it changes the environment of the process: who git on a runner
//! says makes commits is only whom its keeper named, never what git makes up of the machine.

mod support;

use hub_desktop_core::git::own_author;
use support::{git, TempDir};

#[test]
fn the_runners_own_author_is_whom_its_keeper_named_and_nobody_otherwise() {
    let home = TempDir::new("own-author");
    let global = home.path().join("gitconfig");
    let named = || own_author().map(|author| format!("{} <{}>", author.name, author.email));

    for variable in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "EMAIL"] {
        std::env::remove_var(variable);
    }

    // A container as the image is: no configuration at all.
    std::fs::write(&global, "").unwrap();
    std::env::set_var("GIT_CONFIG_GLOBAL", &global);
    assert_eq!(named(), None);

    // Half of it is nobody yet.
    git(home.path(), &["config", "--file", &global.to_string_lossy(), "user.name", "Build Bot"]);
    assert_eq!(named(), None);

    git(home.path(), &["config", "--file", &global.to_string_lossy(), "user.email", "bot@example.invalid"]);
    assert_eq!(named().as_deref(), Some("Build Bot <bot@example.invalid>"));

    // The variables count more, as they do for git.
    std::env::set_var("GIT_AUTHOR_NAME", "Night Bot");
    std::env::set_var("GIT_AUTHOR_EMAIL", "night@example.invalid");
    assert_eq!(named().as_deref(), Some("Night Bot <night@example.invalid>"));
}
