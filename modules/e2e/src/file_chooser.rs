//! What team-hub tells the model about controls that open the system file chooser (TEAM-88).
//!
//! In the runner's headless browser the chooser a tap opens is a native window nobody sees: the
//! page does not change and the model gets no signal, so it reports "the button does nothing".
//! e2e's `upload` action attaches a file to such a control without opening the chooser
//! (`docs/reference/agent.mdx` of the e2e package: "a visible control that opens a native file
//! chooser", with the `sample:` files it ships). `FILE_CHOOSER_HINT` says so to the model:
//!
//! - after the goal an exploration hands its runner (`goal_for_runner`), added only on the claim,
//!   so the job keeps the goal as typed; the runner gives it to `e2e explore`, which records it as
//!   the report's goal and as the title of the exploration's result, and team-hub takes it off
//!   both when it reads the report (`goal_as_typed`), so no goal, test or pull request people see
//!   carries it;
//! - after the instruction of each agent step of a scenario (`act_instruction`), not after a
//!   sign-in, an upload, or the tests made from an exploration's steps and findings.

use unicode_normalization::UnicodeNormalization;

/// The sentence the model reads: one line of plain ASCII, with no `{{`, no issue key and no
/// leading `-`, so nothing that reads the goal or a step takes it for something else.
pub const FILE_CHOOSER_HINT: &str =
    "If a control opens the system file chooser, do not tap it: use upload with a test file instead. A tap shows nothing here, as the chooser is a native window.";
/// Between the person's text and the hint.
const SEPARATOR: &str = "\n\n";
/// The longest goal `e2e explore` takes, in UTF-16 code units, as JavaScript counts a string's
/// length (`MAX_GOAL_CHARS` of the e2e package's `dist/explore/index.js`; `INVALID_CONFIG` past it).
const MAX_EXPLORE_GOAL_UNITS: usize = 2000;
/// The longest instruction `agent.act` takes, in UTF-8 bytes after NFC (`MAX_INSTRUCTION_BYTES` of
/// `@e2e-dev/core`'s `agent/act-validation.js`; `INVALID_ARGUMENT` past it).
const MAX_ACT_BYTES: usize = 8192;

/// The goal of an exploration as its runner gets it: the person's goal, then the hint. A goal
/// already so long that the hint would take it past what `e2e explore` takes goes alone: the
/// person keeps the whole length they may type (`MAX_GOAL_CHARS` of `jobs.rs`), the hint is not
/// counted against it.
pub fn goal_for_runner(goal: &str) -> String {
    let with_hint = format!("{goal}{SEPARATOR}{FILE_CHOOSER_HINT}");

    match with_hint.encode_utf16().count() <= MAX_EXPLORE_GOAL_UNITS {
        true => with_hint,
        false => goal.to_string(),
    }
}

/// A goal as a report of `e2e explore` echoes it, without the hint `goal_for_runner` added: the
/// goal the person typed. Any other text is returned as it is.
pub fn goal_as_typed(goal: &str) -> &str {
    goal.strip_suffix(FILE_CHOOSER_HINT).and_then(|rest| rest.strip_suffix(SEPARATOR)).unwrap_or(goal)
}

/// The text an agent step of a scenario hands `agent.act`: its instruction, then the hint, unless
/// the two together would be longer than `agent.act` takes; then the instruction alone.
pub fn act_instruction(instruction: &str) -> String {
    let with_hint = format!("{instruction}{SEPARATOR}{FILE_CHOOSER_HINT}");

    match with_hint.nfc().map(char::len_utf8).sum::<usize>() <= MAX_ACT_BYTES {
        true => with_hint,
        false => instruction.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_is_one_plain_line_nothing_takes_for_something_else() {
        assert!(FILE_CHOOSER_HINT.is_ascii() && !FILE_CHOOSER_HINT.contains('\n'));
        assert!(!FILE_CHOOSER_HINT.contains("{{") && !FILE_CHOOSER_HINT.starts_with('-'));
        assert!(FILE_CHOOSER_HINT.contains("upload") && FILE_CHOOSER_HINT.contains("file chooser"));
    }

    #[test]
    fn a_goal_gets_the_hint_and_loses_it_again_when_the_report_echoes_it() {
        let goal = "Merge two PDFs on /merge-pdf";
        let handed = goal_for_runner(goal);

        assert_eq!(handed, format!("{goal}\n\n{FILE_CHOOSER_HINT}"));
        assert_eq!(goal_as_typed(&handed), goal);
        // Text without the hint, or with it anywhere but at the end, is left alone.
        assert_eq!(goal_as_typed(goal), goal);
        assert_eq!(goal_as_typed(FILE_CHOOSER_HINT), FILE_CHOOSER_HINT);
        let inside = format!("{goal}\n\n{FILE_CHOOSER_HINT} and more");
        assert_eq!(goal_as_typed(&inside), inside);
    }

    #[test]
    fn a_goal_too_long_for_the_hint_goes_whole_and_alone() {
        let room = MAX_EXPLORE_GOAL_UNITS - SEPARATOR.len() - FILE_CHOOSER_HINT.len();
        let fits = "x".repeat(room);

        assert_eq!(goal_for_runner(&fits).encode_utf16().count(), MAX_EXPLORE_GOAL_UNITS);
        assert!(goal_for_runner(&fits).ends_with(FILE_CHOOSER_HINT));

        let longer = "x".repeat(room + 1);
        assert_eq!(goal_for_runner(&longer), longer);
        let longest = "x".repeat(2000);
        assert_eq!(goal_for_runner(&longest), longest);
        // Counted as JavaScript counts: a character outside the BMP is two units.
        let astral = "\u{1F4C4}".repeat(room / 2 + 1);
        assert_eq!(goal_for_runner(&astral), astral);
    }

    #[test]
    fn an_instruction_gets_the_hint_unless_agent_act_would_refuse_the_two() {
        assert_eq!(act_instruction("Open the Merge PDF tool"), format!("Open the Merge PDF tool\n\n{FILE_CHOOSER_HINT}"));

        let room = MAX_ACT_BYTES - SEPARATOR.len() - FILE_CHOOSER_HINT.len();
        assert!(act_instruction(&"x".repeat(room)).ends_with(FILE_CHOOSER_HINT));
        let longer = "\u{1F4C4}".repeat(room / 4 + 1);
        assert_eq!(act_instruction(&longer), longer);
    }
}
