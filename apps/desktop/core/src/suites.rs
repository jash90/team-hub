//! Finding a repository's e2e suites (docs/e2e-jobs.md → "Finding the suites"). A suite is a
//! folder whose `e2e.config.{ts,mts,js,mjs}` imports the framework (`e2e` or `@e2e-dev/*`):
//! the file and its imports say what is a suite, and only then is its folder taken. Repositories
//! keep their suites in different places, and a branch may keep one somewhere another does not.
//!
//! The checkout is the repository's own and is read here by the runner itself, so nothing in it
//! is followed out of it (no links) and the walk is bounded.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// The names `e2e` looks for, in the order it takes them ("the nearest e2e.config.ts, .mts,
/// .js, or .mjs").
pub const CONFIG_NAMES: [&str; 4] = ["e2e.config.ts", "e2e.config.mts", "e2e.config.js", "e2e.config.mjs"];
/// Folders that hold no suite of the repository's own: installed packages, git, and what builds
/// and test runs leave behind.
const SKIPPED: [&str; 13] =
    ["node_modules", ".git", ".e2e", "dist", "build", "coverage", "out", ".nx", ".next", ".turbo", ".cache", "test-results", "playwright-report"];
const LOCKFILES: [&str; 7] = ["package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb", "deno.lock"];
const MAX_DEPTH: usize = 12;
const MAX_ENTRIES: usize = 200_000;
const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024;

/// An import, a dynamic import or a require of `e2e` or `@e2e-dev/<package>`, or of a path in them.
static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\bfrom|\bimport|\brequire)\s*\(?\s*['"](?:e2e|@e2e-dev/[A-Za-z0-9._-]+)(?:/[^'"]*)?['"]"#).expect("valid regex")
});
/// Block comments, and line comments that fill their line. Each flag stays in its own branch:
/// a `.` that matched newlines in the `//` branch would take the rest of the file with it.
static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s:/\*.*?\*/)|(?m:^[ \t]*//[^\n]*)").expect("valid regex"));

/// One suite: its folder relative to the checkout (`""` for the root, `/` between parts) and
/// the config file in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    pub dir: String,
    pub config: String,
}

/// The suites found, and what the job's log should say about how.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub suites: Vec<Suite>,
    pub notes: Vec<String>,
}

/// A folder as the log shows it: `.` for the root.
pub fn shown(dir: &str) -> &str {
    if dir.is_empty() {
        "."
    } else {
        dir
    }
}

/// A path that stays below the folder it is joined to: no root, no `..`.
pub fn is_inside_path(path: &str) -> bool {
    !path.is_empty() && Path::new(path).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// Whether a config's code imports the framework. Comments do not count.
pub fn imports_the_framework(code: &str) -> bool {
    IMPORT.is_match(&COMMENTS.replace_all(code, ""))
}

/// The config `e2e` would take in this folder, when it imports the framework.
fn config_in(folder: &Path) -> Option<String> {
    let name = CONFIG_NAMES.iter().find(|name| std::fs::symlink_metadata(folder.join(name)).is_ok_and(|meta| meta.is_file()))?;
    let path = folder.join(name);

    if std::fs::metadata(&path).ok()?.len() > MAX_CONFIG_BYTES {
        return None;
    }

    imports_the_framework(&std::fs::read_to_string(path).ok()?).then(|| (*name).to_string())
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|rest| rest.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
        .unwrap_or_default()
}

/// Every suite at or below `start`, by folder. Links are not followed, the folders in `SKIPPED`
/// are not entered, and the walk stops at `MAX_DEPTH` and `MAX_ENTRIES`.
fn walk(root: &Path, start: &Path) -> Vec<Suite> {
    let mut suites = Vec::new();
    let mut waiting = vec![(start.to_path_buf(), 0usize)];
    let mut seen = 0usize;

    while let Some((folder, depth)) = waiting.pop() {
        if let Some(config) = config_in(&folder) {
            suites.push(Suite { dir: relative(root, &folder), config });
        }

        if depth >= MAX_DEPTH {
            continue;
        }

        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            seen += 1;

            if seen > MAX_ENTRIES {
                break;
            }

            // The entry's own type: a link to a folder is a link, and is not entered.
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let name = entry.file_name();

            if is_folder && !SKIPPED.iter().any(|skipped| name.as_os_str() == *skipped) {
                waiting.push((entry.path(), depth + 1));
            }
        }
    }

    suites.sort_by(|a, b| a.dir.cmp(&b.dir));
    suites
}

/// A folder below the checkout, really below it once links are resolved.
fn folder_inside(root: &Path, dir: &str) -> Option<PathBuf> {
    let root = std::fs::canonicalize(root).ok()?;
    let folder = std::fs::canonicalize(root.join(dir)).ok()?;

    (folder.starts_with(&root) && folder.is_dir()).then_some(folder)
}

/// The suites of the checkout at `root`. `within` (the project's `directory` setting) narrows
/// the search to that folder when it holds a suite; a folder that is not on this commit, or holds
/// none, is said in the notes and the whole checkout is searched instead.
pub fn find_suites(root: &Path, within: &str) -> Found {
    let within = within.trim().trim_matches('/');
    let mut notes = Vec::new();
    // Folders are told apart by their path below the root, so the root is the real path too.
    let Ok(root) = std::fs::canonicalize(root) else { return Found::default() };
    let root = root.as_path();

    if !within.is_empty() {
        let narrowed = match is_inside_path(within) {
            true => folder_inside(root, within).map(|folder| (walk(root, &folder), folder)),
            false => None,
        };

        match narrowed {
            Some((suites, _)) if !suites.is_empty() => return Found { suites, notes },
            Some(_) => notes.push(format!(
                "[runner] The test settings name the folder \"{within}\", which holds no e2e suite on this commit: looking in the whole repository."
            )),
            None => notes.push(format!(
                "[runner] The test settings name the folder \"{within}\", which is not on this commit: looking in the whole repository."
            )),
        }
    }

    Found { suites: walk(root, root), notes }
}

/// The suite a job names, when it is one on this commit.
pub fn checked_suite(root: &Path, dir: &str) -> Result<Suite, String> {
    let dir = dir.trim().trim_matches('/');

    if !dir.is_empty() && !is_inside_path(dir) {
        return Err(format!("\"{dir}\" is not a folder inside the repository."));
    }

    let folder = folder_inside(root, dir).ok_or_else(|| format!("This commit has no folder \"{}\", the suite the job asks for.", shown(dir)))?;

    match config_in(&folder) {
        Some(config) => Ok(Suite { dir: dir.to_string(), config }),
        None => Err(format!(
            "\"{}\" is not an e2e suite on this commit: it has no e2e.config.ts, .mts, .js or .mjs that imports e2e or @e2e-dev/*.",
            shown(dir)
        )),
    }
}

/// Whether a package.json names the framework among its dependencies of any kind.
fn declares_the_framework(package: &Value) -> bool {
    ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
        .iter()
        .any(|kind| package[kind].as_object().is_some_and(|names| names.keys().any(|name| name == "e2e" || name.starts_with("@e2e-dev/"))))
}

fn package_at(folder: &Path) -> Option<Value> {
    let path = folder.join("package.json");
    let meta = std::fs::symlink_metadata(&path).ok()?;

    (meta.is_file() && meta.len() <= MAX_PACKAGE_BYTES)
        .then(|| std::fs::read(&path).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// Where the suite's dependencies are installed, relative to the checkout, and why there: the
/// nearest folder at or above the suite whose package.json declares the framework, else the
/// nearest with a lockfile, else the suite's own folder.
pub fn install_folder(root: &Path, suite: &str) -> (String, &'static str) {
    let mut upward = Vec::new();
    let mut dir = suite.trim_matches('/').to_string();

    loop {
        upward.push(dir.clone());

        match dir.rfind('/') {
            Some(at) => dir.truncate(at),
            None if !dir.is_empty() => dir.clear(),
            None => break,
        }
    }

    if let Some(found) = upward.iter().find(|dir| package_at(&root.join(dir)).is_some_and(|package| declares_the_framework(&package))) {
        return (found.clone(), "its package.json declares e2e");
    }

    let has_lockfile =
        |dir: &&String| LOCKFILES.iter().any(|name| std::fs::symlink_metadata(root.join(dir).join(name)).is_ok_and(|meta| meta.is_file()));

    match upward.iter().find(has_lockfile) {
        Some(found) => (found.clone(), "it has the lockfile"),
        None => (suite.trim_matches('/').to_string(), "no folder above the suite declares e2e"),
    }
}

/// Whether a folder is the root of a workspace its subfolders install through: its package.json
/// names `workspaces`, or it has a `pnpm-workspace.yaml`.
fn is_workspace_root(folder: &Path) -> bool {
    package_at(folder).is_some_and(|package| !package["workspaces"].is_null())
        || std::fs::symlink_metadata(folder.join("pnpm-workspace.yaml")).is_ok_and(|meta| meta.is_file())
}

/// The install command picked when the settings set none (`docs/e2e-jobs.md` → "Finding the
/// suites"): from the lockfile of `place`, the folder the dependencies go to, or else of the
/// nearest workspace root above it. A lockfile above that is no workspace's belongs to another
/// package: a frozen install of it would fail in `place`. Returns the command and the file it
/// was picked from; `npm install` when there is none.
pub fn install_command(root: &Path, place: &str) -> (String, Option<&'static str>) {
    let place = place.trim_matches('/').to_string();
    let mut dir = place.clone();

    loop {
        let folder = root.join(&dir);
        let counts = dir == place || is_workspace_root(&folder);
        let found =
            counts.then(|| LOCKFILES.iter().find(|name| std::fs::symlink_metadata(folder.join(name)).is_ok_and(|meta| meta.is_file()))).flatten();

        if let Some(name) = found {
            let command = match *name {
                "pnpm-lock.yaml" => "pnpm install --frozen-lockfile",
                // Yarn 2+ keeps its settings in .yarnrc.yml and took --immutable for --frozen-lockfile.
                "yarn.lock" if std::fs::symlink_metadata(folder.join(".yarnrc.yml")).is_ok() => "yarn install --immutable",
                "yarn.lock" => "yarn install --frozen-lockfile",
                "bun.lock" | "bun.lockb" => "bun install --frozen-lockfile",
                "deno.lock" => "deno install --frozen",
                _ => "npm ci",
            };

            return (command.to_string(), Some(name));
        }

        match dir.rfind('/') {
            Some(at) => dir.truncate(at),
            None if !dir.is_empty() => dir.clear(),
            None => return ("npm install".to_string(), None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!("hub-suites-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();

            Self(root)
        }

        fn file(&self, path: &str, text: &str) -> &Self {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            self
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SUITE: &str = "import { web } from '@e2e-dev/web';\nimport type { E2EConfig } from 'e2e';\nexport default {} satisfies E2EConfig;\n";

    fn dirs(found: &Found) -> Vec<&str> {
        found.suites.iter().map(|suite| suite.dir.as_str()).collect()
    }

    #[test]
    fn the_install_command_comes_from_the_nearest_lockfile() {
        let tree = Tree::new("install-command");
        tree.file("apps/web/e2e/package.json", "{}").file("apps/web/pnpm-lock.yaml", "").file("apps/web/pnpm-workspace.yaml", "");
        tree.file("package.json", r#"{ "workspaces": ["tools/*"] }"#).file("package-lock.json", "{}");
        tree.file("apps/berry/yarn.lock", "").file("apps/berry/.yarnrc.yml", "").file("apps/classic/yarn.lock", "").file("apps/bun/bun.lockb", "");

        let root = &tree.0;
        assert_eq!(install_command(root, "apps/web/e2e"), ("pnpm install --frozen-lockfile".to_string(), Some("pnpm-lock.yaml")));
        assert_eq!(install_command(root, "apps/berry"), ("yarn install --immutable".to_string(), Some("yarn.lock")));
        assert_eq!(install_command(root, "apps/classic"), ("yarn install --frozen-lockfile".to_string(), Some("yarn.lock")));
        assert_eq!(install_command(root, "apps/bun"), ("bun install --frozen-lockfile".to_string(), Some("bun.lockb")));
        assert_eq!(install_command(root, "tools/e2e"), ("npm ci".to_string(), Some("package-lock.json")), "the workspace root's lockfile");

        // A lockfile above that no workspace owns is another package's.
        let apart = Tree::new("install-command-apart");
        apart.file("package.json", "{}").file("package-lock.json", "{}").file("e2e/package.json", "{}");
        assert_eq!(install_command(&apart.0, "e2e"), ("npm install".to_string(), None));
        assert_eq!(install_command(&apart.0, ""), ("npm ci".to_string(), Some("package-lock.json")));
    }

    #[test]
    fn a_config_is_a_suite_when_it_imports_the_framework() {
        assert!(imports_the_framework("import type { E2EConfig } from 'e2e';"));
        assert!(imports_the_framework("import { web } from \"@e2e-dev/web\";"));
        assert!(imports_the_framework("const { defineConfig } = require('e2e/config');"));
        assert!(imports_the_framework("import 'e2e';"));
        assert!(imports_the_framework("const e2e = await import('e2e');"));
        assert!(!imports_the_framework("import { defineConfig } from '@playwright/test';"));
        assert!(!imports_the_framework("import { x } from 'e2e-helpers';"));
        assert!(!imports_the_framework("import { x } from '@e2e-dev';"));
        assert!(!imports_the_framework("// import { web } from '@e2e-dev/web';\n/* import 'e2e' */\nexport default {};"));
        // A comment above the import, or between imports, leaves the import there.
        assert!(imports_the_framework("// @ts-check\nimport { web } from '@e2e-dev/web';"));
        assert!(imports_the_framework("/* Licence */\n// Header\nimport type { E2EConfig } from 'e2e';\n// More\nexport default {};"));
        assert!(imports_the_framework("import { a } from './a';\n  // between\nimport { web } from '@e2e-dev/web';"));
    }

    #[test]
    fn suites_are_found_by_their_config_and_installed_packages_and_decoys_are_not() {
        let tree = Tree::new("found");

        tree.file("package.json", r#"{ "devDependencies": { "e2e": "0.25.0", "@e2e-dev/web": "0.17.0" } }"#)
            .file("bun.lock", "")
            .file("apps/e2e/e2e.config.ts", SUITE)
            .file("apps/web-e2e/playwright.config.ts", "import { defineConfig } from '@playwright/test';")
            .file("apps/web-e2e/e2e.config.ts", "export default { e2e: true };")
            .file("node_modules/e2e/templates/e2e.config.ts", SUITE)
            .file("apps/e2e/.e2e/e2e.config.ts", SUITE)
            .file("dist/e2e.config.js", "require('e2e');")
            .file("tools/e2e.config.mjs", "import { web } from '@e2e-dev/web';");

        let found = find_suites(&tree.0, "");

        assert_eq!(dirs(&found), ["apps/e2e", "tools"]);
        assert_eq!(found.suites[1].config, "e2e.config.mjs");
        assert!(found.notes.is_empty());
        assert_eq!(install_folder(&tree.0, "apps/e2e"), (String::new(), "its package.json declares e2e"));
    }

    #[test]
    fn the_settings_folder_narrows_the_search_and_is_left_when_it_is_not_there() {
        let tree = Tree::new("narrow");

        tree.file("apps/a/e2e.config.ts", SUITE).file("apps/b/e2e.config.ts", SUITE).file("apps/web-e2e/playwright.config.ts", "");

        assert_eq!(dirs(&find_suites(&tree.0, "apps/b/")), ["apps/b"]);

        let missing = find_suites(&tree.0, "apps/social-cards-e2e");
        assert_eq!(dirs(&missing), ["apps/a", "apps/b"]);
        assert!(missing.notes[0].contains("\"apps/social-cards-e2e\", which is not on this commit"), "{:?}", missing.notes);

        let empty = find_suites(&tree.0, "apps/web-e2e");
        assert_eq!(dirs(&empty), ["apps/a", "apps/b"]);
        assert!(empty.notes[0].contains("holds no e2e suite"), "{:?}", empty.notes);

        assert!(find_suites(&tree.0, "../..").notes[0].contains("not on this commit"));
    }

    #[test]
    fn a_suite_at_the_root_is_the_empty_folder() {
        let tree = Tree::new("root");

        tree.file("e2e.config.ts", SUITE).file("package.json", "{}");

        assert_eq!(find_suites(&tree.0, "").suites, [Suite { dir: String::new(), config: "e2e.config.ts".into() }]);
        assert_eq!(checked_suite(&tree.0, "").unwrap().dir, "");
        assert_eq!(install_folder(&tree.0, ""), (String::new(), "no folder above the suite declares e2e"));
    }

    #[test]
    fn the_install_folder_is_the_nearest_that_declares_the_framework_then_has_a_lockfile() {
        let tree = Tree::new("install");

        tree.file("package-lock.json", "{}")
            .file("package.json", "{}")
            .file("suites/web/package.json", r#"{ "dependencies": { "@e2e-dev/web": "1" } }"#)
            .file("suites/web/e2e.config.ts", SUITE)
            .file("suites/api/e2e.config.ts", SUITE);

        assert_eq!(install_folder(&tree.0, "suites/web"), ("suites/web".to_string(), "its package.json declares e2e"));
        assert_eq!(install_folder(&tree.0, "suites/api"), (String::new(), "it has the lockfile"));
    }

    #[test]
    fn a_named_suite_is_checked_on_the_commit() {
        let tree = Tree::new("named");

        tree.file("apps/e2e/e2e.config.ts", SUITE).file("apps/web-e2e/playwright.config.ts", "");

        assert_eq!(checked_suite(&tree.0, "apps/e2e").unwrap(), Suite { dir: "apps/e2e".into(), config: "e2e.config.ts".into() });
        assert_eq!(checked_suite(&tree.0, "../x").unwrap_err(), "\"../x\" is not a folder inside the repository.");
        assert!(checked_suite(&tree.0, "apps/gone").unwrap_err().contains("has no folder \"apps/gone\""));
        assert!(checked_suite(&tree.0, "apps/web-e2e").unwrap_err().contains("is not an e2e suite"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_out_of_the_checkout() {
        let tree = Tree::new("links");
        let outside = Tree::new("links-outside");

        outside.file("e2e.config.ts", SUITE);
        tree.file("apps/real/e2e.config.ts", SUITE);
        std::os::unix::fs::symlink(&outside.0, tree.0.join("apps/elsewhere")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("e2e.config.ts"), tree.0.join("e2e.config.ts")).unwrap();

        assert_eq!(dirs(&find_suites(&tree.0, "")), ["apps/real"]);
        assert!(checked_suite(&tree.0, "apps/elsewhere").is_err());
        assert!(find_suites(&tree.0, "apps/elsewhere").notes[0].contains("not on this commit"));
    }

    /// The real repository, when one is named: `E2E_SUITES_REPO=<checkout> cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn suites_of_a_real_checkout() {
        let root = PathBuf::from(std::env::var("E2E_SUITES_REPO").expect("E2E_SUITES_REPO"));
        let within = std::env::var("E2E_SUITES_WITHIN").unwrap_or_default();
        let found = find_suites(&root, &within);

        for note in &found.notes {
            println!("{note}");
        }

        for suite in &found.suites {
            let (install, why) = install_folder(&root, &suite.dir);
            println!("suite {} ({}); install in {} ({why})", shown(&suite.dir), suite.config, shown(&install));
        }
    }
}
