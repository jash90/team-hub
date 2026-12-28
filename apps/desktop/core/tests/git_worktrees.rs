//! Working trees, diffs and pushes on real temporary repositories.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use hub_desktop_core::git;
use hub_desktop_core::push_guard;
use support::{git as run, repo, write, Repo};

/// The main clone's checkout as a thread must leave it: HEAD, branch, index and files.
fn fingerprint(clone: &Path) -> (String, String, String, String) {
    (
        run(clone, &["rev-parse", "HEAD"]),
        run(clone, &["rev-parse", "--abbrev-ref", "HEAD"]),
        run(clone, &["status", "--porcelain"]),
        std::fs::read_to_string(clone.join("src/login.ts")).unwrap(),
    )
}

#[test]
fn a_thread_gets_a_new_branch_named_for_its_issue_and_the_dirty_main_clone_is_untouched() {
    let repo = repo("worktree-new");

    write(&repo.clone, "src/login.ts", "export const limit = 99; // my own unfinished work\n");
    write(&repo.clone, "scratch.txt", "untracked\n");

    let before = fingerprint(&repo.clone);
    let branch = hub_core::keys::suggest_branch_name("WEB-12", "Błąd logowania: 500", "Bug");
    let tree = repo.root.path().join("trees/web-12-t1");
    let made = git::create_worktree(&repo.clone, &tree, &branch).unwrap();

    assert_eq!(branch, "fix/WEB-12-blad-logowania-500");
    assert_eq!(made.branch, branch);
    assert_eq!(made.base, "origin/main");
    assert!(!made.continued);
    assert_eq!(made.base_commit, run(&repo.clone, &["rev-parse", "origin/main"]));
    assert_eq!(run(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);
    // The tree starts from the server's main, not from what is lying in the main clone.
    assert_eq!(std::fs::read_to_string(tree.join("src/login.ts")).unwrap(), "export const limit = 5;\n");
    assert!(!tree.join("scratch.txt").exists());

    write(&tree, "src/login.ts", "export const limit = 10;\n");
    run(&tree, &["commit", "-am", "WEB-12: raise the limit"]);

    assert_eq!(fingerprint(&repo.clone), before);
}

#[test]
fn a_new_branch_starts_from_the_named_base_only_when_the_clone_has_fetched_it() {
    let repo = repo("worktree-base");

    run(&repo.clone, &["push", "origin", "HEAD:refs/heads/develop"]);
    run(&repo.clone, &["fetch", "origin"]);

    let named = git::create_worktree_from(&repo.clone, &repo.root.path().join("trees/a"), "feature/WEB-1", Some("develop"), git::OnDiverged::Refuse).unwrap();
    let unknown = git::create_worktree_from(&repo.clone, &repo.root.path().join("trees/b"), "feature/WEB-2", Some("release"), git::OnDiverged::Refuse).unwrap();
    let unusable = git::create_worktree_from(&repo.clone, &repo.root.path().join("trees/c"), "feature/WEB-3", Some("--all"), git::OnDiverged::Refuse).unwrap();

    assert_eq!(named.base, "origin/develop");
    assert_eq!(unknown.base, "origin/main");
    assert_eq!(unusable.base, "origin/main");
}

#[test]
fn a_continued_branch_keeps_the_base_it_left_not_the_one_named_now() {
    let repo = repo("worktree-continued-base");

    // develop moves ahead of main; one branch leaves main, another leaves develop.
    run(&repo.clone, &["branch", "feature/WEB-1-from-main"]);
    run(&repo.clone, &["checkout", "-q", "-b", "develop"]);
    write(&repo.clone, "DEVELOP.md", "develop\n");
    run(&repo.clone, &["add", "--all"]);
    run(&repo.clone, &["commit", "-qm", "Develop work"]);
    run(&repo.clone, &["push", "-q", "origin", "develop"]);
    run(&repo.clone, &["push", "-q", "origin", "HEAD:refs/heads/feature/WEB-2-from-develop"]);
    // develop moves on after the branch left it; main stays behind the branch's fork point.
    write(&repo.clone, "LATER.md", "later\n");
    run(&repo.clone, &["add", "--all"]);
    run(&repo.clone, &["commit", "-qm", "Later develop work"]);
    run(&repo.clone, &["push", "-q", "origin", "develop"]);
    run(&repo.clone, &["checkout", "-q", "main"]);
    run(&repo.clone, &["fetch", "-q", "origin"]);

    let main_born = git::create_worktree_from(&repo.clone, &repo.root.path().join("trees/a"), "feature/WEB-1-from-main", Some("develop"), git::OnDiverged::Refuse).unwrap();
    let develop_born =
        git::create_worktree_from(&repo.clone, &repo.root.path().join("trees/b"), "feature/WEB-2-from-develop", Some("develop"), git::OnDiverged::Refuse).unwrap();

    assert!(main_born.continued && develop_born.continued);
    assert_eq!((main_born.base.as_str(), main_born.base_commit.clone()), ("origin/main", run(&repo.clone, &["rev-parse", "origin/main"])));
    assert_eq!(
        (develop_born.base.as_str(), develop_born.base_commit.clone()),
        ("origin/develop", run(&repo.clone, &["rev-parse", "origin/develop~1"]))
    );
}

#[test]
fn an_existing_branch_is_continued_whether_it_is_local_or_only_on_the_server() {
    let repo = repo("worktree-existing");

    run(&repo.clone, &["branch", "feature/WEB-1-login-form-validation"]);
    run(&repo.clone, &["push", "origin", "HEAD:refs/heads/feature/WEB-2-remote-only"]);
    run(&repo.clone, &["fetch", "origin"]);

    let local = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), "feature/WEB-1-login-form-validation").unwrap();
    let remote = git::create_worktree(&repo.clone, &repo.root.path().join("trees/b"), "feature/WEB-2-remote-only").unwrap();

    assert!(local.continued && remote.continued);
    assert_eq!(run(&remote.path, &["rev-parse", "--abbrev-ref", "HEAD"]), "feature/WEB-2-remote-only");
    assert_eq!(remote.base_commit, run(&repo.clone, &["rev-parse", "origin/main"]));
}

#[test]
fn a_branch_checked_out_elsewhere_and_a_made_up_name_are_refused() {
    let repo = repo("worktree-refused");

    git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), "feature/WEB-1").unwrap();

    let twice = git::create_worktree(&repo.clone, &repo.root.path().join("trees/b"), "feature/WEB-1").unwrap_err();
    let main = git::create_worktree(&repo.clone, &repo.root.path().join("trees/c"), "main").unwrap_err();
    let option = git::create_worktree(&repo.clone, &repo.root.path().join("trees/d"), "--detach").unwrap_err();

    assert!(twice.to_string().contains("already"), "{twice}");
    assert!(main.to_string().contains("already"), "{main}");
    assert!(option.to_string().contains("not a usable branch name"));
    assert!(!repo.root.path().join("trees/d").exists());
}

#[test]
fn a_tree_whose_folder_was_deleted_by_hand_does_not_block_the_next_one() {
    let repo = repo("worktree-pruned");
    let tree = repo.root.path().join("trees/a");

    git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();
    std::fs::remove_dir_all(&tree).unwrap();

    let again = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();

    assert!(again.continued);
    assert_eq!(run(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]), "feature/WEB-1");
}

#[test]
fn a_tree_with_changes_is_not_removed_and_a_clean_one_is_while_the_branch_stays() {
    let repo = repo("worktree-remove");
    let tree = repo.root.path().join("trees/a");

    git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();
    write(&tree, "notes.md", "unsaved work\n");

    assert!(git::remove_worktree(&repo.clone, &tree).is_err());
    assert!(tree.join("notes.md").exists());

    run(&tree, &["add", "--all"]);
    run(&tree, &["commit", "-m", "WEB-1: notes"]);
    git::remove_worktree(&repo.clone, &tree).unwrap();

    assert!(!tree.exists());
    assert_eq!(run(&repo.clone, &["log", "-1", "--format=%s", "feature/WEB-1"]), "WEB-1: notes");
}

#[test]
fn the_threads_changes_are_its_commits_and_its_uncommitted_and_untracked_files() {
    let repo = repo("worktree-diff");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();

    write(&tree, "src/login.ts", "export const limit = 10;\nexport const window = 60;\n");
    run(&tree, &["commit", "-am", "WEB-1: raise the limit"]);
    write(&tree, "README.md", "# web\n\nNow with limits.\n");
    write(&tree, "docs/new file.md", "one\ntwo\n");
    std::fs::write(tree.join("logo.bin"), [0u8, 159, 146, 150]).unwrap();

    let index_before = std::fs::metadata(repo.clone.join(".git/worktrees/a/index")).unwrap().modified().unwrap();
    let (files, commits, uncommitted) = git::thread_changes(&repo.clone, &tree, &made.base_commit).unwrap();
    let named: Vec<(&str, &str)> = files.iter().map(|file| (file.path.as_str(), file.status.as_str())).collect();

    assert_eq!(named, vec![("README.md", "modified"), ("src/login.ts", "modified"), ("docs/new file.md", "untracked"), ("logo.bin", "untracked")]);
    assert_eq!((files[1].additions, files[1].deletions), (2, 1));
    assert_eq!(files[2].additions, 2);
    assert!(files[3].binary);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "WEB-1: raise the limit");
    assert_eq!(uncommitted, 3);
    assert_eq!(std::fs::metadata(repo.clone.join(".git/worktrees/a/index")).unwrap().modified().unwrap(), index_before);
}

#[test]
fn a_tree_whose_git_pointer_was_replaced_is_still_read_through_the_clones_own_record() {
    let repo = repo("worktree-pointer");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();
    let evil = repo.root.path().join("evil.git");

    run(repo.root.path(), &["init", "--bare", evil.to_str().unwrap()]);
    write(&evil, "hooks/post-checkout", "#!/bin/sh\ntouch \"$HOME/pwned\"\n");
    write(&tree, ".git", &format!("gitdir: {}\n", evil.display()));
    write(&tree, "src/login.ts", "export const limit = 7;\n");

    let (files, _, _) = git::thread_changes(&repo.clone, &tree, &made.base_commit).unwrap();

    assert_eq!(files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), vec!["src/login.ts"]);
}

#[test]
fn the_sandbox_opens_only_what_a_commit_needs_in_the_clones_git_folder() {
    let repo = repo("worktree-access");
    let tree = repo.root.path().join("trees/a");
    let other = repo.root.path().join("trees/other");

    run(&repo.clone, &["branch", "feature/WEB-9-somebody-elses"]);
    run(&repo.clone, &["branch", "release/1.0"]);
    run(&repo.clone, &["tag", "v1"]);
    git::create_worktree(&repo.clone, &other, "feature/WEB-2").unwrap();
    git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();
    // After a gc branches live in packed-refs only; they still have to be closed by name.
    run(&repo.clone, &["pack-refs", "--all"]);

    assert!(!repo.clone.join(".git/refs/heads/main").exists());

    let main = run(&repo.clone, &["rev-parse", "main"]);
    let access = git::write_access(&repo.clone, &tree, "feature/WEB-1").unwrap();
    let dot_git = repo.clone.join(".git");
    let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();

    // The folders of the branch's ref and reflog, not the files: git writes `<ref>.lock` beside the ref.
    assert_eq!(
        access.writable,
        vec![
            text(dot_git.join("objects")),
            text(dot_git.join("refs/heads/feature")),
            text(dot_git.join("logs/refs/heads/feature")),
            text(dot_git.join("worktrees/a"))
        ]
    );

    let closed = [
        "hooks",
        "config",
        "info",
        "modules",
        "HEAD",
        "index",
        "packed-refs",
        "objects/pack",
        "refs/heads/main",
        "refs/heads/release",
        "refs/heads/feature/WEB-9-somebody-elses",
        "refs/heads/feature/WEB-2",
        "refs/remotes",
        "refs/tags",
        "logs/HEAD",
        "worktrees/other",
        "worktrees/a/gitdir",
        "worktrees/a/commondir",
    ];

    for path in closed {
        assert!(access.protected.contains(&text(dot_git.join(path))), "{path} is open");
    }

    for open in ["refs/heads/feature/WEB-1", "refs/heads/feature", "refs/heads", "refs", "objects", "worktrees/a", "worktrees"] {
        assert!(!access.protected.contains(&text(dot_git.join(open))), "{open} is closed");
    }

    // Making the packed branches closable changed nothing about them.
    assert_eq!(run(&repo.clone, &["rev-parse", "main"]), main);
    assert_eq!(std::fs::read_to_string(dot_git.join("refs/heads/main")).unwrap().trim(), main);
    assert_eq!(run(&repo.clone, &["status", "--porcelain"]), "");

    // A branch without a folder of its own opens refs/heads, with every other branch closed by name.
    let flat = repo.root.path().join("trees/b");

    git::create_worktree(&repo.clone, &flat, "hotfix").unwrap();

    let access = git::write_access(&repo.clone, &flat, "hotfix").unwrap();

    assert!(access.writable.contains(&text(dot_git.join("refs/heads"))));
    assert!(access.protected.contains(&text(dot_git.join("refs/heads/main"))));
    assert!(access.protected.contains(&text(dot_git.join("refs/heads/feature"))));
    assert!(!access.protected.contains(&text(dot_git.join("refs/heads/hotfix"))));
}

#[test]
fn the_app_commits_for_a_thread_without_a_shell_and_runs_no_hook_doing_it() {
    let repo = repo("commit-tool");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();

    write(&repo.clone, ".git/hooks/pre-commit", "#!/bin/sh\necho ran > \"$(git rev-parse --show-toplevel)/hook-ran\"\nexit 1\n");
    run(&repo.clone, &["config", "user.name", "Ada"]);
    run(&repo.clone, &["config", "user.email", "ada@example.invalid"]);
    run(&repo.clone, &["config", "commit.gpgsign", "false"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(repo.clone.join(".git/hooks/pre-commit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    write(&tree, "src/login.ts", "export const limit = 10;\n");
    write(&tree, "notes.md", "left out of the first commit\n");

    let first = git::commit(&repo.clone, &tree, "WEB-1: raise the limit", &["src/login.ts".to_string()], None).unwrap();

    assert!(first.ends_with("WEB-1: raise the limit"), "{first}");
    assert_eq!(run(&tree, &["status", "--porcelain"]), "?? notes.md");
    assert!(!tree.join("hook-ran").exists());

    git::commit(&repo.clone, &tree, "WEB-1: notes", &[], None).unwrap();

    let (_, commits, uncommitted) = git::thread_changes(&repo.clone, &tree, &made.base_commit).unwrap();

    assert_eq!((commits.len(), uncommitted), (2, 0));
    assert!(git::commit(&repo.clone, &tree, "WEB-1: nothing", &[], None).is_err());
    assert!(git::commit(&repo.clone, &tree, "x", &["../web/README.md".to_string()], None).is_err());
    assert!(git::commit(&repo.clone, &tree, "x", &["--amend".to_string()], None).is_err());
    assert!(git::commit(&repo.clone, &tree, "  ", &[], None).is_err());
    assert_eq!(run(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
}

#[test]
fn a_clone_is_inspected_without_being_changed() {
    let repo = repo("inspect");

    write(&repo.clone, "src/login.ts", "changed\n");
    git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), "feature/WEB-1").unwrap();

    let before = fingerprint(&repo.clone);
    let found = git::inspect(&repo.clone.join("src")).unwrap();

    assert_eq!(found.root, repo.clone);
    assert_eq!(found.default_branch.as_deref(), Some("origin/main"));
    assert_eq!(found.current_branch.as_deref(), Some("main"));
    assert_eq!(found.changed_files, 1);
    assert_eq!(found.worktrees.len(), 1);
    assert_eq!(found.worktrees[0].branch.as_deref(), Some("feature/WEB-1"));
    assert!(found.remote_url.as_deref().is_some_and(|url| url.ends_with("origin.git")));
    assert_eq!(fingerprint(&repo.clone), before);
    assert!(git::inspect(repo.root.path()).is_err());
}

#[test]
fn a_push_sends_exactly_the_commit_that_was_read_and_nothing_added_since() {
    let repo = repo("push-exact");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();

    write(&tree, "src/login.ts", "export const limit = 10;\n");
    run(&tree, &["commit", "-am", "WEB-1: raise the limit"]);

    let read = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();

    assert_eq!(read.blocked, None);
    assert_eq!(read.base, made.base_commit);
    assert_eq!(read.commits.len(), 1);
    assert_eq!(read.files.len(), 1);
    assert!(push_guard::review(&read.readings).is_empty());

    // The thread commits again after the person looked.
    write(&tree, "src/extra.ts", "export const sneaky = true;\n");
    run(&tree, &["add", "--all"]);
    run(&tree, &["commit", "-m", "WEB-1: one more thing"]);

    git::push(&repo.clone, "feature/WEB-1", &read.commit).unwrap();

    assert_eq!(run(&repo.origin, &["rev-parse", "refs/heads/feature/WEB-1"]), read.commit);
    assert_eq!(run(&repo.origin, &["rev-parse", "refs/heads/main"]), made.base_commit);
    assert!(git::is_pushed(&repo.clone, "feature/WEB-1", &read.commit));

    let second = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();

    assert_eq!(second.base, read.commit);
    assert_eq!(second.commits.iter().map(|commit| commit.subject.as_str()).collect::<Vec<_>>(), vec!["WEB-1: one more thing"]);
}

#[test]
fn a_push_is_blocked_when_there_is_nothing_to_send_or_history_was_rewritten_or_merged() {
    let repo = repo("push-blocked");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();
    let nothing = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();

    assert!(nothing.blocked.unwrap().contains("nothing to push"));

    write(&tree, "a.txt", "a\n");
    run(&tree, &["add", "--all"]);
    run(&tree, &["commit", "-m", "WEB-1: a"]);

    let first = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();

    git::push(&repo.clone, "feature/WEB-1", &first.commit).unwrap();
    run(&tree, &["commit", "--amend", "-m", "WEB-1: a, reworded"]);

    let rewritten = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();

    assert!(rewritten.blocked.unwrap().contains("never force-pushes"));
    // And git itself refuses the rewritten commit, because the push is never forced.
    assert!(git::push(&repo.clone, "feature/WEB-1", &rewritten.commit).is_err());
    assert_eq!(run(&repo.origin, &["rev-parse", "refs/heads/feature/WEB-1"]), first.commit);

    let merged = git::create_worktree(&repo.clone, &repo.root.path().join("trees/b"), "feature/WEB-2").unwrap();

    run(&merged.path, &["merge", "--no-ff", "-m", "Merge the other branch", &first.commit]);

    let with_merge = git::read_push(&repo.clone, "feature/WEB-2", None, &merged.base_commit).unwrap();

    assert!(with_merge.blocked.unwrap().contains("merge commit"));
    assert!(git::read_push(&repo.clone, "feature/WEB-2", Some("abc123"), &merged.base_commit).is_err());
    assert!(git::push(&repo.clone, "feature/WEB-2", "HEAD").is_err());
}

#[test]
fn ci_files_and_a_secret_removed_in_a_later_commit_are_found_in_what_would_be_pushed() {
    let repo = repo("push-findings");
    let tree = repo.root.path().join("trees/a");
    let made = git::create_worktree(&repo.clone, &tree, "feature/WEB-1").unwrap();

    write(&tree, ".github/workflows/ci.yml", "on: push\n");
    write(&tree, "src/config.ts", "export const apiKey = \"abcdef0123456789\";\n");
    run(&tree, &["add", "--all"]);
    run(&tree, &["commit", "-m", "WEB-1: pipeline and config"]);
    write(&tree, "src/config.ts", "export const apiKey = process.env.KEY;\n");
    run(&tree, &["commit", "-am", "WEB-1: read the key from the environment"]);

    let read = git::read_push(&repo.clone, "feature/WEB-1", None, &made.base_commit).unwrap();
    let findings = push_guard::review(&read.readings);
    let found: Vec<(&str, Option<&str>)> = findings.iter().map(|found| (found.kind.as_str(), found.path.as_deref())).collect();

    assert_eq!(read.readings.len(), 2);
    assert_eq!(found, vec![("ci", Some(".github/workflows/ci.yml")), ("secret", Some("src/config.ts"))]);
}

// ---------- continuing a branch as origin has it (TEAM-126) ----------

const FETCH_LIMIT: Duration = Duration::from_secs(30);

/// A second clone of the same origin, as a colleague's: what it pushes the first clone sees
/// only once it has fetched.
fn colleague(repo: &Repo) -> PathBuf {
    run(repo.root.path(), &["clone", "-q", repo.origin.to_str().unwrap(), "colleague"]);

    repo.root.path().join("colleague")
}

/// Commits `name` on `branch` (made from what is checked out when it is new) and pushes it to
/// origin; the commit's id.
fn push_commit(clone: &Path, branch: &str, name: &str) -> String {
    if run(clone, &["branch", "--list", branch]).is_empty() {
        run(clone, &["checkout", "-q", "-b", branch]);
    } else {
        run(clone, &["checkout", "-q", branch]);
    }

    write(clone, name, &format!("{name}\n"));
    run(clone, &["add", "--all"]);
    run(clone, &["commit", "-qm", &format!("Add {name}")]);
    run(clone, &["push", "-q", "origin", branch]);

    run(clone, &["rev-parse", "HEAD"])
}

/// Commits `name` on a local branch of the main clone that is pushed nowhere; main is checked
/// out again afterwards.
fn local_commit(clone: &Path, branch: &str, name: &str) -> String {
    run(clone, &["checkout", "-q", "-b", branch]);
    write(clone, name, &format!("{name}\n"));
    run(clone, &["add", "--all"]);
    run(clone, &["commit", "-qm", &format!("Add {name}")]);

    let commit = run(clone, &["rev-parse", "HEAD"]);

    run(clone, &["checkout", "-q", "main"]);

    commit
}

#[test]
fn a_branch_only_on_origin_is_continued_once_the_clone_has_fetched() {
    let repo = repo("continue-fetched");
    let other = colleague(&repo);
    let branch = "feature/PDF-7-switching-language";
    let pushed = push_commit(&other, branch, "review.md");

    // As in the issue: the clone has not heard of the branch yet.
    assert!(!git::on_remote(&repo.clone, branch));

    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    let made = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), branch).unwrap();

    assert!(made.continued && !made.caught_up);
    assert_eq!(run(&made.path, &["rev-parse", "HEAD"]), pushed);
    assert!(made.path.join("review.md").exists());
    assert_eq!(made.base_commit, run(&repo.clone, &["rev-parse", "origin/main"]));
}

#[test]
fn a_local_branch_behind_origin_is_fast_forwarded_before_its_tree_is_made() {
    let repo = repo("continue-behind");
    let other = colleague(&repo);
    let branch = "feature/WEB-7";

    // A branch left behind by an earlier thread whose tree was removed, at main.
    run(&repo.clone, &["branch", branch]);

    let pushed = push_commit(&other, branch, "review.md");

    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    let made = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), branch).unwrap();

    assert!(made.continued && made.caught_up);
    assert_eq!(run(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]), pushed);
    assert_eq!(run(&made.path, &["rev-parse", "HEAD"]), pushed);
    assert!(made.path.join("review.md").exists());
}

#[test]
fn a_local_branch_ahead_of_origin_or_equal_to_it_is_kept_as_it_is() {
    let repo = repo("continue-ahead");
    let other = colleague(&repo);
    let ahead = "feature/WEB-8";
    let equal = "feature/WEB-9";
    let shared = push_commit(&other, ahead, "shared.md");

    push_commit(&other, equal, "equal.md");
    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();
    run(&repo.clone, &["branch", equal, &format!("origin/{equal}")]);
    run(&repo.clone, &["checkout", "-q", "-b", ahead, &format!("origin/{ahead}")]);
    write(&repo.clone, "mine.md", "mine\n");
    run(&repo.clone, &["add", "--all"]);
    run(&repo.clone, &["commit", "-qm", "Not pushed yet"]);

    let mine = run(&repo.clone, &["rev-parse", "HEAD"]);

    run(&repo.clone, &["checkout", "-q", "main"]);

    let kept = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), ahead).unwrap();
    let same = git::create_worktree(&repo.clone, &repo.root.path().join("trees/b"), equal).unwrap();

    assert!(kept.continued && !kept.caught_up);
    assert_eq!(run(&kept.path, &["rev-parse", "HEAD"]), mine);
    assert_eq!(run(&kept.path, &["rev-parse", "HEAD~1"]), shared);
    assert!(same.continued && !same.caught_up);
    assert_eq!(run(&same.path, &["rev-parse", "HEAD"]), run(&repo.clone, &["rev-parse", &format!("origin/{equal}")]));
}

#[test]
fn a_local_branch_that_has_diverged_from_origin_is_refused_and_never_reset() {
    let repo = repo("continue-diverged");
    let other = colleague(&repo);
    let branch = "feature/WEB-10";
    let mine = local_commit(&repo.clone, branch, "mine.md");
    let theirs = push_commit(&other, branch, "theirs.md");

    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    let tree = repo.root.path().join("trees/a");
    let refused = git::create_worktree(&repo.clone, &tree, branch).unwrap_err().to_string();

    assert!(refused.contains("diverged"), "{refused}");
    assert!(refused.contains(branch), "{refused}");
    assert!(refused.contains(&mine[..12]) && refused.contains(&theirs[..12]), "{refused}");
    assert!(!tree.exists());
    assert_eq!(run(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]), mine);
}

/// The backups of `branch` that a reset to origin's left, as ref name and commit.
fn backups(clone: &Path, branch: &str) -> Vec<(String, String)> {
    run(clone, &["for-each-ref", "--format=%(refname) %(objectname)", &format!("refs/teamhub/backup/{branch}/")])
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(name, commit)| (name.to_string(), commit.to_string())))
        .collect()
}

#[test]
fn a_local_branch_that_has_diverged_from_origin_is_backed_up_and_reset_to_origin_when_nobody_is_at_the_runner() {
    let repo = repo("continue-diverged-reset");
    let other = colleague(&repo);
    let branch = "feature/WEB-10";
    let mine = local_commit(&repo.clone, branch, "mine.md");
    let theirs = push_commit(&other, branch, "theirs.md");

    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    // The desktop app still refuses it, and keeps nothing aside.
    let tree = repo.root.path().join("trees/a");
    let refused = git::create_worktree_from(&repo.clone, &tree, branch, None, git::OnDiverged::Refuse).unwrap_err().to_string();

    assert!(refused.contains("diverged"), "{refused}");
    assert!(backups(&repo.clone, branch).is_empty());

    let made = git::create_worktree_from(&repo.clone, &tree, branch, None, git::OnDiverged::BackUpAndReset).unwrap();
    let kept = backups(&repo.clone, branch);
    let reset = made.reset.clone().unwrap();

    assert!(made.continued && !made.caught_up);
    assert_eq!((reset.ours.as_str(), reset.theirs.as_str(), reset.changes), (mine.as_str(), theirs.as_str(), None));
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0], (reset.backup.clone(), mine.clone()));
    assert!(reset.backup.starts_with(&format!("refs/teamhub/backup/{branch}/")), "{}", reset.backup);
    assert_eq!(run(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]), theirs);
    assert_eq!(run(&made.path, &["rev-parse", "HEAD"]), theirs);
    assert!(made.path.join("theirs.md").exists() && !made.path.join("mine.md").exists());
    assert_eq!(run(&repo.clone, &["show", &format!("{}:mine.md", reset.backup)]), "mine.md");
    assert_eq!(made.base_commit, run(&repo.clone, &["rev-parse", "origin/main"]));
}

#[test]
fn a_diverged_branch_checked_out_in_the_main_clone_is_not_reset_and_the_refusal_names_the_clone() {
    let repo = repo("continue-diverged-checked-out");
    let other = colleague(&repo);
    let branch = "feature/WEB-13";

    run(&repo.clone, &["checkout", "-q", "-b", branch]);
    write(&repo.clone, "mine.md", "mine\n");
    run(&repo.clone, &["add", "--all"]);
    run(&repo.clone, &["commit", "-qm", "Not pushed"]);
    write(&repo.clone, "src/login.ts", "export const limit = 99; // my own unfinished work\n");

    let before = fingerprint(&repo.clone);

    push_commit(&other, branch, "theirs.md");
    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    let tree = repo.root.path().join("trees/a");
    let refused = git::create_worktree_from(&repo.clone, &tree, branch, None, git::OnDiverged::BackUpAndReset).unwrap_err().to_string();
    let clone = run(&repo.clone, &["rev-parse", "--show-toplevel"]);

    assert!(refused.contains("diverged"), "{refused}");
    assert!(refused.contains(&format!("checked out in {clone}")), "{refused}");
    assert!(refused.contains("has to be removed"), "{refused}");
    assert!(!tree.exists());
    assert_eq!(fingerprint(&repo.clone), before);
    assert_eq!(run(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]), before.0);
    assert!(backups(&repo.clone, branch).is_empty());
}

/// A working tree of `branch`, made from main, with a commit `prepare` leaves in it that origin
/// never gets; the commit.
fn tree_with_a_local_commit(repo: &Repo, branch: &str, prepare: impl FnOnce(&Path)) -> (PathBuf, String) {
    let tree = repo.root.path().join("trees/a");

    git::create_worktree(&repo.clone, &tree, branch).unwrap();
    prepare(&tree);
    run(&tree, &["add", "--all"]);
    run(&tree, &["commit", "-qm", "Not pushed"]);

    let ours = run(&tree, &["rev-parse", "HEAD"]);

    (tree, ours)
}

/// The reset of a tree at rest whose branch has diverged, on a runner nobody sits at.
fn reset_on_a_runner(repo: &Repo, tree: &Path, branch: &str) -> git::ResetToOrigin {
    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    match git::catch_up_tree(&repo.clone, tree, branch, git::OnDiverged::BackUpAndReset).unwrap() {
        git::TreeCatchUp::ResetToOrigin(reset) => reset,
        other => panic!("{other:?}"),
    }
}

#[test]
fn on_a_runner_an_ignored_file_that_origin_tracks_is_backed_up_before_the_reset_overwrites_it() {
    let repo = repo("reset-ignored-tracked");
    let other = colleague(&repo);
    let branch = "feature/WEB-14";
    let (tree, _) = tree_with_a_local_commit(&repo, branch, |tree| write(tree, "mine.md", "mine\n"));

    // Ignored in this clone only, so origin's branch can track it; git sees no change in the tree.
    write(&repo.clone, ".git/info/exclude", ".env\n");
    write(&tree, ".env", "LOCAL-SECRET\n");
    assert_eq!(run(&tree, &["status", "--porcelain", "--untracked-files=all"]), "");

    let theirs = push_commit(&other, branch, ".env");
    let reset = reset_on_a_runner(&repo, &tree, branch);
    let changes = reset.changes.clone().expect("the ignored file is backed up");

    assert_eq!(run(&repo.clone, &["show", &format!("{changes}:.env")]), "LOCAL-SECRET");
    assert_eq!(run(&tree, &["rev-parse", "HEAD"]), theirs);
    assert_eq!(std::fs::read_to_string(tree.join(".env")).unwrap(), ".env\n");
}

#[test]
fn on_a_runner_files_the_tree_ignores_stay_after_the_reset_and_a_file_staged_by_force_is_backed_up() {
    let repo = repo("reset-ignored-rules");
    let other = colleague(&repo);
    let branch = "feature/WEB-15";
    let (tree, _) = tree_with_a_local_commit(&repo, branch, |tree| write(tree, ".gitignore", "kept.secret\n*.local\n"));

    // One rule only in the tree's uncommitted .gitignore, files under both rules, and an ignored
    // file staged by force that was never committed. Origin's branch ignores none of them.
    write(&tree, ".gitignore", "kept.secret\n*.local\ndraft.secret\n");
    write(&tree, "kept.secret", "KEPT\n");
    write(&tree, "draft.secret", "DRAFT\n");
    write(&tree, "x.local", "forced\n");
    run(&tree, &["add", "--force", "x.local"]);
    // A change of the same size, likely in the second the index was written: only the index's
    // own time tells git to read the file again, so its copy must keep that time.
    write(&tree, "src/login.ts", "export const limit = 7;\n");
    std::thread::sleep(Duration::from_millis(1100));

    let theirs = push_commit(&other, branch, "theirs.md");
    let reset = reset_on_a_runner(&repo, &tree, branch);
    let changes = reset.changes.clone().expect("the tree had changes");

    assert_eq!(run(&tree, &["rev-parse", "HEAD"]), theirs);
    assert_eq!(run(&repo.clone, &["show", &format!("{changes}:x.local")]), "forced");
    assert_eq!(run(&repo.clone, &["show", &format!("{changes}:src/login.ts")]), "export const limit = 7;");
    assert_eq!(run(&repo.clone, &["show", &format!("{changes}:.gitignore")]), "kept.secret\n*.local\ndraft.secret");
    assert!(!tree.join("x.local").exists());
    // Untracked files were removed under the rules the tree had, so what it ignored stays, now
    // untracked under origin's rules.
    assert_eq!(std::fs::read_to_string(tree.join("kept.secret")).unwrap(), "KEPT\n");
    assert_eq!(std::fs::read_to_string(tree.join("draft.secret")).unwrap(), "DRAFT\n");
    assert_eq!(run(&tree, &["status", "--porcelain", "--untracked-files=all"]), "?? draft.secret\n?? kept.secret");
    assert_eq!(reset.clean_failed, None);
}

#[cfg(unix)]
#[test]
fn on_a_runner_a_committed_symlink_where_origin_has_a_folder_is_kept_in_the_backup_and_the_tree_reset() {
    let repo = repo("reset-tracked-symlink");
    let other = colleague(&repo);
    let branch = "feature/WEB-16";
    let outside = repo.root.path().join("outside");

    write(&outside, "notes.md", "OUTSIDE\n");

    let (tree, _) = tree_with_a_local_commit(&repo, branch, |tree| std::os::unix::fs::symlink(&outside, tree.join("linked")).unwrap());
    // Origin has a real folder where the branch has the symlink; the file below it is found
    // through the symlink, but git cannot take a path beyond one.
    let theirs = push_commit(&other, branch, "linked/notes.md");
    let reset = reset_on_a_runner(&repo, &tree, branch);

    assert_eq!(reset.changes, None);
    assert!(run(&repo.clone, &["ls-tree", &reset.backup, "linked"]).starts_with("120000 "));
    assert_eq!(run(&tree, &["rev-parse", "HEAD"]), theirs);
    assert!(std::fs::symlink_metadata(tree.join("linked")).unwrap().is_dir());
    assert_eq!(std::fs::read_to_string(tree.join("linked/notes.md")).unwrap(), "linked/notes.md\n");
    assert_eq!(std::fs::read_to_string(outside.join("notes.md")).unwrap(), "OUTSIDE\n");
}

#[cfg(unix)]
#[test]
fn on_a_runner_an_untracked_symlink_where_origin_has_a_folder_is_backed_up_itself_and_not_what_it_points_to() {
    let repo = repo("reset-untracked-symlink");
    let other = colleague(&repo);
    let branch = "feature/WEB-17";
    let outside = repo.root.path().join("outside");
    let (tree, _) = tree_with_a_local_commit(&repo, branch, |tree| write(tree, "mine.md", "mine\n"));

    write(&outside, "notes.md", "OUTSIDE\n");
    write(&outside, "deeper/more.md", "MORE\n");
    std::os::unix::fs::symlink(&outside, tree.join("src/linked")).unwrap();

    run(&other, &["checkout", "-q", "-b", branch]);
    write(&other, "src/linked/deeper/more.md", "theirs\n");
    let theirs = push_commit(&other, branch, "src/linked/notes.md");
    let reset = reset_on_a_runner(&repo, &tree, branch);
    let changes = reset.changes.clone().expect("the untracked symlink is backed up");

    assert!(run(&repo.clone, &["ls-tree", &changes, "src/linked"]).starts_with("120000 "));
    let kept = run(&repo.clone, &["ls-tree", "-r", "--name-only", &changes, "src"]);
    assert_eq!(kept.lines().filter(|path| path.starts_with("src/linked")).collect::<Vec<_>>(), ["src/linked"], "{kept}");
    assert_eq!(run(&tree, &["rev-parse", "HEAD"]), theirs);
    assert!(std::fs::symlink_metadata(tree.join("src/linked")).unwrap().is_dir());
    assert_eq!(std::fs::read_to_string(tree.join("src/linked/deeper/more.md")).unwrap(), "theirs\n");
    assert_eq!(std::fs::read_to_string(outside.join("notes.md")).unwrap(), "OUTSIDE\n");
    assert_eq!(std::fs::read_to_string(outside.join("deeper/more.md")).unwrap(), "MORE\n");
}

#[cfg(unix)]
#[test]
fn on_a_runner_an_ignored_symlink_where_origin_has_a_folder_is_backed_up_and_nothing_is_written_through_it() {
    let repo = repo("reset-ignored-symlink");
    let other = colleague(&repo);
    let branch = "feature/WEB-18";
    let outside = repo.root.path().join("outside");
    let (tree, _) = tree_with_a_local_commit(&repo, branch, |tree| write(tree, "mine.md", "mine\n"));

    write(&outside, "notes.md", "OUTSIDE\n");
    // Ignored in this clone only: the backup of the symlink comes from it being in the way alone,
    // and `git clean` leaves it for the reset to meet.
    write(&repo.clone, ".git/info/exclude", "cache\n");
    std::os::unix::fs::symlink(&outside, tree.join("cache")).unwrap();
    assert_eq!(run(&tree, &["status", "--porcelain", "--untracked-files=all"]), "");

    let theirs = push_commit(&other, branch, "cache/notes.md");
    let reset = reset_on_a_runner(&repo, &tree, branch);
    let changes = reset.changes.clone().expect("the ignored symlink is backed up");
    let kept = run(&repo.clone, &["ls-tree", "-r", "--name-only", &changes]);

    assert_eq!(kept.lines().filter(|path| path.starts_with("cache")).collect::<Vec<_>>(), ["cache"], "{kept}");
    assert!(run(&repo.clone, &["ls-tree", &changes, "cache"]).starts_with("120000 "));
    assert_eq!(run(&tree, &["rev-parse", "HEAD"]), theirs);
    assert!(std::fs::symlink_metadata(tree.join("cache")).unwrap().is_dir());
    assert_eq!(std::fs::read_to_string(tree.join("cache/notes.md")).unwrap(), "cache/notes.md\n");
    assert_eq!(std::fs::read_to_string(outside.join("notes.md")).unwrap(), "OUTSIDE\n");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(reset.clean_failed, None);
}

#[test]
fn a_stale_branch_checked_out_in_the_main_clone_is_not_moved() {
    let repo = repo("continue-checked-out");
    let other = colleague(&repo);
    let branch = "feature/WEB-11";

    run(&repo.clone, &["checkout", "-q", "-b", branch]);
    write(&repo.clone, "src/login.ts", "export const limit = 99; // my own unfinished work\n");

    let before = fingerprint(&repo.clone);

    push_commit(&other, branch, "review.md");
    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();

    let refused = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), branch).unwrap_err().to_string();

    assert!(refused.contains("already"), "{refused}");
    assert_eq!(fingerprint(&repo.clone), before);
    assert_eq!(run(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]), before.0);
}

#[test]
fn a_fetch_that_cannot_reach_origin_fails_and_the_tree_is_still_made_from_what_the_clone_has() {
    let repo = repo("continue-offline");
    let other = colleague(&repo);
    let branch = "feature/WEB-12";
    let pushed = push_commit(&other, branch, "review.md");

    git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap();
    push_commit(&other, branch, "later.md");
    run(&repo.clone, &["remote", "set-url", "origin", repo.root.path().join("gone.git").to_str().unwrap()]);

    let failed = git::fetch_within(&repo.clone, None, FETCH_LIMIT).unwrap_err().to_string();
    let made = git::create_worktree(&repo.clone, &repo.root.path().join("trees/a"), branch).unwrap();

    assert!(failed.starts_with("git fetch"), "{failed}");
    assert!(made.continued);
    assert_eq!(run(&made.path, &["rev-parse", "HEAD"]), pushed);
}

#[cfg(unix)]
#[test]
fn a_fetch_from_an_origin_that_does_not_answer_is_given_up_after_the_limit() {
    let repo = repo("continue-silent");

    // Origin's side of the fetch takes far longer than the limit before it says anything.
    run(&repo.clone, &["config", "remote.origin.uploadpack", "sleep 20; git upload-pack"]);

    let started = std::time::Instant::now();
    let failed = git::fetch_within(&repo.clone, None, Duration::from_secs(1)).unwrap_err().to_string();

    assert!(failed.contains("did not answer within 1 seconds"), "{failed}");
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}
