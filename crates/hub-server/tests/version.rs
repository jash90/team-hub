//! The server's own version (docs/server-releases.md): the command line and the API say the same one.

mod common;

use std::process::Command;

use common::{test_app, Client};
use hub_server::build_router;

#[tokio::test(flavor = "multi_thread")]
async fn the_program_and_the_api_say_the_same_version() {
    let data_dir = std::env::temp_dir().join(format!("team-hub-version-test-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_team-hub")).env_clear().env("TEAM_HUB_DATA_DIR", &data_dir).arg("--version").output().expect("the program runs");
    let bootstrap = Client::new(build_router(test_app(vec![]))).get("/api/bootstrap").await;

    assert!(output.status.success());
    // Scripts read it, so nothing else is on the line, and asking sets no instance up.
    assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("team-hub {}\n", bootstrap["version"].as_str().unwrap()));
    assert!(!data_dir.exists());
}
