//! Every route the server and its modules give, read from their sources, for the tests that ask all of them what a
//! caller of one kind reaches.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::http::Method;

pub const METHODS: [Method; 7] = [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::HEAD, Method::OPTIONS];

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn collect(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display())) {
        let path = entry.unwrap().path();

        if path.is_dir() {
            collect(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Every source file of the server and its modules, by its path from the root.
pub fn sources() -> Vec<(String, String)> {
    let root = root();
    let mut files = Vec::new();

    for group in ["crates", "modules"] {
        for package in std::fs::read_dir(root.join(group)).unwrap() {
            let folder = package.unwrap().path().join("src");

            if folder.is_dir() {
                collect(&folder, &mut files);
            }
        }
    }

    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));

            (file.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), text)
        })
        .collect()
}

/// The paths the sources give routes, each with the places it may be served under. A path that is no
/// literal is only on the public pages.
pub fn routes() -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();

    for (file, text) in sources() {
        let module = file.strip_prefix("modules/").and_then(|rest| rest.split('/').next());
        let prefixes = match module {
            // A module's routes and its webhooks are apart in its sources by no more than a function.
            Some(module) => vec![format!("/api/m/{module}"), format!("/hooks/{module}")],
            None if file.starts_with("crates/hub-server/src/api/") => vec!["/api".to_string()],
            None => vec![String::new()],
        };

        for call in text.split(".route(").skip(1) {
            let Some(literal) = call.trim_start().strip_prefix('"') else {
                assert_eq!(file, "crates/hub-server/src/legal.rs", "write the path of a route where it is made, for this test to find it");
                continue;
            };
            let path = literal.split('"').next().unwrap_or_default();

            found.extend(prefixes.iter().map(|prefix| (prefix.clone(), path.to_string())));
        }
    }

    found
}

/// A path of [`routes`] as it is asked for. Of a path's own parts any will do: who asks is settled before what is asked
/// for.
pub fn asked(prefix: &str, path: &str) -> String {
    format!("{prefix}{path}").split('/').map(|part| if part.starts_with('{') { "1" } else { part }).collect::<Vec<_>>().join("/")
}
