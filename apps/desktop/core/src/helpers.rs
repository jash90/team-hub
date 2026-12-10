//! Which helper program runs a thread: one per engine (docs/sidecar-protocol.md). The
//! default engine, Claude Code, always has one (the sidecar, or what `TEAM_HUB_SIDECAR`
//! names); another engine has one only when this runner was given it. A thread whose engine
//! has no helper here is refused with a reason, never started with another engine's helper.

use std::collections::BTreeMap;

use crate::config::{ENGINE_SIDECAR_PREFIX, SIDECAR_VARIABLE};
use crate::error::{CoreError, CoreResult};
use crate::protocol::DEFAULT_ENGINE;

/// A helper process: the program, then its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper {
    pub program: String,
    pub arguments: Vec<String>,
}

impl Helper {
    pub fn new(program: impl Into<String>, arguments: Vec<String>) -> Self {
        Self { program: program.into(), arguments }
    }

    /// `node /path/main.ts --flag` → the program and its arguments; none for a blank line.
    pub fn from_command_line(line: &str) -> Option<Self> {
        let mut parts = line.split_whitespace().map(String::from);
        let program = parts.next()?;

        Some(Self { program, arguments: parts.collect() })
    }
}

impl From<(String, Vec<String>)> for Helper {
    fn from((program, arguments): (String, Vec<String>)) -> Self {
        Self { program, arguments }
    }
}

/// The helpers of this runner, by engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helpers {
    by_engine: BTreeMap<String, Helper>,
}

impl Helpers {
    /// Only the default engine, run by `helper`.
    pub fn new(helper: Helper) -> Self {
        Self { by_engine: BTreeMap::from([(DEFAULT_ENGINE.to_string(), helper)]) }
    }

    /// The same, with `engine` run by `helper` (replacing what ran it before).
    pub fn with(mut self, engine: &str, helper: Helper) -> Self {
        self.by_engine.insert(engine.trim().to_string(), helper);
        self
    }

    /// The engines this runner has a helper for, in order of their names.
    pub fn engines(&self) -> Vec<&str> {
        self.by_engine.keys().map(String::as_str).collect()
    }

    /// The helper for a thread's engine; no engine (or a blank one) is the default engine.
    pub fn for_engine(&self, engine: Option<&str>) -> CoreResult<&Helper> {
        let engine = engine_or_default(engine);

        self.by_engine.get(engine).ok_or_else(|| {
            CoreError::not_possible(format!(
                "this runner has no helper for the engine \"{engine}\" (it has: {}); start the run on a runner that has one, or give this one a helper with {}",
                self.engines().join(", "),
                variable_for(engine),
            ))
        })
    }
}

/// The engine a thread runs on: the one it names, or the default one.
pub fn engine_or_default(engine: Option<&str>) -> &str {
    engine.map(str::trim).filter(|engine| !engine.is_empty()).unwrap_or(DEFAULT_ENGINE)
}

/// The variable that names the helper of `engine`: `codex` → `TEAM_HUB_SIDECAR_CODEX`.
pub fn variable_for(engine: &str) -> String {
    let name: String = engine.chars().map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_uppercase() } else { '_' }).collect();

    format!("{ENGINE_SIDECAR_PREFIX}{name}")
}

/// The engine a `TEAM_HUB_SIDECAR_<ENGINE>` variable names, or none when the name is not one:
/// `TEAM_HUB_SIDECAR_CODEX` → `codex`, `TEAM_HUB_SIDECAR_CLAUDE_CODE` → `claude-code`.
fn engine_of_variable(name: &str) -> Option<String> {
    let rest = name.strip_prefix(ENGINE_SIDECAR_PREFIX)?;
    let fits = !rest.is_empty()
        && rest.chars().all(|character| character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_')
        && !rest.starts_with('_')
        && !rest.ends_with('_');

    fits.then(|| rest.to_ascii_lowercase().replace('_', "-"))
}

/// The helpers named by `TEAM_HUB_SIDECAR_<ENGINE>` variables among `variables`, by engine.
/// `TEAM_HUB_SIDECAR` itself is not one of them: it names the default engine's helper.
pub fn engine_helpers_from(variables: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, Helper> {
    variables
        .into_iter()
        .filter(|(name, _)| name != SIDECAR_VARIABLE)
        .filter_map(|(name, value)| Some((engine_of_variable(&name)?, Helper::from_command_line(&value)?)))
        .collect()
}

/// Whether `variables` name the default engine's helper, the way `pick` reads them:
/// `TEAM_HUB_SIDECAR` or `TEAM_HUB_SIDECAR_CLAUDE_CODE`, not blank.
pub fn default_is_named(variables: impl IntoIterator<Item = (String, String)>) -> bool {
    let own = variable_for(DEFAULT_ENGINE);

    variables.into_iter().any(|(name, value)| (name == SIDECAR_VARIABLE || name == own) && Helper::from_command_line(&value).is_some())
}

/// The helper of each engine this runner has, from what it was given and its environment.
///
/// The default engine's: `given`, else `TEAM_HUB_SIDECAR`, else `TEAM_HUB_SIDECAR_CLAUDE_CODE`,
/// else `bundled()` (the sidecar). Another engine's: its entry in `engines`, else its
/// `TEAM_HUB_SIDECAR_<ENGINE>`. An entry for the default engine in `engines` is left out, as
/// its variable is: only the order above names the default engine's helper.
pub fn pick(
    given: Option<Helper>,
    engines: BTreeMap<String, Helper>,
    variables: impl IntoIterator<Item = (String, String)>,
    bundled: impl FnOnce() -> Helper,
) -> Helpers {
    let variables: Vec<(String, String)> = variables.into_iter().collect();
    let sidecar = variables.iter().find(|(name, _)| name == SIDECAR_VARIABLE).and_then(|(_, value)| Helper::from_command_line(value));
    let mut named = engine_helpers_from(variables);
    let own = named.remove(DEFAULT_ENGINE);
    let default = given.or(sidecar).or(own).unwrap_or_else(bundled);

    let others = engines.into_iter().filter(|(engine, _)| engine.trim() != DEFAULT_ENGINE);

    named.into_iter().chain(others).fold(Helpers::new(default), |helpers, (engine, helper)| helpers.with(&engine, helper))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(program: &str) -> Helper {
        Helper::new(program, vec![])
    }

    #[test]
    fn a_thread_without_an_engine_gets_the_default_helper() {
        let helpers = Helpers::new(named("sidecar")).with("codex", named("codex-helper"));

        assert_eq!(helpers.for_engine(None).unwrap(), &named("sidecar"));
        assert_eq!(helpers.for_engine(Some("  ")).unwrap(), &named("sidecar"));
    }

    #[test]
    fn a_thread_that_names_claude_code_gets_the_same_helper() {
        let helpers = Helpers::new(named("sidecar")).with("codex", named("codex-helper"));

        assert_eq!(helpers.for_engine(Some("claude-code")).unwrap(), helpers.for_engine(None).unwrap());
        assert_eq!(helpers.for_engine(Some("codex")).unwrap(), &named("codex-helper"));
    }

    #[test]
    fn an_engine_without_a_helper_is_refused_with_the_reason_and_never_falls_back() {
        let helpers = Helpers::new(named("sidecar"));
        let refused = helpers.for_engine(Some("codex")).unwrap_err().to_string();

        assert!(refused.contains("no helper for the engine \"codex\""), "{refused}");
        assert!(refused.contains("it has: claude-code"), "{refused}");
        assert!(refused.contains("TEAM_HUB_SIDECAR_CODEX"), "{refused}");
        // Names are not guessed at: another spelling is another engine.
        assert!(helpers.for_engine(Some("Claude-Code")).is_err());
    }

    #[test]
    fn helpers_per_engine_are_read_from_their_variables() {
        let found = engine_helpers_from([
            ("TEAM_HUB_SIDECAR_CODEX".to_string(), "node /opt/codex/main.ts --quiet".to_string()),
            ("TEAM_HUB_SIDECAR_CLAUDE_CODE".to_string(), "node /opt/claude/main.ts".to_string()),
            // The default engine's own variable, a blank one and names that are no engine.
            ("TEAM_HUB_SIDECAR".to_string(), "fake".to_string()),
            ("TEAM_HUB_SIDECAR_EMPTY".to_string(), "  ".to_string()),
            ("TEAM_HUB_SIDECAR_".to_string(), "x".to_string()),
            ("TEAM_HUB_SIDECAR_lower".to_string(), "x".to_string()),
            ("TEAM_HUB_SIDECAR__X".to_string(), "x".to_string()),
            ("PATH".to_string(), "/usr/bin".to_string()),
        ]);

        assert_eq!(found.keys().collect::<Vec<_>>(), ["claude-code", "codex"]);
        assert_eq!(found["codex"], Helper::new("node", vec!["/opt/codex/main.ts".into(), "--quiet".into()]));
        assert_eq!(variable_for("claude-code"), "TEAM_HUB_SIDECAR_CLAUDE_CODE");
    }

    fn variables(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn either_variable_of_the_default_engine_names_its_helper() {
        assert!(default_is_named(variables(&[("TEAM_HUB_SIDECAR", "node main.ts")])));
        assert!(default_is_named(variables(&[("TEAM_HUB_SIDECAR_CLAUDE_CODE", "node main.ts")])));
        assert!(!default_is_named(variables(&[("TEAM_HUB_SIDECAR", "  "), ("TEAM_HUB_SIDECAR_CLAUDE_CODE", "")])));
        // Another engine's helper leaves the default one as it is.
        assert!(!default_is_named(variables(&[("TEAM_HUB_SIDECAR_CODEX", "node codex.ts")])));
    }

    #[test]
    fn the_default_helper_is_the_given_one_then_its_variables_then_the_sidecar() {
        let all = variables(&[("TEAM_HUB_SIDECAR", "sidecar-variable"), ("TEAM_HUB_SIDECAR_CLAUDE_CODE", "engine-variable")]);
        let bundled = || named("bundled");
        let default_of = |helpers: Helpers| helpers.for_engine(None).unwrap().clone();

        assert_eq!(default_of(pick(Some(named("given")), BTreeMap::new(), all.clone(), bundled)), named("given"));
        assert_eq!(default_of(pick(None, BTreeMap::new(), all.clone(), bundled)), named("sidecar-variable"));
        assert_eq!(default_of(pick(None, BTreeMap::new(), all[1..].to_vec(), bundled)), named("engine-variable"));
        assert_eq!(default_of(pick(None, BTreeMap::new(), vec![], bundled)), named("bundled"));
    }

    #[test]
    fn an_engines_entry_for_the_default_engine_overrides_neither_the_given_helper_nor_the_variable() {
        let given_for_default = || BTreeMap::from([("claude-code".to_string(), named("engine-entry")), (" claude-code ".to_string(), named("padded-entry"))]);
        let bundled = || named("bundled");
        let default_of = |helpers: Helpers| helpers.for_engine(None).unwrap().clone();

        assert_eq!(default_of(pick(Some(named("given")), given_for_default(), vec![], bundled)), named("given"));
        assert_eq!(default_of(pick(None, given_for_default(), variables(&[("TEAM_HUB_SIDECAR", "sidecar-variable")]), bundled)), named("sidecar-variable"));
        assert_eq!(default_of(pick(None, given_for_default(), vec![], bundled)), named("bundled"));
        assert_eq!(pick(None, given_for_default(), vec![], bundled).engines(), ["claude-code"]);
    }

    #[test]
    fn another_engine_is_run_by_its_given_helper_then_its_variable() {
        let all = variables(&[("TEAM_HUB_SIDECAR_CODEX", "codex-variable"), ("TEAM_HUB_SIDECAR_GEMINI", "gemini-variable")]);
        let given = BTreeMap::from([("codex".to_string(), named("codex-given"))]);
        let helpers = pick(None, given, all, || named("bundled"));

        assert_eq!(helpers.engines(), ["claude-code", "codex", "gemini"]);
        assert_eq!(helpers.for_engine(Some("codex")).unwrap(), &named("codex-given"));
        assert_eq!(helpers.for_engine(Some("gemini")).unwrap(), &named("gemini-variable"));
        assert_eq!(helpers.for_engine(None).unwrap(), &named("bundled"));
    }
}
