//! The team-hub desktop app without its window. Connection and offline copy, repositories,
//! agent threads in git working trees, the runner side of `docs/agent-runs.md`, and the rule
//! that nothing leaves the machine without a person's click.

pub mod agent_runtime;
pub mod api;
pub mod app;
pub mod claude_code;
pub mod claude_login;
pub mod codex_login;
pub mod commands;
pub mod config;
pub mod diff;
pub mod error;
pub mod git;
pub mod headless;
pub mod helpers;
pub mod jobs;
pub mod model;
pub mod policy;
pub mod process_tree;
pub mod protocol;
pub mod recording_compression;
pub mod recording_upload;
pub mod providers;
pub mod push_guard;
pub mod repos;
pub mod repos_folder;
pub mod runner;
pub mod runs;
pub mod secrets;
pub mod sign_in_pause;
pub mod store;
pub mod suites;
pub mod threads;
pub mod video_stash;

pub use app::{Core, Desktop, OpenOptions};

/// The version of the desktop release this core belongs to: what Settings shows, what the
/// runner announces and what the User-Agent names. It is the core's own package version, which
/// `apps/desktop/scripts/check-version.mjs` holds equal to the app's (`src-tauri`), so the
/// workspace's version never reaches a release (TEAM-118).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub use error::{CoreError, CoreResult};

/// Writes a program for a test to start. A shell writes it, not this process: a file open for writing
/// here is also open in a process another test has just forked, until that one executes its own
/// program, and nobody can start the file before ("Text file busy").
#[cfg(all(test, unix))]
pub(crate) fn write_program(path: &std::path::Path, text: &str) {
    let write = "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\"";
    let written = std::process::Command::new("sh").args(["-c", write]).arg(path).arg(text).status().unwrap();

    assert!(written.success(), "{}", path.display());
}
