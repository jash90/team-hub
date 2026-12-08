//! Issue keys (`WEB-12`): parsing them, finding them in commits, branches and pull requests.

use std::collections::HashSet;
use std::sync::LazyLock;

use rayon::prelude::*;
use regex::Regex;

use crate::templates::{BUG_TYPE, EPIC_TYPE};
use crate::text::slugify;

static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([A-Za-z][A-Za-z0-9]{1,9})-(\d{1,7})").expect("valid regex"));
static PROJECT_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]{1,9}$").expect("valid regex"));

pub fn is_project_key(text: &str) -> bool {
    PROJECT_KEY.is_match(text)
}

/// `web-12` → (`WEB`, 12). The whole text must be a key.
pub fn parse_issue_key(text: &str) -> Option<(String, i64)> {
    let text = text.trim();
    let captures = KEY.captures(text)?;

    if captures.get(0)?.as_str().len() != text.len() {
        return None;
    }

    Some((captures[1].to_uppercase(), captures[2].parse().ok()?))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyCase {
    /// Only `WEB-12`: prose, commit messages, pull request titles.
    #[default]
    Exact,
    /// `web-12` too: branch names.
    Any,
}

/// Issue keys mentioned in a text, upper-cased, in order of first appearance. Only keys of
/// `projects` count, and a key glued to a longer word (`WEB-12a`) does not.
pub fn extract_issue_keys(text: &str, projects: &HashSet<String>, case: KeyCase) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found: Vec<String> = Vec::new();

    for captures in KEY.captures_iter(text) {
        let whole = captures.get(0).expect("group 0 always exists");
        let glued_before = whole.start() > 0 && bytes[whole.start() - 1].is_ascii_alphanumeric();
        let glued_after = bytes.get(whole.end()).is_some_and(u8::is_ascii_alphanumeric);

        if glued_before || glued_after {
            continue;
        }

        let project = &captures[1];
        let upper = project.to_uppercase();

        if case == KeyCase::Exact && project != upper {
            continue;
        }

        if !projects.contains(&upper) {
            continue;
        }

        let Ok(number) = captures[2].parse::<i64>() else { continue };
        let key = format!("{upper}-{number}");

        if !found.contains(&key) {
            found.push(key);
        }
    }

    found
}

/// Keys for many texts at once (a push with hundreds of commits, a backfill of pull requests).
pub fn extract_issue_keys_many(texts: &[&str], projects: &HashSet<String>, case: KeyCase) -> Vec<Vec<String>> {
    texts.par_iter().map(|text| extract_issue_keys(text, projects, case)).collect()
}

/// The branch name pattern a project starts with: `feature/WEB-12-login-form`, `fix/…` for a
/// bug, `epic/…` for an epic. `{type}`, `{key}` and `{summary}` are filled in.
pub const DEFAULT_BRANCH_PATTERN: &str = "{type}/{key}-{summary}";

/// `feature/WEB-12-login-form-validation`, the branch name suggested for an issue.
pub fn suggest_branch_name(key: &str, summary: &str, type_name: &str) -> String {
    branch_name(DEFAULT_BRANCH_PATTERN, key, summary, type_name)
}

/// The branch name a project's pattern gives an issue. An empty pattern is the default one. A
/// summary with nothing left to put in the name takes a separator next to it along, so
/// `feature/WEB-1-` comes out as `feature/WEB-1`.
pub fn branch_name(pattern: &str, key: &str, summary: &str, type_name: &str) -> String {
    let pattern = match pattern.trim() {
        "" => DEFAULT_BRANCH_PATTERN,
        given => given,
    };
    let kind = if BUG_TYPE.names(type_name) {
        "fix"
    } else if EPIC_TYPE.names(type_name) {
        "epic"
    } else {
        "feature"
    };
    let slug = slugify(summary, 40);
    let mut name = pattern.replace("{type}", kind).replace("{key}", key);

    // Nothing to put in: the summary goes with the separator after it, else the one before, so
    // what comes before keeps its own (`{type}/{summary}-{key}` → `feature/WEB-1`).
    if slug.is_empty() {
        for separator in ["{summary}-", "{summary}_", "{summary}/", "{summary}.", "-{summary}", "_{summary}", "/{summary}", ".{summary}"] {
            name = name.replace(separator, "");
        }
    }

    name.replace("{summary}", &slug)
}

/// Why a branch name pattern cannot be used, if it cannot: it must name the issue (code is
/// linked to issues by the key in its branch), know only `{type}`, `{key}` and `{summary}`,
/// and give names git and GitHub take.
pub fn branch_pattern_problem(pattern: &str) -> Option<&'static str> {
    let pattern = pattern.trim();

    if pattern.is_empty() {
        return None;
    }

    if !pattern.contains("{key}") {
        return Some("A branch name pattern has to contain {key}: code is linked to issues by the key in its branch");
    }

    // The key must be read back from the name alone: not glued to a letter or digit, whatever
    // the summary starts or ends with.
    let project: HashSet<String> = ["WEB".to_string()].into();

    for summary in ["Login form", "500 error", "???"] {
        let sample = branch_name(pattern, "WEB-12", summary, "Story");

        if extract_issue_keys(&sample, &project, KeyCase::Any) != ["WEB-12"] {
            return Some(
                "A branch name pattern has to keep {key} apart from letters and digits, for example with - or /, so the key can be read back",
            );
        }
    }

    let sample = branch_name(pattern, "WEB-12", "Login form", "Story");
    let valid = sample.len() <= 200
        && sample.chars().all(|character| character.is_ascii_alphanumeric() || "-_./".contains(character))
        && !sample.contains("..")
        && !sample.contains("//")
        && !sample.starts_with(['/', '-', '.'])
        && !sample.ends_with(['/', '.'])
        && !sample.ends_with(".lock");

    match valid {
        true => None,
        false => Some("A branch name pattern may use {type}, {key}, {summary}, letters, digits and - _ . /, and must not start or end with / or ."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects() -> HashSet<String> {
        ["WEB", "API"].into_iter().map(String::from).collect()
    }

    #[test]
    fn parses_a_whole_key() {
        assert_eq!(parse_issue_key(" web-12 "), Some(("WEB".to_string(), 12)));
        assert_eq!(parse_issue_key("WEB-12 fix"), None);
        assert_eq!(parse_issue_key("12"), None);
    }

    #[test]
    fn finds_keys_of_known_projects_only() {
        let text = "WEB-12: fix login (see API-7, UTF-8, WEB-12 again, XWEB-3, WEB-4a)";

        assert_eq!(extract_issue_keys(text, &projects(), KeyCase::Exact), vec!["WEB-12", "API-7"]);
    }

    #[test]
    fn branch_names_match_in_any_case() {
        assert_eq!(extract_issue_keys("feature/web-12-login", &projects(), KeyCase::Any), vec!["WEB-12"]);
        assert!(extract_issue_keys("feature/web-12-login", &projects(), KeyCase::Exact).is_empty());
    }

    #[test]
    fn suggests_a_branch() {
        assert_eq!(suggest_branch_name("WEB-12", "Błąd logowania: 500", "Bug"), "fix/WEB-12-blad-logowania-500");
        assert_eq!(suggest_branch_name("WEB-1", "???", "Task"), "feature/WEB-1");
        // A project started from a template in Polish names its types in Polish.
        assert_eq!(suggest_branch_name("WEB-12", "Logowanie", "Błąd"), "fix/WEB-12-logowanie");
        assert_eq!(suggest_branch_name("WEB-12", "Logowanie", "Epik"), "epic/WEB-12-logowanie");
        assert_eq!(suggest_branch_name("WEB-12", "Logowanie", "Zadanie"), "feature/WEB-12-logowanie");
    }

    #[test]
    fn a_project_pattern_names_the_branch() {
        assert_eq!(branch_name("", "WEB-12", "Login form", "Epic"), "epic/WEB-12-login-form", "empty is the default");
        assert_eq!(branch_name("{key}/{summary}", "WEB-12", "Login form", "Bug"), "WEB-12/login-form");
        assert_eq!(branch_name("work/{type}_{key}_{summary}", "WEB-1", "???", "Task"), "work/feature_WEB-1");
        assert_eq!(branch_name("{key}", "WEB-1", "Anything", "Task"), "WEB-1");
        assert_eq!(branch_name("{summary}-{key}", "WEB-1", "???", "Task"), "WEB-1", "an empty summary first takes the separator after it");
        assert_eq!(branch_name("{summary}/{key}", "WEB-1", "Login", "Task"), "login/WEB-1");
        assert_eq!(branch_name("{type}/{summary}-{key}", "WEB-1", "???", "Task"), "feature/WEB-1");
    }

    #[test]
    fn a_pattern_has_to_name_the_issue_and_make_a_branch() {
        assert_eq!(branch_pattern_problem(""), None);
        assert_eq!(branch_pattern_problem(DEFAULT_BRANCH_PATTERN), None);
        assert_eq!(branch_pattern_problem("dev/{key}-{summary}"), None);
        assert!(branch_pattern_problem("feature/{summary}").is_some(), "no key, nothing links");
        assert!(branch_pattern_problem("feature/{key} {summary}").is_some(), "a space");
        assert!(branch_pattern_problem("{key}/{who}").is_some(), "an unknown placeholder");
        assert!(branch_pattern_problem("/{key}").is_some());
        assert!(branch_pattern_problem("{key}..x").is_some());
        assert!(branch_pattern_problem("feat{key}").is_some(), "featWEB-12 does not link");
        assert!(branch_pattern_problem("{key}{summary}").is_some(), "WEB-12500-error links to the wrong issue");
        assert_eq!(branch_pattern_problem("{summary}-{key}"), None);
    }
}
