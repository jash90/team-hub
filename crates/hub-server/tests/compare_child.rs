//! The server's binary as the child process a scenario's downloaded file is compared in (TEAM-92,
//! `hub_mod_e2e::compare_process`): `team-hub compare-files` reads the request on stdin before it sets
//! up anything else, and answers only the comparison on stdout.
#![cfg(feature = "e2e")]

use std::path::PathBuf;

use hub_mod_e2e::compare::{Comparison, Outcome};
use hub_mod_e2e::compare_process::{compare_in, Child, LIMITS};

fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("team-hub-compare-child-{}-{name}", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn the_server_binary_compares_the_files_it_is_given_by_their_paths() {
    let child = Child::program(env!("CARGO_BIN_EXE_team-hub"));
    let expected = file("expected.csv", b"id;total\n1;120.00\n");
    let same = file("same.csv", b"id;total\n1;120.00\n");
    let other = file("other.csv", b"id;total\n1;99.00\n");

    let matching = compare_in(&child, LIMITS, &expected, &same, "orders.csv", false);
    let differing = compare_in(&child, LIMITS, &expected, &other, "orders.csv", true);
    let missing = compare_in(&child, LIMITS, &expected, &std::env::temp_dir().join("team-hub-no-such-file"), "orders.csv", false);
    [expected, same, other].iter().for_each(|path| drop(std::fs::remove_file(path)));

    assert_eq!(matching, Comparison { outcome: Outcome::Matches, differences: vec![] });
    assert_eq!(
        differing,
        Comparison {
            outcome: Outcome::Differs,
            differences: vec!["the content differs (17 bytes instead of 18)".into(), "e2e may have masked secrets in the downloaded text file".into()]
        }
    );
    assert_eq!(missing, Comparison::unreadable("The files could not be compared: reading one of them failed"));
}
