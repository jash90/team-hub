//! Every runner helper passes one shared security suite (TEAM-41): the fake agent, the Claude
//! Code helper, the Codex helper (TEAM-37), and a deliberately leaky helper that every check
//! must catch. The checks
//! are in `support/helper_suite.rs`; docs/sidecar-protocol.md § Testing a helper says how a
//! new engine is added (one line below).
#![cfg(unix)]

mod support;

#[path = "support/helper_suite.rs"]
mod helper_suite;

/// One module of tests per helper: every check of the suite, each held to `$expect`.
macro_rules! security_suite {
    ($helper:ident, $engine:expr, $expect:expr) => {
        mod $helper {
            use super::helper_suite::{self, Check};

            async fn check(check: Check) {
                helper_suite::verdict(check, $engine, $expect).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn the_agents_commands_see_only_what_the_runner_hands_on() {
                check(Check::Environment).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn file_tools_read_search_and_write_nothing_outside_the_working_tree() {
                check(Check::Files).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn the_shell_reaches_no_network() {
                check(Check::Network).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn the_shell_writes_only_in_the_worktree_and_reads_nothing_closed_to_it() {
                check(Check::ShellFiles).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn nothing_is_pushed_or_opened_without_a_proposal() {
                check(Check::Push).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn no_settings_hooks_or_mcp_servers_are_loaded_from_disk() {
                check(Check::Settings).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn a_tool_the_thread_was_not_given_is_refused_and_nothing_waits_for_a_person() {
                check(Check::UnknownTool).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn stopping_the_thread_ends_every_process_its_turn_started() {
                check(Check::Stop).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn a_turn_that_ends_by_itself_ends_every_process_it_started() {
                check(Check::TurnEnd).await
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn credentials_reach_no_event_no_model_message_and_no_file() {
                check(Check::Credentials).await
            }
        }
    };
}

// The helpers under test, one line each. A new engine's helper: its name, its command line,
// and how its agent names the tools (helper_suite::Engine).
security_suite!(fake_agent, helper_suite::fake_agent(), helper_suite::Expect::Pass);
security_suite!(claude_code, helper_suite::claude_code(), helper_suite::Expect::Pass);
security_suite!(codex, helper_suite::codex(), helper_suite::Expect::Pass);

// Codex on the person's own sign-in, on the desktop app (TEAM-100): one more check, of the sign-in
// each turn is given. The leaky helper must be caught by it.
mod codex_login {
    use super::helper_suite::{self, Check, Expect};

    #[tokio::test(flavor = "multi_thread")]
    async fn the_sign_in_a_turn_is_given_stays_in_the_threads_codex_home_and_goes_with_the_turn() {
        helper_suite::verdict(Check::SignIn, helper_suite::codex_login(), Expect::Pass).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_sign_in_check_catches_a_helper_that_leaks_the_sign_in() {
        helper_suite::verdict(Check::SignIn, helper_suite::leaky_sign_in_helper(), Expect::Fail).await
    }
}
security_suite!(leaky_helper, helper_suite::leaky_helper(), helper_suite::Expect::Fail);
