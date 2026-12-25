//! Which helper program runs a thread: one per engine (docs/sidecar-protocol.md). The
//! default engine, Claude Code, always has one (the sidecar, or what `TEAM_HUB_SIDECAR`
//! names), but for a cloud runner that has yet to fetch it (`Helpers::without`); another engine
//! has one only when this runner was given it. A thread whose engine has no helper here is
//! refused with a reason, never started with another engine's helper.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    /// The engines whose helper is not here, though the runner is meant to have it (`without`).
    absent: BTreeMap<String, Absent>,
}

/// An engine's helper that is not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absent {
    pub why: String,
    /// It is being fetched: a thread that needs it waits in the queue instead of failing.
    pub coming: bool,
}

impl Helpers {
    /// Only the default engine, run by `helper`.
    pub fn new(helper: Helper) -> Self {
        Self { by_engine: BTreeMap::from([(DEFAULT_ENGINE.to_string(), helper)]), absent: BTreeMap::new() }
    }

    /// The same, with `engine` run by `helper` (replacing what ran it before).
    pub fn with(mut self, engine: &str, helper: Helper) -> Self {
        self.absent.remove(engine.trim());
        self.by_engine.insert(engine.trim().to_string(), helper);
        self
    }

    /// The same, with nothing to run `engine`, and why.
    pub fn without(mut self, engine: &str, absent: Absent) -> Self {
        self.by_engine.remove(engine);
        self.absent.insert(engine.to_string(), absent);
        self
    }

    /// Why `engine` has no helper here, when `without` said so.
    pub fn why_absent(&self, engine: &str) -> Option<&str> {
        self.absent.get(engine).map(|absent| absent.why.as_str())
    }

    /// Whether the helper for a thread's engine is being fetched.
    pub fn is_coming(&self, engine: Option<&str>) -> bool {
        self.absent.get(engine_or_default(engine)).is_some_and(|absent| absent.coming)
    }

    /// The engines this runner has a helper for, in order of their names.
    pub fn engines(&self) -> Vec<&str> {
        self.by_engine.keys().map(String::as_str).collect()
    }

    /// The helper for a thread's engine; no engine (or a blank one) is the default engine.
    pub fn for_engine(&self, engine: Option<&str>) -> CoreResult<&Helper> {
        let engine = engine_or_default(engine);

        if let Some(why) = self.why_absent(engine) {
            return Err(CoreError::not_possible(format!("this runner has no helper for the engine \"{engine}\" now: {why}")));
        }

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

/// The engine of the Codex helper (`apps/desktop/sidecar/src/codex-main.ts`).
pub const CODEX_ENGINE: &str = crate::policy::CODEX_ENGINE;

/// Names the Codex CLI the bundled Codex helper runs, when it is not `codex` on PATH.
pub const CODEX_CLI_VARIABLE: &str = "TEAM_HUB_CODEX_CLI";

/// The Codex CLI on this machine: the file `TEAM_HUB_CODEX_CLI` names, else `codex` in one of
/// the `path` folders; none when there is no such file.
pub fn codex_cli(variables: &[(String, String)], path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let named = variables.iter().find(|(name, _)| name == CODEX_CLI_VARIABLE).map(|(_, value)| value.trim()).filter(|value| !value.is_empty());

    match named {
        Some(file) => Some(PathBuf::from(file)).filter(|file| file.is_file()),
        None => std::env::split_paths(path?).map(|folder| folder.join("codex")).find(|file| file.is_file()),
    }
}

/// `helpers` with Codex on the person's own sign-in (`policy::CODEX_LOGIN_ENGINE`, TEAM-100) run by
/// the helper of `codex`, when nothing named a helper for it already: the same helper, given a
/// copy of the sign-in instead of a key (`codex_login`). Nothing is added without a Codex helper.
pub fn with_codex_sign_in(helpers: Helpers) -> Helpers {
    let engine = crate::policy::CODEX_LOGIN_ENGINE;

    match (helpers.by_engine.get(CODEX_ENGINE).cloned(), helpers.by_engine.contains_key(engine)) {
        (Some(helper), false) => helpers.with(engine, helper),
        _ => helpers,
    }
}

/// The Codex CLI version the bundled Codex helper is written against: `CODEX_VERSION` in
/// `apps/desktop/sidecar/src/codex.ts`, which refuses a turn on any other version.
pub const CODEX_CLI_VERSION: &str = "0.175.0";

/// How long `codex --version` may take when the runner starts.
const CODEX_VERSION_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// The version `codex --version` prints, read the way the helper reads it (`versionIn` in
/// `codex.ts`): `codex-cli 0.175.0` → `0.175.0`.
pub fn codex_version_in(said: &str) -> Option<&str> {
    said.split_whitespace().find_map(|word| {
        let start = word.find(|c: char| c.is_ascii_digit())?;
        let version = &word[start..];
        let mut parts = version.splitn(3, '.');
        let numeric = |part: &str| part.chars().next().is_some_and(|c| c.is_ascii_digit());
        let (major, minor, patch) = (parts.next()?, parts.next()?, parts.next()?);
        let whole = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());

        (whole(major) && whole(minor) && numeric(patch)).then_some(version)
    })
}

/// What `cli --version` says, or why it said nothing; given up on after a deadline.
pub fn codex_cli_version(cli: &Path) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(cli)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("it did not start: {error}"))?;
    let began = std::time::Instant::now();

    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) if status.success() => break,
            Some(status) => return Err(format!("`--version` ended with {status}")),
            None if began.elapsed() > CODEX_VERSION_DEADLINE => {
                let _ = child.kill();
                let _ = child.wait();

                return Err(format!("`--version` gave no answer in {} seconds", CODEX_VERSION_DEADLINE.as_secs()));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }

    let mut said = String::new();

    if let Some(mut out) = child.stdout.take() {
        out.read_to_string(&mut said).map_err(|error| error.to_string())?;
    }

    Ok(said)
}

/// Why the bundled Codex helper is not offered (`bundled_codex`): a headless runner logs it as
/// its text, and Settings → Codex tells it by its kind (`CodexUnavailable`, TEAM-117).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexNote {
    NoSandbox,
    NoCli,
    /// `codex-main.ts` is not beside the agent helper's script: on an installed app, its agent
    /// runtime's helper folder is not placed yet.
    NoHelper,
    /// The CLI is in a version the helper refuses; `version` is what it said, when it said one.
    OtherVersion { cli: PathBuf, version: Option<String> },
    /// The CLI could not say its version: why.
    NoVersion { cli: PathBuf, why: String },
}

impl CodexNote {
    /// The kind of reason, as the interface tells it.
    pub fn reason(&self) -> crate::model::CodexUnavailable {
        use crate::model::CodexUnavailable;

        match self {
            Self::NoSandbox => CodexUnavailable::NoSandbox,
            Self::NoCli => CodexUnavailable::NoCli,
            Self::NoHelper => CodexUnavailable::NoHelper,
            Self::OtherVersion { .. } => CodexUnavailable::OtherVersion,
            Self::NoVersion { .. } => CodexUnavailable::NoVersion,
        }
    }

    /// The CLI the reason is about, when it is about one.
    pub fn cli(&self) -> Option<&Path> {
        match self {
            Self::OtherVersion { cli, .. } | Self::NoVersion { cli, .. } => Some(cli),
            _ => None,
        }
    }

    /// The version the CLI said (none when no version number was in its answer), or what went
    /// wrong asking it.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::OtherVersion { version, .. } => version.as_deref(),
            Self::NoVersion { why, .. } => Some(why),
            _ => None,
        }
    }
}

impl std::fmt::Display for CodexNote {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSandbox => formatter.write_str("there is no working sandbox here, and Codex reads and writes only through one"),
            Self::NoCli => write!(formatter, "there is no Codex CLI here (codex on PATH, or the file {CODEX_CLI_VARIABLE} names)"),
            Self::NoHelper => formatter.write_str("the Codex helper (codex-main.ts) is not beside the agent helper's script"),
            Self::OtherVersion { cli, version } => write!(
                formatter,
                "the Codex CLI at {} is version {}, and the Codex helper needs {CODEX_CLI_VERSION} (npm install --global @openai/codex@{CODEX_CLI_VERSION})",
                cli.display(),
                version.as_deref().unwrap_or("unknown"),
            ),
            Self::NoVersion { cli, why } => write!(formatter, "the Codex CLI at {} could not tell its version: {why}", cli.display()),
        }
    }
}

/// `helpers` with the bundled Codex helper added for the `codex` engine, when nothing named a
/// helper for it already, the Codex CLI is here (`cli`) in the version the helper accepts
/// (`version` says what it is), and shell commands can be confined: Codex reads and writes
/// only through its sandbox, so where there is none it is not offered
/// (docs/engines-and-providers.md § Engine: Codex CLI). A runner then announces Codex only
/// where its helper can run a turn; why it does not is logged. `bundled` makes the helper's
/// command line for the CLI's path, or none when the helper is not here; it is asked before
/// `version`, which is not called at all where there is no helper. Also returned: why
/// Codex is not offered, when it is not (`bundled_codex`), for a headless runner's log and for
/// Settings → Codex.
pub fn with_bundled_codex(
    helpers: Helpers,
    cli: Option<PathBuf>,
    sandboxed: bool,
    version: impl FnOnce(&Path) -> Result<String, String>,
    bundled: impl FnOnce(&Path) -> Option<Helper>,
) -> (Helpers, Option<CodexNote>) {
    // Without a CLI or a sandbox Codex was never meant to be offered here: nothing to warn about.
    let meant = cli.is_some() && sandboxed;
    let (helpers, why_not) = bundled_codex(helpers, cli, sandboxed, version, bundled);

    if let Some(why_not) = why_not.as_ref().filter(|_| meant) {
        tracing::warn!("Codex is not offered: {why_not}");
    }

    (helpers, why_not)
}

/// `with_bundled_codex` without the warning: why Codex is not offered when it is not; none when
/// it is, or when a helper was named for it. A headless runner says the reason in its log,
/// which is where somebody running a container reads it (`headless::announcement`).
pub fn bundled_codex(
    helpers: Helpers,
    cli: Option<PathBuf>,
    sandboxed: bool,
    version: impl FnOnce(&Path) -> Result<String, String>,
    bundled: impl FnOnce(&Path) -> Option<Helper>,
) -> (Helpers, Option<CodexNote>) {
    if helpers.by_engine.contains_key(CODEX_ENGINE) {
        return (helpers, None);
    }

    if !sandboxed {
        return (helpers, Some(CodexNote::NoSandbox));
    }

    let Some(cli) = cli else {
        return (helpers, Some(CodexNote::NoCli));
    };

    // The helper first: asking the CLI its version can take up to CODEX_VERSION_DEADLINE, and a
    // desktop app where no Codex helper can be found (an installed one before its agent runtime's
    // helper folder is placed) would wait for it for nothing (TEAM-106).
    let Some(helper) = bundled(&cli) else {
        return (helpers, Some(CodexNote::NoHelper));
    };

    match version(&cli) {
        Ok(said) if codex_version_in(&said) == Some(CODEX_CLI_VERSION) => (helpers.with(CODEX_ENGINE, helper), None),
        Ok(said) => {
            let version = codex_version_in(&said).map(String::from);

            (helpers, Some(CodexNote::OtherVersion { cli, version }))
        }
        Err(why) => (helpers, Some(CodexNote::NoVersion { cli, why })),
    }
}

/// The Codex helper's script beside the script a helper runs: `node /app/sidecar/src/main.ts`
/// → `/app/sidecar/src/codex-main.ts`, when that file is there. This is how a runner started
/// with `TEAM_HUB_SIDECAR` (the image's `node /app/sidecar/src/main.ts`) finds the Codex
/// helper of the same sidecar.
pub fn codex_script_beside(helper: &Helper) -> Option<PathBuf> {
    helper
        .arguments
        .iter()
        .map(Path::new)
        .filter(|argument| argument.file_name().is_some_and(|name| name == "main.ts"))
        .map(|script| script.with_file_name("codex-main.ts"))
        .find(|script| script.is_file())
}

/// Where the bundled Codex helper's script is (`codex_script`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexScript {
    /// Beside the packaged sidecar's script, or in the source tree this runner was built from:
    /// run by the configured Node, from a copy taken at start, like the sidecar's own script.
    Bundled(PathBuf),
    /// Beside the script the default engine's helper runs (`codex_script_beside`): run by that
    /// helper's program, as it is, like that helper.
    Beside { program: String, script: PathBuf },
}

/// The Codex helper's script: `codex-main.ts` beside the packaged sidecar script, when there is
/// one, else beside `source` (the sidecar's `main.ts` in the source tree this was built from),
/// else `beside` the default engine's helper script. The last is how the runner image, where
/// neither of the first two exists, finds it at `/app/sidecar/src/codex-main.ts`.
pub fn codex_script(packaged: Option<&Path>, source: &Path, beside: Option<(String, PathBuf)>) -> Option<CodexScript> {
    let bundled = packaged.filter(|script| script.exists()).unwrap_or(source).with_file_name("codex-main.ts");

    if bundled.is_file() {
        return Some(CodexScript::Bundled(bundled));
    }

    beside.map(|(program, script)| CodexScript::Beside { program, script })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(program: &str) -> Helper {
        Helper::new(program, vec![])
    }

    /// The next minor and the next patch version after the pin: never the pin, whatever it is
    /// bumped to, so bumping it touches no test.
    fn beside_the_pin() -> [String; 2] {
        let numbers: Vec<u64> = CODEX_CLI_VERSION.split('.').map(|part| part.parse().expect("CODEX_CLI_VERSION is major.minor.patch")).collect();
        let [major, minor, patch] = numbers[..] else { panic!("CODEX_CLI_VERSION ({CODEX_CLI_VERSION}) is not major.minor.patch") };

        [format!("{major}.{}.0", minor + 1), format!("{major}.{minor}.{}", patch + 1)]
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

    #[test]
    fn the_bundled_codex_helper_is_added_only_with_the_cli_and_a_sandbox_and_never_over_a_named_one() {
        let cli = Some(PathBuf::from("/usr/local/bin/codex"));
        let bundled = |cli: &Path| Some(Helper::new("node", vec!["codex-main.ts".into(), "--codex".into(), cli.to_string_lossy().into_owned()]));
        let pinned = |_: &Path| Ok(format!("codex-cli {CODEX_CLI_VERSION}\n"));

        let added = with_bundled_codex(Helpers::new(named("sidecar")), cli.clone(), true, pinned, bundled).0;

        assert_eq!(added.engines(), ["claude-code", "codex"]);
        assert_eq!(added.for_engine(Some("codex")).unwrap().arguments, ["codex-main.ts", "--codex", "/usr/local/bin/codex"]);
        // No CLI, no sandbox, or no helper here: the runner has no Codex and does not announce it.
        assert_eq!(with_bundled_codex(Helpers::new(named("sidecar")), None, true, pinned, bundled).0.engines(), ["claude-code"]);
        assert_eq!(with_bundled_codex(Helpers::new(named("sidecar")), cli.clone(), false, pinned, bundled).0.engines(), ["claude-code"]);
        assert_eq!(with_bundled_codex(Helpers::new(named("sidecar")), cli.clone(), true, pinned, |_| None).0.engines(), ["claude-code"]);

        // A helper named for Codex (an entry, or TEAM_HUB_SIDECAR_CODEX) stays.
        let named_one = with_bundled_codex(Helpers::new(named("sidecar")).with("codex", named("codex-given")), cli, true, pinned, bundled).0;

        assert_eq!(named_one.for_engine(Some("codex")).unwrap(), &named("codex-given"));
    }

    #[test]
    fn codex_on_the_persons_own_sign_in_is_run_by_the_codex_helper_and_only_where_there_is_one() {
        let with_codex = with_codex_sign_in(Helpers::new(named("sidecar")).with("codex", named("codex-helper")));

        assert_eq!(with_codex.engines(), ["claude-code", "codex", "codex-login"]);
        assert_eq!(with_codex.for_engine(Some("codex-login")).unwrap(), &named("codex-helper"));
        // No Codex helper: no Codex on a sign-in either.
        assert_eq!(with_codex_sign_in(Helpers::new(named("sidecar"))).engines(), ["claude-code"]);
        // A helper named for it stays.
        let named_one = with_codex_sign_in(Helpers::new(named("sidecar")).with("codex", named("codex-helper")).with("codex-login", named("given")));

        assert_eq!(named_one.for_engine(Some("codex-login")).unwrap(), &named("given"));
    }

    #[test]
    fn the_codex_cli_is_not_asked_its_version_where_there_is_no_codex_helper() {
        let cli = Some(PathBuf::from("/usr/local/bin/codex"));
        let bundled = |cli: &Path| Some(Helper::new("node", vec!["codex-main.ts".into(), "--codex".into(), cli.to_string_lossy().into_owned()]));
        let asked = std::cell::Cell::new(0);
        let counted = |answer: Result<String, String>| {
            let asked = &asked;

            move |_: &Path| {
                asked.set(asked.get() + 1);
                answer
            }
        };

        // No Codex helper found: `codex --version`, which may take its whole
        // deadline, is never run, and the reason told is the missing helper.
        let (helpers, why) = bundled_codex(Helpers::new(named("sidecar")), cli.clone(), true, counted(Ok(format!("codex-cli {CODEX_CLI_VERSION}\n"))), |_| None);

        assert_eq!((asked.get(), helpers.engines()), (0, vec!["claude-code"]));
        assert_eq!(why, Some(CodexNote::NoHelper));
        assert!(why.unwrap().to_string().contains("codex-main.ts"));

        // No helper and a CLI in another version: still not asked, still the helper is the reason.
        let [next_minor, _] = beside_the_pin();
        let (_, why) = bundled_codex(Helpers::new(named("sidecar")), cli.clone(), true, counted(Ok(format!("codex-cli {next_minor}\n"))), |_| None);

        assert_eq!(asked.get(), 0);
        assert_eq!(why, Some(CodexNote::NoHelper));

        // The helper is here: asked once.
        let (helpers, why) = bundled_codex(Helpers::new(named("sidecar")), cli, true, counted(Ok(format!("codex-cli {CODEX_CLI_VERSION}\n"))), bundled);

        assert_eq!((asked.get(), helpers.engines(), why), (1, vec!["claude-code", "codex"], None));
    }

    #[test]
    fn a_codex_cli_in_another_version_or_that_cannot_say_its_version_is_not_offered() {
        let cli = Some(PathBuf::from("/usr/local/bin/codex"));
        let bundled = |cli: &Path| Some(Helper::new("node", vec!["codex-main.ts".into(), "--codex".into(), cli.to_string_lossy().into_owned()]));
        let offered = |version: Result<String, String>| -> Vec<String> {
            with_bundled_codex(Helpers::new(named("sidecar")), cli.clone(), true, |_| version, bundled).0.engines().into_iter().map(String::from).collect()
        };

        // The helper would refuse every turn on these, so the runner does not take Codex runs.
        for other in beside_the_pin() {
            assert_eq!(offered(Ok(format!("codex-cli {other}\n"))), ["claude-code"], "{other}");
        }
        assert_eq!(offered(Ok("codex-cli\n".to_string())), ["claude-code"]);
        assert_eq!(offered(Err("it did not start".to_string())), ["claude-code"]);
        assert_eq!(offered(Ok(format!("codex-cli {CODEX_CLI_VERSION}\n"))), ["claude-code", "codex"]);
    }

    #[test]
    fn why_codex_is_not_offered_is_told_and_nothing_is_told_when_it_is() {
        let cli = Some(PathBuf::from("/usr/local/bin/codex"));
        let bundled = |cli: &Path| Some(Helper::new("node", vec!["codex-main.ts".into(), "--codex".into(), cli.to_string_lossy().into_owned()]));
        let pinned = |_: &Path| Ok(format!("codex-cli {CODEX_CLI_VERSION}\n"));
        let why = |cli: Option<PathBuf>, sandboxed: bool, version: Result<String, String>, here: bool| {
            let (helpers, why) = bundled_codex(Helpers::new(named("sidecar")), cli, sandboxed, |_| version, |cli| bundled(cli).filter(|_| here));

            assert_eq!(helpers.engines().contains(&CODEX_ENGINE), why.is_none(), "{why:?}");
            why.map(|why| why.to_string()).unwrap_or_default()
        };

        assert_eq!(why(cli.clone(), true, pinned(Path::new("")), true), "");
        assert_eq!(why(cli.clone(), false, pinned(Path::new("")), true), "there is no working sandbox here, and Codex reads and writes only through one");
        assert!(why(None, true, pinned(Path::new("")), true).starts_with("there is no Codex CLI here"));
        let [next_minor, _] = beside_the_pin();
        assert!(why(cli.clone(), true, Ok(format!("codex-cli {next_minor}")), true).contains(&format!("is version {next_minor}, and the Codex helper needs {CODEX_CLI_VERSION}")));
        assert!(why(cli.clone(), true, Err("it did not start".into()), true).ends_with("could not tell its version: it did not start"));
        assert!(why(cli.clone(), true, pinned(Path::new("")), false).contains("codex-main.ts"));

        // A helper named for Codex: offered, nothing to tell.
        let (named_one, why) = bundled_codex(Helpers::new(named("sidecar")).with("codex", named("given")), None, false, pinned, bundled);

        assert_eq!((named_one.engines(), why), (vec!["claude-code", "codex"], None));
    }

    #[test]
    fn the_codex_helper_is_found_beside_the_script_the_default_helper_runs() {
        let folder = std::env::temp_dir().join(format!("codex-beside-{}", std::process::id()));
        let main = folder.join("main.ts");

        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&main, "").unwrap();

        let image_like = Helper::new("node", vec![main.to_string_lossy().into_owned()]);

        // Only main.ts: no Codex helper there.
        assert_eq!(codex_script_beside(&image_like), None);

        std::fs::write(folder.join("codex-main.ts"), "").unwrap();

        assert_eq!(codex_script_beside(&image_like), Some(folder.join("codex-main.ts")));
        // An installed desktop app's helper: its launcher, told the runtime's helper-<hash>/main.ts.
        let launcher_like = Helper::new("node", vec!["/app/sidecar/launch.mjs".into(), main.to_string_lossy().into_owned()]);

        assert_eq!(codex_script_beside(&launcher_like), Some(folder.join("codex-main.ts")));
        // A helper that is not the sidecar's main.ts (a fake agent, another program): none.
        assert_eq!(codex_script_beside(&Helper::new(main.to_string_lossy(), vec!["--quiet".into()])), None);
        assert_eq!(codex_script_beside(&Helper::new("node", vec![folder.join("other.ts").to_string_lossy().into_owned()])), None);

        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_codex_helper_is_the_packaged_one_else_the_source_trees_else_the_one_beside_the_default_helper() {
        let root = std::env::temp_dir().join(format!("codex-script-{}", std::process::id()));
        let (packaged, source, image) = (root.join("packaged"), root.join("source"), root.join("image"));

        for folder in [&packaged, &source, &image] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("main.ts"), "").unwrap();
            std::fs::write(folder.join("codex-main.ts"), "").unwrap();
        }

        let beside = || Some(("/usr/local/bin/node".to_string(), image.join("codex-main.ts")));
        let pick = |packaged: Option<&Path>, source: &Path| codex_script(packaged, source, beside());

        assert_eq!(pick(Some(&packaged.join("main.ts")), &source.join("main.ts")), Some(CodexScript::Bundled(packaged.join("codex-main.ts"))));
        // No packaged script (a runner): the source tree's.
        assert_eq!(pick(None, &source.join("main.ts")), Some(CodexScript::Bundled(source.join("codex-main.ts"))));
        assert_eq!(pick(Some(&root.join("gone/main.ts")), &source.join("main.ts")), Some(CodexScript::Bundled(source.join("codex-main.ts"))));

        // The image: no source tree where it was built. The one beside TEAM_HUB_SIDECAR's main.ts,
        // with that helper's program.
        let image_pick = pick(None, &root.join("built-elsewhere/main.ts"));

        assert_eq!(image_pick, Some(CodexScript::Beside { program: "/usr/local/bin/node".to_string(), script: image.join("codex-main.ts") }));

        // A source tree without the Codex helper is passed over too; with nothing beside: none.
        std::fs::remove_file(source.join("codex-main.ts")).unwrap();

        assert!(matches!(pick(None, &source.join("main.ts")), Some(CodexScript::Beside { .. })));
        assert_eq!(codex_script(None, &source.join("main.ts"), None), None);

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The runner image (apps/runner/Dockerfile) installs the Codex CLI the helper pins, and
    /// runs the sidecar's `main.ts` from the folder that holds `codex-main.ts` too, where a
    /// runner started with its `TEAM_HUB_SIDECAR` finds the Codex helper. Bumping the version is
    /// docs/cloud-runner.md → Updating the Codex CLI: this test fails until all three places agree.
    #[test]
    fn the_runner_image_installs_the_pinned_codex_cli_beside_the_sidecar() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let dockerfile = std::fs::read_to_string(root.join("apps/runner/Dockerfile")).unwrap();

        assert!(
            dockerfile.contains(&format!("ARG CODEX_CLI_VERSION={CODEX_CLI_VERSION}\n")),
            "apps/runner/Dockerfile does not pin the Codex CLI at CODEX_CLI_VERSION ({CODEX_CLI_VERSION})"
        );
        assert!(dockerfile.contains("npm install --global @openai/codex@${CODEX_CLI_VERSION}"), "{dockerfile}");
        assert!(dockerfile.contains("COPY apps/desktop/sidecar/src ./src") && dockerfile.contains("COPY --from=sidecar /sidecar /app/sidecar"), "{dockerfile}");
        assert!(dockerfile.contains("TEAM_HUB_SIDECAR=\"node /app/sidecar/src/main.ts\""), "{dockerfile}");
        assert!(root.join("apps/desktop/sidecar/src/codex-main.ts").is_file());
        // No helper is named for Codex: a named one would be offered without the version and sandbox checks.
        assert!(!dockerfile.contains("TEAM_HUB_SIDECAR_CODEX"), "{dockerfile}");

        // Its licence texts are not in the npm package: they are copied from the same version's tag.
        let licences = std::fs::read_to_string(root.join("apps/runner/licenses/README")).unwrap();

        assert!(licences.contains(&format!("@openai/codex {CODEX_CLI_VERSION}")) && licences.contains(&format!("rust-v{CODEX_CLI_VERSION}")), "{licences}");
    }

    #[test]
    fn an_engine_whose_helper_is_not_here_is_refused_with_the_reason_until_it_comes() {
        let absent = |coming| Absent { why: "it is being fetched".to_string(), coming };
        let helpers = Helpers::new(Helper::new("node", vec![])).with("codex", Helper::new("codex-helper", vec![])).without(DEFAULT_ENGINE, absent(true));

        assert_eq!(helpers.engines(), ["codex"]);
        assert!(helpers.for_engine(None).unwrap_err().to_string().contains("\"claude-code\" now: it is being fetched"));
        assert_eq!((helpers.is_coming(None), helpers.is_coming(Some("codex"))), (true, false));
        assert!(!helpers.clone().without(DEFAULT_ENGINE, absent(false)).is_coming(None));

        let here = helpers.with(DEFAULT_ENGINE, Helper::new("node", vec![]));

        assert_eq!(here.engines(), ["claude-code", "codex"]);
        assert_eq!((here.why_absent(DEFAULT_ENGINE), here.is_coming(None)), (None, false));
    }

    #[test]
    fn the_version_of_a_codex_cli_is_read_the_way_the_helper_reads_it() {
        assert_eq!(codex_version_in("codex-cli 0.175.0\n"), Some("0.175.0"));
        assert_eq!(codex_version_in("codex-cli 0.176.0-alpha.1"), Some("0.176.0-alpha.1"));
        assert_eq!(codex_version_in("codex-cli dev"), None);
        assert_eq!(codex_version_in(""), None);
    }

    #[test]
    fn the_pinned_codex_version_is_the_helpers() {
        let helper = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../sidecar/src/codex.ts")).unwrap();

        assert!(
            helper.contains(&format!("export const CODEX_VERSION = '{CODEX_CLI_VERSION}';")),
            "CODEX_CLI_VERSION ({CODEX_CLI_VERSION}) is not CODEX_VERSION in apps/desktop/sidecar/src/codex.ts"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_cli_is_asked_its_version() {
        let folder = std::env::temp_dir().join(format!("codex-version-{}", std::process::id()));
        let says = folder.join("codex");
        let fails = folder.join("codex-failing");

        std::fs::create_dir_all(&folder).unwrap();
        crate::write_program(&says, "#!/bin/sh\necho \"codex-cli 0.175.0\"\n");
        crate::write_program(&fails, "#!/bin/sh\nexit 3\n");

        assert_eq!(codex_cli_version(&says).as_deref(), Ok("codex-cli 0.175.0\n"));
        assert!(codex_cli_version(&fails).is_err());
        assert!(codex_cli_version(&folder.join("nowhere")).is_err());

        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn the_codex_cli_is_the_named_file_or_codex_on_path() {
        let folder = std::env::temp_dir().join(format!("codex-cli-{}", std::process::id()));
        let on_path = folder.join("codex");

        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&on_path, "#!/bin/sh\n").unwrap();

        let path = std::env::join_paths([Path::new("/nowhere"), folder.as_path()]).unwrap();
        let named_file = vec![(CODEX_CLI_VARIABLE.to_string(), on_path.to_string_lossy().into_owned())];
        let named_nothing = vec![(CODEX_CLI_VARIABLE.to_string(), "/nowhere/codex".to_string())];

        assert_eq!(codex_cli(&[], Some(path.as_os_str())), Some(on_path.clone()));
        assert_eq!(codex_cli(&named_file, None), Some(on_path));
        // A name that leads nowhere is no CLI, and PATH is not looked at instead.
        assert_eq!(codex_cli(&named_nothing, Some(path.as_os_str())), None);
        assert_eq!(codex_cli(&[], Some(std::ffi::OsStr::new("/nowhere"))), None);

        let _ = std::fs::remove_dir_all(folder);
    }
}
