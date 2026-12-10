//! Reads what the e2e framework writes about a run: its JSON report (`report-1`, the document
//! the `json` reporter prints and `.e2e/report.json` holds) and the JUnit XML of its `junit`
//! reporter. Both become the same [`ParsedRun`]. Nothing here touches the database.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use hub_app::{ApiError, ApiResult};
use hub_core::keys::{extract_issue_keys, KeyCase};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::session::{self, Session};
use crate::types::{E2eRunStatus, E2eStatus};

const MAX_MESSAGE_CHARS: usize = 4000;
const MAX_TITLE_CHARS: usize = 500;
const MAX_FILE_CHARS: usize = 300;
/// What a run keeps of its report's `run.explore`; past that, its steps go first, then its least
/// severe findings (the report lists the most severe first).
pub const MAX_EXPLORE_BYTES: usize = 2 * 1024 * 1024;
/// The virtual file the one result of an exploration is under (`docs/reference/cli.mdx`,
/// `e2e explore` → "Report"); it is titled by the goal.
pub const EXPLORE_FILE: &str = "explore";
/// The field a record of an exploration cut to `MAX_EXPLORE_BYTES` gets: how many steps and
/// findings it lost. The framework's record has no such field (`explore` takes no other).
pub const TRIMMED: &str = "trimmed";
/// Between the describe titles and the test's own, as the framework's JUnit names join them.
pub const TITLE_SEPARATOR: &str = " > ";

/// Whether a file holds setup tests by the framework's convention: `.setup.` in its name, as in
/// `setup/owner.setup.e2e.ts` (`isSetup` of the web app). For a report that does not say (JUnit).
pub fn is_setup_file(file: &str) -> bool {
    file.rsplit('/').next().unwrap_or(file).contains(".setup.")
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedResult {
    pub file: String,
    pub title: String,
    /// Target, agent and repeat, when the run had more than one of them.
    pub variant: String,
    pub tags: Vec<String>,
    /// Where the test is declared.
    pub declared_line: Option<i64>,
    /// The line that failed, else where the test is declared.
    pub line: Option<i64>,
    pub status: E2eStatus,
    pub duration_ms: i64,
    pub attempts: i64,
    pub message: Option<String>,
    pub error_code: Option<String>,
    pub agent_steps: i64,
    pub model_calls: i64,
    pub model_tokens: i64,
    pub cost_usd: Option<f64>,
    /// The tokens its steps took, model by model.
    pub model_usage: Vec<ModelUsage>,
    /// Annotation texts, read for issue keys beside the title.
    pub notes: Vec<String>,
    /// Issue keys the title, tags and annotations mention; filled by [`ParsedRun::find_issue_keys`].
    pub issue_keys: Vec<String>,
    /// What the report says happened, attempt by attempt; none for a report without steps (JUnit).
    pub session: Option<Session>,
    /// A setup test (`kind: "setup"`): a sign-in that saves a session for the tests after it.
    pub setup: bool,
}

/// The tokens steps took on one model, as the report counts them (`$defs/model` of the e2e
/// package's `schema/report-v1.schema.json`): what was sent, what came back, and of what was sent,
/// what was read from or written to the provider's prompt cache.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelUsage {
    /// The model's id as the provider knows it (`claude-sonnet-5-5`).
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
}

impl ModelUsage {
    /// What these tokens cost at `prices` (US dollars per million tokens). The report's input
    /// tokens are all that was sent, cache reads and writes among them, whatever the provider
    /// counts them as (the AI SDK adds Anthropic's `cache_read_input_tokens` and
    /// `cache_creation_input_tokens` to its `input_tokens`; OpenAI's `prompt_tokens` hold its
    /// `cached_tokens`): seen with e2e 0.26.1 on both wires. So the rest is priced as plain input.
    pub fn cost(&self, prices: &hub_app::ModelPrices) -> f64 {
        let plain = (self.input_tokens - self.cache_read_tokens - self.cache_write_tokens).max(0);

        (plain as f64 * prices.input
            + self.output_tokens as f64 * prices.output
            + self.cache_read_tokens as f64 * prices.cached_input
            + self.cache_write_tokens as f64 * prices.cache_write)
            / 1_000_000.0
    }

    /// Usages of the same model taken together, in the order the models first appear.
    fn add_up<'a>(usages: impl IntoIterator<Item = &'a ModelUsage>) -> Vec<ModelUsage> {
        let mut total: Vec<ModelUsage> = Vec::new();

        for usage in usages {
            match total.iter_mut().find(|known| known.model == usage.model) {
                Some(known) => {
                    known.input_tokens += usage.input_tokens;
                    known.output_tokens += usage.output_tokens;
                    known.cache_read_tokens += usage.cache_read_tokens;
                    known.cache_write_tokens += usage.cache_write_tokens;
                }
                None => total.push(usage.clone()),
            }
        }

        total
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedRun {
    pub format: &'static str,
    pub external_id: Option<String>,
    pub status: E2eRunStatus,
    pub started_at: Option<String>,
    pub duration_ms: i64,
    pub runner: Option<String>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub error: Option<String>,
    pub model_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    /// The tokens of every test's steps, model by model.
    pub model_usage: Vec<ModelUsage>,
    pub results: Vec<ParsedResult>,
    /// The report's `run.explore` as JSON, for a run of `e2e explore`; cut to `MAX_EXPLORE_BYTES`.
    pub explore: Option<String>,
}

impl ParsedRun {
    /// Whether the report is of an exploration alone, as `model::IS_EXPLORATION` tells it from what
    /// a run keeps (an `explore` job tells it too): a record of one, and no result but the
    /// exploration's and the setup tests it was started after (`e2e explore --session`).
    pub fn explores_only(&self) -> bool {
        self.explore.is_some() && self.results.iter().all(|result| result.file == EXPLORE_FILE || result.setup)
    }

    /// Finds the issue keys each test names: in its title (describe titles included) and
    /// annotations as written (`WEB-12`), in its tags in any case (`@web-12`).
    pub fn find_issue_keys(&mut self, projects: &HashSet<String>) {
        let explored = self.explore.is_some();
        let explores_only = self.explores_only();

        self.results.par_iter_mut().for_each(|result| {
            // An exploration's result is titled by its goal: a key the goal names is what it
            // explored, not an issue it verifies. The sign-in it was started after is no test of
            // the suite there either.
            if (explored && result.file == EXPLORE_FILE) || (explores_only && result.setup) {
                result.issue_keys = Vec::new();

                return;
            }

            let mut keys = extract_issue_keys(&result.title, projects, KeyCase::Exact);
            let more = result
                .tags
                .iter()
                .flat_map(|tag| extract_issue_keys(tag, projects, KeyCase::Any))
                .chain(result.notes.iter().flat_map(|note| extract_issue_keys(note, projects, KeyCase::Exact)));

            for key in more {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }

            result.issue_keys = keys;
        });
    }
}

pub(crate) fn cut(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

pub(crate) fn clean(text: Option<&str>, max_chars: usize) -> Option<String> {
    text.map(str::trim).filter(|text| !text.is_empty()).map(|text| cut(text, max_chars))
}

/// A timestamp as UTC in the format the rest of the database uses; none when it cannot be read.
pub fn normalize_time(text: &str) -> Option<String> {
    let text = text.trim();
    let parsed = DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").map(|at| at.and_utc()))
        .ok()?;

    Some(parsed.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn millis_between(start: Option<&str>, end: Option<&str>) -> Option<i64> {
    let start = DateTime::parse_from_rfc3339(start?).ok()?;
    let end = DateTime::parse_from_rfc3339(end?).ok()?;

    Some((end - start).num_milliseconds().max(0))
}

/// Results that would collide (the same test and variant twice in one file) get a counter.
fn tell_apart(results: &mut [ParsedResult]) {
    let mut seen: HashMap<(String, String, String), u32> = HashMap::new();

    for result in results {
        let count = seen.entry((result.file.clone(), result.title.clone(), result.variant.clone())).or_insert(0);
        *count += 1;

        if *count > 1 {
            result.variant = if result.variant.is_empty() { format!("#{count}") } else { format!("{} #{count}", result.variant) };
        }
    }
}

// ---------- the JSON report ----------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Document {
    schema_version: Option<String>,
    run: Option<DocRun>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocRun {
    id: Option<String>,
    status: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    runner: Option<DocRunner>,
    vcs: Option<DocVcs>,
    results: Vec<DocResult>,
    serial_groups: Vec<DocGroup>,
    errors: Vec<DocError>,
    usage: Option<DocUsage>,
    explore: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DocRunner {
    name: Option<String>,
    version: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DocVcs {
    commit: Option<String>,
    branch: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocUsage {
    model_tokens: Option<f64>,
    estimated_cost_usd: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocSource {
    pub(crate) file: Option<String>,
    pub(crate) line: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocSkip {
    cause: Option<String>,
    reason: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocResult {
    id: Option<String>,
    test_id: Option<String>,
    /// `test` or `setup`.
    kind: Option<String>,
    title_path: Vec<String>,
    file: Option<String>,
    source: Option<DocSource>,
    target_id: Option<String>,
    agent: Option<String>,
    repeat: Option<f64>,
    tags: Vec<String>,
    annotations: Option<Value>,
    selected: Option<bool>,
    serial_group_id: Option<String>,
    status: Option<String>,
    skip: Option<DocSkip>,
    attempts: Vec<DocAttempt>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocAttempt {
    index: Option<f64>,
    status: Option<String>,
    started_at: Option<String>,
    duration_ms: Option<f64>,
    error: Option<DocError>,
    secondary_errors: Vec<DocError>,
    steps: Vec<DocStep>,
    app_log: Vec<DocLogLine>,
    failure: Option<DocFailure>,
    artifacts: Vec<DocArtifact>,
    environment: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocGroup {
    id: Option<String>,
    attempts: Vec<DocGroupAttempt>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocGroupAttempt {
    index: Option<f64>,
    status: Option<String>,
    started_at: Option<String>,
    cut_retry: Option<bool>,
    error: Option<DocError>,
    secondary_errors: Vec<DocError>,
    members: Vec<DocMember>,
    artifacts: Vec<DocArtifact>,
    environment: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocMember {
    test_id: Option<String>,
    status: Option<String>,
    started_at: Option<String>,
    duration_ms: Option<f64>,
    error: Option<DocError>,
    secondary_errors: Vec<DocError>,
    steps: Vec<DocStep>,
    app_log: Vec<DocLogLine>,
    failure: Option<DocFailure>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocError {
    pub(crate) code: Option<String>,
    pub(crate) message: Option<String>,
    phase: Option<String>,
    pub(crate) source: Option<DocSource>,
    pub(crate) details: Option<DocDetails>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocDetails {
    pub(crate) locator: Option<String>,
    pub(crate) expected: Option<String>,
    pub(crate) observed: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocStep {
    pub(crate) index: Option<f64>,
    kind: Option<String>,
    pub(crate) api: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) started_at: Option<String>,
    pub(crate) duration_ms: Option<f64>,
    pub(crate) source: Option<DocSource>,
    pub(crate) phase: Option<String>,
    pub(crate) explanation: Option<String>,
    pub(crate) error: Option<DocError>,
    pub(crate) events: Vec<DocEvent>,
    pub(crate) screen: Option<DocScreen>,
    pub(crate) artifacts: Vec<String>,
    metrics: Option<DocMetrics>,
    model: Option<DocModel>,
}

/// What a step did (`engine`), what it polled (`poll`), where the app went (`navigation`).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocEvent {
    pub(crate) kind: Option<String>,
    pub(crate) started_at: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) duration_ms: Option<f64>,
    pub(crate) detail: Option<String>,
}

/// How the screen a step last saw differs from the step before's.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocScreen {
    pub(crate) location: Option<String>,
    pub(crate) changes: Vec<String>,
    pub(crate) more: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocLogLine {
    pub(crate) level: Option<String>,
    pub(crate) text: Option<String>,
    pub(crate) at: Option<String>,
    pub(crate) step: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocFailure {
    pub(crate) url: Option<String>,
    pub(crate) nodes: Option<f64>,
    pub(crate) screen: Option<String>,
    pub(crate) screenshot: Option<String>,
    pub(crate) candidates: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DocArtifact {
    pub(crate) id: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) path: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) started_at: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocMetrics {
    model_calls: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DocModel {
    model: Option<String>,
    calls: Option<f64>,
    input_tokens: Option<f64>,
    output_tokens: Option<f64>,
    cache_read_tokens: Option<f64>,
    cache_write_tokens: Option<f64>,
    estimated_cost_usd: Option<f64>,
}

/// One attempt of a test, wherever the report keeps it: on the result, or, for a member of a
/// serial group, on the group's attempts.
pub(crate) struct AttemptView<'a> {
    pub(crate) index: i64,
    pub(crate) status: &'a str,
    pub(crate) started_at: Option<&'a str>,
    pub(crate) duration_ms: i64,
    /// A retry that was interrupted or never reached this test; it is not the verdict.
    cut: bool,
    pub(crate) error: Option<&'a DocError>,
    /// What else failed: the test's own, then (for a serial member) its group's.
    pub(crate) secondary_errors: Vec<&'a DocError>,
    pub(crate) steps: &'a [DocStep],
    pub(crate) app_log: &'a [DocLogLine],
    pub(crate) failure: Option<&'a DocFailure>,
    /// A serial member shares the artifacts of its group's attempt: the group records as one unit.
    pub(crate) artifacts: &'a [DocArtifact],
    pub(crate) environment: Option<&'a Value>,
}

pub(crate) fn whole(number: Option<f64>) -> i64 {
    number.filter(|number| number.is_finite()).map(|number| number.round() as i64).unwrap_or(0)
}

fn attempt_views<'a>(result: &'a DocResult, groups: &HashMap<&str, &'a DocGroup>) -> Vec<AttemptView<'a>> {
    let Some(group_id) = result.serial_group_id.as_deref() else {
        return result
            .attempts
            .iter()
            .enumerate()
            .map(|(position, attempt)| AttemptView {
                index: attempt.index.map(|index| whole(Some(index))).unwrap_or(position as i64),
                status: attempt.status.as_deref().unwrap_or(""),
                started_at: attempt.started_at.as_deref(),
                duration_ms: whole(attempt.duration_ms),
                cut: false,
                error: attempt.error.as_ref(),
                secondary_errors: attempt.secondary_errors.iter().collect(),
                steps: &attempt.steps,
                app_log: &attempt.app_log,
                failure: attempt.failure.as_ref(),
                artifacts: &attempt.artifacts,
                environment: attempt.environment.as_ref(),
            })
            .collect();
    };
    let Some(group) = groups.get(group_id) else { return Vec::new() };

    group
        .attempts
        .iter()
        .enumerate()
        .map(|(position, attempt)| {
            let member = attempt.members.iter().find(|member| member.test_id.is_some() && member.test_id == result.test_id);

            AttemptView {
                index: attempt.index.map(|index| whole(Some(index))).unwrap_or(position as i64),
                status: member.and_then(|member| member.status.as_deref()).or(attempt.status.as_deref()).unwrap_or(""),
                started_at: member.and_then(|member| member.started_at.as_deref()).or(attempt.started_at.as_deref()),
                duration_ms: whole(member.and_then(|member| member.duration_ms)),
                cut: attempt.cut_retry.unwrap_or(false),
                error: member.and_then(|member| member.error.as_ref()).or(attempt.error.as_ref()),
                secondary_errors: member
                    .into_iter()
                    .flat_map(|member| member.secondary_errors.iter())
                    .chain(attempt.secondary_errors.iter())
                    .collect(),
                steps: member.map(|member| member.steps.as_slice()).unwrap_or(&[]),
                app_log: member.map(|member| member.app_log.as_slice()).unwrap_or(&[]),
                failure: member.and_then(|member| member.failure.as_ref()),
                artifacts: &attempt.artifacts,
                environment: attempt.environment.as_ref(),
            }
        })
        .collect()
}

/// Whether an attempt ended the way the result did; a failure and a timeout are one verdict.
fn reached_verdict(result: &str, attempt: &str) -> bool {
    if matches!(result, "failed" | "timed-out") {
        matches!(attempt, "failed" | "timed-out")
    } else {
        attempt == result
    }
}

fn error_text(error: &DocError) -> Option<String> {
    let mut text = error.message.as_deref().map(str::trim).unwrap_or("").to_string();

    if let Some(details) = &error.details {
        for (label, value) in [("locator", &details.locator), ("expected", &details.expected), ("observed", &details.observed)] {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty() && !text.contains(*value)) {
                text.push_str(&format!("\n{label}: {value}"));
            }
        }
    }

    if text.is_empty() {
        text = error.code.clone().unwrap_or_default();
    }

    clean(Some(&text), MAX_MESSAGE_CHARS)
}

fn run_error_text(error: &DocError) -> String {
    let code = error.code.as_deref().unwrap_or("ERROR");
    let phase = error.phase.as_deref().map(|phase| format!(" ({phase})")).unwrap_or_default();

    cut(&format!("{code}{phase}: {}", error.message.as_deref().unwrap_or("").trim()), MAX_MESSAGE_CHARS)
}

/// Every string inside an `annotations` value, whatever its shape.
fn annotation_texts(value: &Value, texts: &mut Vec<String>) {
    match value {
        Value::String(text) => texts.push(cut(text, MAX_TITLE_CHARS)),
        Value::Array(items) => items.iter().for_each(|item| annotation_texts(item, texts)),
        Value::Object(fields) => fields.values().for_each(|field| annotation_texts(field, texts)),
        _ => {}
    }
}

struct Variants {
    many_targets: bool,
}

fn variant(result: &DocResult, variants: &Variants) -> String {
    let mut parts = Vec::new();

    if variants.many_targets {
        if let Some(target) = result.target_id.as_deref().filter(|target| !target.is_empty()) {
            parts.push(target.to_string());
        }
    }

    if let Some(agent) = result.agent.as_deref().filter(|agent| !agent.is_empty() && *agent != "default") {
        parts.push(agent.to_string());
    }

    let repeat = whole(result.repeat);

    if repeat > 0 {
        parts.push(format!("repeat #{repeat}"));
    }

    parts.join(" · ")
}

/// One result of the report; none for a test the run's selection or a test filter left out,
/// which says nothing new about the test.
fn read_result(result: &DocResult, groups: &HashMap<&str, &DocGroup>, variants: &Variants) -> Option<ParsedResult> {
    let skip_cause = result.skip.as_ref().and_then(|skip| skip.cause.as_deref());
    let raw_status = result.status.as_deref().unwrap_or("");

    if result.selected == Some(false) || (raw_status == "skipped" && skip_cause == Some("filtered")) {
        return None;
    }

    let title = result.title_path.iter().map(|part| part.trim()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(TITLE_SEPARATOR);
    let file = result.file.as_deref().map(str::trim).filter(|file| !file.is_empty())?;
    // An exploration's result is titled by the goal its runner was handed: the goal as typed, without
    // the hint about the file chooser (TEAM-88), before it is cut to `MAX_TITLE_CHARS`.
    let title = match file == EXPLORE_FILE {
        true => crate::file_chooser::goal_as_typed(&title).to_string(),
        false => title,
    };

    if title.is_empty() {
        return None;
    }

    let views = attempt_views(result, groups);
    let last = views.last();
    let verdict = views.iter().rev().find(|view| !view.cut && reached_verdict(raw_status, view.status)).or(last);
    let earlier_failure = views.iter().rev().skip(1).find(|view| view.status != "passed");
    let status = match raw_status {
        "passed" => E2eStatus::Passed,
        "flaky" => E2eStatus::Flaky,
        "failed" | "timed-out" => E2eStatus::Failed,
        _ => E2eStatus::Skipped,
    };
    // What a reader is told: the failure a flaky test hit before it passed, else the verdict's.
    let told = if status == E2eStatus::Flaky { earlier_failure.or(last) } else { verdict };
    let error = told.and_then(|view| view.error).filter(|_| status != E2eStatus::Passed);
    let message = match (status, error) {
        (E2eStatus::Skipped, _) if raw_status == "skipped" => clean(result.skip.as_ref().and_then(|skip| skip.reason.as_deref()), MAX_MESSAGE_CHARS),
        (E2eStatus::Skipped, error) => {
            let why = error.and_then(error_text).unwrap_or_else(|| "the run was stopped".to_string());

            Some(cut(&format!("{raw_status}: {why}"), MAX_MESSAGE_CHARS))
        }
        (_, Some(error)) => error_text(error),
        (E2eStatus::Failed, None) if raw_status == "timed-out" => Some("timed out".to_string()),
        _ => None,
    };
    let declared_line = result.source.as_ref().and_then(|source| source.line).map(|line| whole(Some(line))).filter(|line| *line > 0);
    let failed_line = error
        .and_then(|error| error.source.as_ref())
        .filter(|source| source.file.as_deref().is_none_or(|source_file| source_file == file))
        .and_then(|source| source.line)
        .map(|line| whole(Some(line)))
        .filter(|line| *line > 0);
    let steps = || views.iter().flat_map(|view| view.steps.iter());
    let costs: Vec<f64> =
        steps().filter_map(|step| step.model.as_ref()?.estimated_cost_usd).filter(|cost| cost.is_finite() && *cost >= 0.0).collect();
    let mut notes = Vec::new();

    if let Some(annotations) = &result.annotations {
        annotation_texts(annotations, &mut notes);
    }

    Some(ParsedResult {
        file: cut(file, MAX_FILE_CHARS),
        title: cut(&title, MAX_TITLE_CHARS),
        variant: variant(result, variants),
        tags: result.tags.iter().map(|tag| cut(tag.trim(), 100)).filter(|tag| !tag.is_empty()).collect(),
        declared_line,
        line: failed_line.or(declared_line),
        status,
        duration_ms: verdict.map(|view| view.duration_ms).unwrap_or(0),
        attempts: views.len() as i64,
        message,
        error_code: error.and_then(|error| clean(error.code.as_deref(), 100)),
        agent_steps: steps().filter(|step| step.kind.as_deref() == Some("agent")).count() as i64,
        model_calls: steps()
            .map(|step| whole(step.model.as_ref().and_then(|model| model.calls).or(step.metrics.as_ref().and_then(|metrics| metrics.model_calls))))
            .sum(),
        model_tokens: steps().filter_map(|step| step.model.as_ref()).map(|model| whole(model.input_tokens) + whole(model.output_tokens)).sum(),
        cost_usd: if costs.is_empty() { None } else { Some(costs.iter().sum()) },
        model_usage: ModelUsage::add_up(
            steps()
                .filter_map(|step| step.model.as_ref())
                .filter_map(|model| {
                    Some(ModelUsage {
                        model: clean(model.model.as_deref(), 200)?,
                        input_tokens: whole(model.input_tokens),
                        output_tokens: whole(model.output_tokens),
                        cache_read_tokens: whole(model.cache_read_tokens),
                        cache_write_tokens: whole(model.cache_write_tokens),
                    })
                })
                .collect::<Vec<_>>()
                .iter(),
        ),
        notes,
        issue_keys: Vec::new(),
        session: Some(session::build(result.id.as_deref(), &views)),
        setup: result.kind.as_deref() == Some("setup"),
    })
}

/// The framework's JSON report. Fields this module does not use are ignored, so a newer
/// report still reads; one without a `run` is refused.
pub fn parse_json(bytes: &[u8]) -> ApiResult<ParsedRun> {
    let document: Document =
        serde_json::from_slice(bytes).map_err(|error| ApiError::bad_request(format!("The report is not valid JSON: {error}")))?;
    let mut run = document.run.ok_or_else(|| {
        ApiError::bad_request("This is not an e2e report: it has no \"run\". Post the document the json reporter prints, or .e2e/report.json.")
    })?;

    // An exploration's goal as the person typed it, without the hint its runner was handed with it
    // (TEAM-88): what the explorations, their tests and their pull requests show.
    if let Some(Value::String(goal)) = run.explore.as_mut().and_then(|explore| explore.get_mut("goal")) {
        let typed = crate::file_chooser::goal_as_typed(goal).len();
        goal.truncate(typed);
    }

    if let Some(version) = document.schema_version.as_deref().filter(|version| !version.starts_with("report-")) {
        return Err(ApiError::bad_request(format!("Unknown report schema \"{version}\"; expected report-1")));
    }

    let groups: HashMap<&str, &DocGroup> = run.serial_groups.iter().filter_map(|group| Some((group.id.as_deref()?, group))).collect();
    let targets: HashSet<&str> =
        run.results.iter().filter(|result| result.selected != Some(false)).filter_map(|result| result.target_id.as_deref()).collect();
    let variants = Variants { many_targets: targets.len() > 1 };
    let mut results: Vec<ParsedResult> = run.results.par_iter().filter_map(|result| read_result(result, &groups, &variants)).collect();
    tell_apart(&mut results);

    let status = run.status.as_deref().and_then(E2eRunStatus::parse).unwrap_or_else(|| {
        if results.iter().any(|result| result.status == E2eStatus::Failed) {
            E2eRunStatus::Failed
        } else {
            E2eRunStatus::Passed
        }
    });
    let duration_ms = millis_between(run.started_at.as_deref(), run.finished_at.as_deref())
        .unwrap_or_else(|| results.iter().map(|result| result.duration_ms).sum());
    let runner = run.runner.as_ref().map(|runner| {
        let name = runner.name.as_deref().unwrap_or("e2e");

        match runner.version.as_deref() {
            Some(version) => format!("{name} {version}"),
            None => name.to_string(),
        }
    });

    Ok(ParsedRun {
        format: "json",
        external_id: clean(run.id.as_deref(), 200),
        status,
        started_at: run.started_at.as_deref().and_then(normalize_time),
        duration_ms,
        runner: runner.map(|runner| cut(&runner, 100)),
        branch: run.vcs.as_ref().and_then(|vcs| clean(vcs.branch.as_deref(), 200)),
        commit: run.vcs.as_ref().and_then(|vcs| clean(vcs.commit.as_deref(), 100)),
        error: run.errors.first().map(run_error_text),
        model_tokens: run.usage.as_ref().and_then(|usage| usage.model_tokens).map(|tokens| whole(Some(tokens))),
        cost_usd: run.usage.as_ref().and_then(|usage| usage.estimated_cost_usd).filter(|cost| cost.is_finite() && *cost >= 0.0),
        model_usage: ModelUsage::add_up(results.iter().flat_map(|result| &result.model_usage)),
        results,
        explore: run.explore.as_ref().and_then(kept_explore),
    })
}

/// The report's `run.explore` as a run keeps it: as it came, unless it is larger than
/// `MAX_EXPLORE_BYTES`; then without its steps, and without as many of its least severe findings
/// as it takes (its findings ordered as the report lists them, `finding_rank`), with
/// `"trimmed": {"steps": n, "findings": m}` saying how many of each it lost, so a reader can tell
/// a record that was cut from one with nothing more in it. None for anything but an object.
fn kept_explore(explore: &Value) -> Option<String> {
    let Value::Object(fields) = explore else { return None };
    let whole = serde_json::to_string(explore).ok()?;

    if whole.len() <= MAX_EXPLORE_BYTES {
        return Some(whole);
    }

    let mut fields = fields.clone();
    let steps = match fields.insert("steps".to_string(), Value::Array(Vec::new())) {
        Some(Value::Array(steps)) => steps.len(),
        _ => 0,
    };

    // One pass: the record without findings, then each finding with the comma before it, so a
    // record of millions of findings is not written out again for every finding it loses.
    let mut findings = match fields.get_mut("findings") {
        Some(Value::Array(findings)) => std::mem::take(findings),
        _ => Vec::new(),
    };
    // The framework keeps them in the order reported: a critical issue reported last is not the
    // one to lose. A stable sort, so findings that rank alike stay in the order reported.
    findings.sort_by_key(finding_rank);
    // Measured with the most the marker can say (every finding lost), so the record written, which
    // says how many were lost, is never longer than the one measured.
    fields.insert(TRIMMED.to_string(), serde_json::json!({ "steps": steps, "findings": findings.len() }));
    let mut size = serde_json::to_string(&fields).ok()?.len();
    let mut kept = 0;

    for finding in &findings {
        let next = size + serde_json::to_string(finding).ok()?.len() + usize::from(kept > 0);

        if next > MAX_EXPLORE_BYTES {
            break;
        }

        (size, kept) = (next, kept + 1);
    }

    if size > MAX_EXPLORE_BYTES {
        return None;
    }

    let lost = findings.len() - kept;
    findings.truncate(kept);

    if let Some(Value::Array(slot)) = fields.get_mut("findings") {
        *slot = findings;
    }

    fields.insert(TRIMMED.to_string(), serde_json::json!({ "steps": steps, "findings": lost }));

    serde_json::to_string(&fields).ok()
}

/// Where a finding of `run.explore` ranks, as the report lists them (`orderFindings` of the web
/// app): issues, then warnings, then anything else; the most severe first, a severity outside 1 to
/// 5 counting as none, as the web app reads it; then by `index`.
pub(crate) fn finding_rank(finding: &Value) -> (u8, std::cmp::Reverse<i64>, i64) {
    let kind = match finding.get("kind").and_then(Value::as_str) {
        Some("issue") => 0,
        Some("warning") => 1,
        _ => 2,
    };
    let severity = finding.get("severity").and_then(Value::as_i64).filter(|severity| (1..=5).contains(severity)).unwrap_or(0);

    (kind, std::cmp::Reverse(severity), finding.get("index").and_then(Value::as_i64).unwrap_or(0))
}

// ---------- JUnit XML ----------

struct JunitName {
    title: String,
    target: Option<String>,
    agent: Option<String>,
    repeat: Option<String>,
}

/// Takes apart a case name as the framework's `junit` reporter writes it:
/// `describe > test (repeat #2) [target] [agent]`, the last two parts optional.
fn split_junit_name(name: &str) -> JunitName {
    let mut rest = name.trim();
    let mut brackets: Vec<&str> = Vec::new();

    while brackets.len() < 2 && rest.ends_with(']') {
        let Some(open) = rest.rfind(" [") else { break };
        brackets.push(&rest[open + 2..rest.len() - 1]);
        rest = &rest[..open];
    }

    // Read from the end: the agent, when there is one, comes after the target.
    let (target, agent) = match brackets.as_slice() {
        [target] => (Some(target.to_string()), None),
        [agent, target] => (Some(target.to_string()), Some(agent.to_string())),
        _ => (None, None),
    };
    let mut repeat = None;

    if rest.ends_with(')') {
        if let Some(open) = rest.rfind(" (repeat #") {
            repeat = Some(rest[open + 2..rest.len() - 1].to_string());
            rest = &rest[..open];
        }
    }

    JunitName { title: rest.trim().to_string(), target, agent, repeat }
}

fn seconds_to_millis(text: Option<&str>) -> i64 {
    text.and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| (seconds * 1000.0).round() as i64)
        .unwrap_or(0)
}

fn element_text(node: roxmltree::Node) -> String {
    node.descendants().filter(|child| child.is_text()).filter_map(|child| child.text()).collect::<String>()
}

struct JunitCase {
    name: JunitName,
    file: String,
    line: Option<i64>,
    status: E2eStatus,
    duration_ms: i64,
    attempts: i64,
    message: Option<String>,
    error_code: Option<String>,
}

/// One `<testcase>`; none for a test a filter left out.
fn read_case(case: roxmltree::Node, suite_name: &str, framework: bool) -> Option<JunitCase> {
    let raw_name = case.attribute("name").unwrap_or("").trim();

    if raw_name.is_empty() {
        return None;
    }

    let name =
        if framework { split_junit_name(raw_name) } else { JunitName { title: raw_name.to_string(), target: None, agent: None, repeat: None } };
    let file = [case.attribute("file"), case.attribute("classname"), Some(suite_name)]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|text| !text.is_empty())
        .unwrap_or("unknown");
    let child = |tag: &str| case.children().find(|node| node.has_tag_name(tag));
    let output = child("system-out").map(element_text).unwrap_or_default();
    let mut attempts = 1;
    let (status, message, error_code) = if let Some(failure) = child("failure").or_else(|| child("error")) {
        let body = element_text(failure);
        let message = failure.attribute("message").map(str::trim).filter(|message| !message.is_empty()).map(String::from).unwrap_or(body);

        (E2eStatus::Failed, clean(Some(&message), MAX_MESSAGE_CHARS), clean(failure.attribute("type"), 100))
    } else if let Some(skipped) = child("skipped") {
        let message = skipped.attribute("message").map(String::from).unwrap_or_else(|| element_text(skipped));

        if message.trim_start().starts_with("left out by filter") {
            return None;
        }

        attempts = 0;
        (E2eStatus::Skipped, clean(Some(&message), MAX_MESSAGE_CHARS), None)
    } else if let Some(note) = output.lines().find_map(|line| line.trim().strip_prefix("flaky: ")) {
        // "flaky: 2 failed attempts before passing"
        let failed: i64 = note.split_whitespace().next().and_then(|count| count.parse().ok()).unwrap_or(1);
        attempts = failed + 1;

        (E2eStatus::Flaky, Some(format!("flaky: {note}")), None)
    } else {
        (E2eStatus::Passed, None, None)
    };

    Some(JunitCase {
        name,
        file: cut(file, MAX_FILE_CHARS),
        line: case.attribute("line").and_then(|line| line.trim().parse().ok()).filter(|line| *line > 0),
        status,
        duration_ms: seconds_to_millis(case.attribute("time")),
        attempts,
        message,
        error_code,
    })
}

/// JUnit XML: the file the framework's `junit` reporter writes, or any other JUnit file.
pub fn parse_junit(bytes: &[u8]) -> ApiResult<ParsedRun> {
    let text = std::str::from_utf8(bytes).map_err(|_| ApiError::bad_request("The JUnit file is not UTF-8 text"))?;
    let document = roxmltree::Document::parse(text.trim_start_matches('\u{feff}'))
        .map_err(|error| ApiError::bad_request(format!("The JUnit file is not valid XML: {error}")))?;
    let root = document.root_element();

    if !root.has_tag_name("testsuites") && !root.has_tag_name("testsuite") {
        return Err(ApiError::bad_request("This is not a JUnit file: its root is neither <testsuites> nor <testsuite>"));
    }

    // The framework names its root `e2e` and its cases `title [target]`; other files are read plainly.
    let framework = root.has_tag_name("testsuites") && root.attribute("name") == Some("e2e");
    let mut cases = Vec::new();
    let mut run_error = None;

    for suite in root.descendants().filter(|node| node.has_tag_name("testsuite")) {
        let suite_name = suite.attribute("name").unwrap_or("");

        for case in suite.children().filter(|node| node.has_tag_name("testcase")) {
            // A run-level error (the app never came up) is a case of the `run` suite, not a test.
            if framework && suite_name == "run" && case.attribute("classname") == Some("run") {
                if run_error.is_none() {
                    let error = case.children().find(|node| node.has_tag_name("error") || node.has_tag_name("failure"));
                    let message = error.and_then(|error| error.attribute("message")).unwrap_or("");

                    run_error = Some(cut(&format!("{}: {message}", case.attribute("name").unwrap_or("ERROR")), MAX_MESSAGE_CHARS));
                }

                continue;
            }

            cases.extend(read_case(case, suite_name, framework));
        }
    }

    let targets: HashSet<&str> = cases.iter().filter_map(|case| case.name.target.as_deref()).collect();
    let many_targets = targets.len() > 1;
    let mut results: Vec<ParsedResult> = cases
        .iter()
        .map(|case| {
            let mut parts = Vec::new();

            if many_targets {
                parts.extend(case.name.target.clone());
            }

            parts.extend(case.name.agent.clone());
            parts.extend(case.name.repeat.clone());

            ParsedResult {
                file: case.file.clone(),
                title: cut(&case.name.title, MAX_TITLE_CHARS),
                variant: parts.join(" · "),
                tags: Vec::new(),
                declared_line: case.line,
                line: case.line,
                status: case.status,
                duration_ms: case.duration_ms,
                attempts: case.attempts,
                message: case.message.clone(),
                error_code: case.error_code.clone(),
                agent_steps: 0,
                model_calls: 0,
                model_tokens: 0,
                cost_usd: None,
                model_usage: Vec::new(),
                notes: Vec::new(),
                issue_keys: Vec::new(),
                session: None,
                // JUnit says nothing of a setup: the framework names its file so.
                setup: is_setup_file(&case.file),
            }
        })
        .collect();
    tell_apart(&mut results);

    let failed = results.iter().any(|result| result.status == E2eStatus::Failed);
    let timestamp = root.attribute("timestamp").or_else(|| root.descendants().find_map(|node| node.attribute("timestamp")));

    Ok(ParsedRun {
        format: "junit",
        external_id: None,
        status: match (&run_error, failed) {
            (Some(_), _) => E2eRunStatus::Error,
            (None, true) => E2eRunStatus::Failed,
            (None, false) => E2eRunStatus::Passed,
        },
        started_at: timestamp.and_then(normalize_time),
        duration_ms: if root.attribute("time").is_some() {
            seconds_to_millis(root.attribute("time"))
        } else {
            results.iter().map(|result| result.duration_ms).sum()
        },
        runner: None,
        branch: None,
        commit: None,
        error: run_error,
        model_tokens: None,
        cost_usd: None,
        model_usage: Vec::new(),
        results,
        explore: None,
    })
}

/// Reads a posted report: XML when the content type says so or the body starts like XML, else JSON.
pub fn parse(bytes: &[u8], content_type: Option<&str>) -> ApiResult<ParsedRun> {
    let declared_xml = content_type.is_some_and(|content_type| {
        let media = content_type.split(';').next().unwrap_or("").trim().to_lowercase();

        media == "application/xml" || media == "text/xml" || media.ends_with("+xml")
    });
    let looks_like_xml = bytes.iter().find(|byte| !byte.is_ascii_whitespace() && ![0xef, 0xbb, 0xbf].contains(*byte)) == Some(&b'<');

    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(ApiError::bad_request("The request has no body; post the run report"));
    }

    if declared_xml || looks_like_xml {
        parse_junit(bytes)
    } else {
        parse_json(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/report-v1.valid.json");

    fn projects() -> HashSet<String> {
        ["WEB", "API"].into_iter().map(String::from).collect()
    }

    fn find<'a>(run: &'a ParsedRun, title: &str) -> &'a ParsedResult {
        run.results.iter().find(|result| result.title == title).unwrap_or_else(|| panic!("no result titled {title}"))
    }

    #[test]
    fn reads_the_frameworks_own_report_fixture() {
        let run = parse(FIXTURE, Some("application/json")).unwrap();

        assert_eq!(run.format, "json");
        assert_eq!(run.external_id.as_deref(), Some("018f0f5c-7b2a-7abc-8abc-0123456789ab"));
        assert_eq!(run.status, E2eRunStatus::Failed);
        assert_eq!(run.runner.as_deref().map(|runner| runner.starts_with("e2e ")), Some(true));
        // Four results in the file; the one a test filter left out is not this run's news.
        assert_eq!(run.results.len(), 3);

        let passed = find(&run, "opens app");
        assert_eq!((passed.status, passed.attempts, passed.duration_ms), (E2eStatus::Passed, 1, 1000));
        assert_eq!(passed.file, "tests/example.e2e.ts");
        assert_eq!(passed.tags, vec!["smoke"]);
        assert_eq!((passed.agent_steps, passed.model_calls), (2, 1));
        assert_eq!(passed.message, None);
        assert_eq!(passed.line, Some(3));

        let skipped = find(&run, "switches organizations");
        assert_eq!(skipped.status, E2eStatus::Skipped);
        assert_eq!(skipped.message.as_deref(), Some("the demo tenant has a single organization"));

        // A member of a serial group keeps its attempts on the group; the cut retry is not the verdict.
        let serial = find(&run, "checkout > retains serial verdict");
        assert_eq!((serial.status, serial.attempts, serial.duration_ms), (E2eStatus::Failed, 2, 1250));
    }

    fn report(results: Value) -> Vec<u8> {
        serde_json::json!({
            "schemaVersion": "report-1",
            "run": {
                "id": "run-1",
                "status": "failed",
                "startedAt": "2026-11-12T10:00:00+01:00",
                "finishedAt": "2026-11-12T10:02:30+01:00",
                "runner": { "name": "e2e", "version": "0.23.0" },
                "vcs": { "commit": "0123456789abcdef0123456789abcdef01234567", "branch": "main" },
                "usage": { "modelTokens": 1200, "estimatedCostUsd": 0.0125 },
                "serialGroups": [],
                "errors": [],
                "results": results,
            }
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn a_failure_tells_its_message_line_and_cost() {
        let bytes = report(serde_json::json!([{
            "testId": "tests/cart.e2e.ts::Cart::WEB-11 empty cart",
            "titlePath": ["Cart", "WEB-11 empty cart shows a message"],
            "file": "tests/cart.e2e.ts",
            "source": { "file": "tests/cart.e2e.ts", "line": 12, "column": 1 },
            "targetId": "chromium", "agent": "default", "repeat": 0, "tags": ["@web-4", "smoke"], "selected": true,
            "annotations": [{ "type": "issue", "description": "API-7" }],
            "status": "failed",
            "attempts": [
                { "index": 0, "status": "failed", "durationMs": 900, "steps": [], "error": { "code": "ASSERTION_FAILED", "message": "first try" } },
                { "index": 1, "status": "timed-out", "durationMs": 2100.4,
                  "error": { "category": "test", "code": "ASSERTION_FAILED", "message": "expect.toHaveText failed",
                             "details": { "locator": "getByRole(\"status\")", "expected": "text \"Koszyk jest pusty\"", "observed": "text \"500\"" },
                             "source": { "file": "tests/cart.e2e.ts", "line": 19, "column": 3 } },
                  "steps": [
                    { "kind": "agent", "metrics": { "modelCalls": 3, "actionSteps": 4 }, "model": { "calls": 3, "inputTokens": 900, "outputTokens": 100, "estimatedCostUsd": 0.01 } },
                    { "kind": "assertion" },
                    { "kind": "agent", "metrics": { "modelCalls": 1 }, "model": { "calls": 1, "inputTokens": 150, "outputTokens": 50, "estimatedCostUsd": 0.0025 } }
                  ] }
            ]
        }]));
        let mut run = parse_json(&bytes).unwrap();
        run.find_issue_keys(&projects());
        let result = &run.results[0];

        assert_eq!(run.started_at.as_deref(), Some("2026-11-12T09:00:00.000Z"));
        assert_eq!(run.duration_ms, 150_000);
        assert_eq!((run.branch.as_deref(), run.model_tokens, run.cost_usd), (Some("main"), Some(1200), Some(0.0125)));
        assert_eq!(result.title, "Cart > WEB-11 empty cart shows a message");
        assert_eq!(result.variant, "");
        assert_eq!((result.status, result.attempts, result.duration_ms), (E2eStatus::Failed, 2, 2100));
        assert_eq!(
            result.message.as_deref(),
            Some("expect.toHaveText failed\nlocator: getByRole(\"status\")\nexpected: text \"Koszyk jest pusty\"\nobserved: text \"500\"")
        );
        assert_eq!(result.error_code.as_deref(), Some("ASSERTION_FAILED"));
        assert_eq!((result.declared_line, result.line), (Some(12), Some(19)));
        assert_eq!((result.agent_steps, result.model_calls, result.model_tokens), (2, 4, 1200));
        assert!((result.cost_usd.unwrap() - 0.0125).abs() < 1e-9);
        // The title as written, a tag in any case, an annotation.
        assert_eq!(result.issue_keys, vec!["WEB-11", "WEB-4", "API-7"]);
    }

    #[test]
    fn a_flaky_test_tells_the_failure_it_hit_and_targets_are_told_apart() {
        let attempt = |status: &str, message: Option<&str>| serde_json::json!({ "status": status, "durationMs": 500, "steps": [], "error": message.map(|message| serde_json::json!({ "code": "LOCATOR_NOT_FOUND", "message": message })) });
        let result = |target: &str, status: &str, attempts: Value| serde_json::json!({ "titlePath": ["WEB-14 reset"], "file": "tests/a.e2e.ts", "targetId": target, "agent": "default", "status": status, "attempts": attempts });
        let bytes = report(serde_json::json!([
            result("chromium", "flaky", serde_json::json!([attempt("failed", Some("no button")), attempt("passed", None)])),
            result("firefox", "interrupted", serde_json::json!([attempt("interrupted", Some("SIGINT"))])),
            { "titlePath": ["not chosen"], "file": "tests/b.e2e.ts", "targetId": "chromium", "status": "skipped", "selected": false, "skip": { "cause": "filtered", "reason": "another file" }, "attempts": [] },
        ]));
        let run = parse_json(&bytes).unwrap();

        assert_eq!(run.results.len(), 2);
        assert_eq!((run.results[0].status, run.results[0].variant.as_str(), run.results[0].attempts), (E2eStatus::Flaky, "chromium", 2));
        assert_eq!(run.results[0].message.as_deref(), Some("no button"));
        assert_eq!((run.results[1].status, run.results[1].variant.as_str()), (E2eStatus::Skipped, "firefox"));
        assert_eq!(run.results[1].message.as_deref(), Some("interrupted: SIGINT"));
    }

    #[test]
    fn refuses_what_is_not_a_report() {
        assert_eq!(parse(b"  ", None).unwrap_err().status.as_u16(), 400);
        assert!(parse(b"{\"tests\": []}", None).unwrap_err().message.contains("no \"run\""));
        assert!(parse(b"{\"schemaVersion\": \"other\", \"run\": {}}", None).unwrap_err().message.contains("Unknown report schema"));
        assert!(parse(b"{ nope", None).unwrap_err().message.contains("not valid JSON"));
        assert!(parse(b"<html></html>", None).unwrap_err().message.contains("not a JUnit file"));
        assert!(parse(b"<testsuites><oops></testsuites>", Some("application/xml")).unwrap_err().message.contains("not valid XML"));
        // No DTD, so no entity expansion.
        assert!(parse(b"<!DOCTYPE x [<!ENTITY a \"aaaa\">]><testsuites>&a;</testsuites>", Some("text/xml")).is_err());
    }

    /// As `renderJunitReport` of the framework writes it.
    const JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="e2e" tests="6" failures="1" errors="1" skipped="2" time="12.500">
  <testsuite name="tests/koszyk.e2e.ts" tests="5" failures="1" errors="0" skipped="2" time="12.500">
    <testcase name="Koszyk &gt; WEB-4 klient dodaje produkt do koszyka [chromium]" classname="tests/koszyk.e2e.ts" time="3.250"/>
    <testcase name="Koszyk &gt; WEB-11 pusty koszyk pokazuje komunikat [chromium]" classname="tests/koszyk.e2e.ts" time="5.000">
      <failure message="expect.toHaveText failed" type="ASSERTION_FAILED">ASSERTION_FAILED (body): expect.toHaveText failed</failure>
      <system-out>[[ATTACHMENT|.e2e/results/x/failure.png]]</system-out>
    </testcase>
    <testcase name="Konto &gt; WEB-14 reset hasła (repeat #1) [chromium] [fast]" classname="tests/koszyk.e2e.ts" time="4.250">
      <system-out>flaky: 2 failed attempts before passing</system-out>
    </testcase>
    <testcase name="WEB-10 płatność BLIK [chromium]" classname="tests/koszyk.e2e.ts" time="0.000">
      <skipped message="BLIK w sandboxie jeszcze niedostępny"/>
    </testcase>
    <testcase name="poza wyborem [chromium]" classname="tests/koszyk.e2e.ts" time="0.000">
      <skipped message="left out by filter areas: the diff reaches none of its tags"/>
    </testcase>
  </testsuite>
  <testsuite name="run" tests="1" failures="0" errors="1" skipped="0" time="0.000">
    <testcase name="APP_UNREACHABLE (launch)" classname="run" time="0.000">
      <error message="http://localhost:3000 did not answer" type="APP_UNREACHABLE">infrastructure error APP_UNREACHABLE (launch): http://localhost:3000 did not answer</error>
    </testcase>
  </testsuite>
</testsuites>
"#;

    #[test]
    fn reads_the_frameworks_junit_file() {
        let mut run = parse(JUNIT.as_bytes(), Some("application/xml; charset=utf-8")).unwrap();
        run.find_issue_keys(&projects());

        assert_eq!((run.format, run.status, run.duration_ms), ("junit", E2eRunStatus::Error, 12_500));
        assert_eq!(run.error.as_deref(), Some("APP_UNREACHABLE (launch): http://localhost:3000 did not answer"));
        assert_eq!(run.results.len(), 4);

        let passed = find(&run, "Koszyk > WEB-4 klient dodaje produkt do koszyka");
        assert_eq!((passed.status, passed.duration_ms, passed.variant.as_str()), (E2eStatus::Passed, 3250, ""));
        assert_eq!(passed.issue_keys, vec!["WEB-4"]);

        let failed = find(&run, "Koszyk > WEB-11 pusty koszyk pokazuje komunikat");
        assert_eq!(
            (failed.status, failed.message.as_deref(), failed.error_code.as_deref()),
            (E2eStatus::Failed, Some("expect.toHaveText failed"), Some("ASSERTION_FAILED"))
        );

        let flaky = find(&run, "Konto > WEB-14 reset hasła");
        assert_eq!((flaky.status, flaky.attempts, flaky.variant.as_str()), (E2eStatus::Flaky, 3, "fast · repeat #1"));

        let skipped = find(&run, "WEB-10 płatność BLIK");
        assert_eq!((skipped.status, skipped.message.as_deref()), (E2eStatus::Skipped, Some("BLIK w sandboxie jeszcze niedostępny")));
    }

    #[test]
    fn reads_a_plain_junit_file_too() {
        let xml = r#"<testsuite name="pytest" timestamp="2026-11-12T08:00:00" time="1.5">
            <testcase classname="tests.test_cart" name="test_total [eur]" time="0.5" file="tests/test_cart.py" line="14"/>
            <testcase classname="tests.test_cart" name="test_total [eur]" time="1.0"><error type="ValueError">boom
  at line 3</error></testcase>
        </testsuite>"#;
        let run = parse(xml.as_bytes(), None).unwrap();

        assert_eq!((run.status, run.started_at.as_deref(), run.duration_ms), (E2eRunStatus::Failed, Some("2026-11-12T08:00:00.000Z"), 1500));
        assert_eq!(
            (run.results[0].title.as_str(), run.results[0].file.as_str(), run.results[0].line),
            ("test_total [eur]", "tests/test_cart.py", Some(14))
        );
        assert_eq!((run.results[1].file.as_str(), run.results[1].message.as_deref()), ("tests.test_cart", Some("boom\n  at line 3")));
    }

    #[test]
    fn the_same_test_twice_is_told_apart() {
        let xml = r#"<testsuite name="s"><testcase classname="a" name="t"/><testcase classname="a" name="t"/></testsuite>"#;
        let run = parse_junit(xml.as_bytes()).unwrap();

        assert_eq!(run.results.iter().map(|result| result.variant.as_str()).collect::<Vec<_>>(), vec!["", "#2"]);
    }

    #[test]
    fn an_exploration_keeps_its_record_and_names_no_issue_with_its_goal() {
        let explore = serde_json::json!({
            "goal": "Explore WEB-1 checkout like a first-time buyer",
            "budgets": { "maxSteps": 8, "timeoutMs": 600000 },
            "ended": "finished",
            "summary": "The cart total lags behind its quantities.",
            "steps": [{ "index": 1, "title": "Cart", "instruction": "Change quantities", "status": "passed", "startedAt": "2026-11-12T09:00:00Z", "durationMs": 1000 }],
            "findings": [{ "id": "f1", "index": 0, "kind": "issue", "severity": 4, "title": "Total does not update", "expected": "a new total", "actual": "the old total",
                           "reproduction": ["Open /cart", "Raise the quantity"], "reportedAt": "2026-11-12T09:00:01Z" }],
        });
        let mut document: Value = serde_json::from_slice(&report(serde_json::json!([
            { "id": "e", "titlePath": ["Explore WEB-1 checkout like a first-time buyer"], "file": "explore", "status": "failed", "attempts": [] },
            { "id": "t", "titlePath": ["WEB-1 opens the cart"], "file": "tests/cart.e2e.ts", "status": "passed", "attempts": [] },
        ])))
        .unwrap();
        document["run"]["explore"] = explore.clone();
        let mut run = parse_json(document.to_string().as_bytes()).unwrap();
        run.find_issue_keys(&HashSet::from(["WEB".to_string()]));

        assert_eq!(serde_json::from_str::<Value>(run.explore.as_deref().unwrap()).unwrap(), explore);
        assert_eq!(find(&run, "Explore WEB-1 checkout like a first-time buyer").issue_keys, Vec::<String>::new());
        assert_eq!(find(&run, "WEB-1 opens the cart").issue_keys, vec!["WEB-1"]);

        // A run that explored nothing keeps nothing, and its tests name their issues as always.
        let mut plain = parse_json(&report(serde_json::json!([{ "id": "e", "titlePath": ["WEB-1 checks"], "file": "explore", "status": "passed", "attempts": [] }]))).unwrap();
        plain.find_issue_keys(&HashSet::from(["WEB".to_string()]));
        assert_eq!((plain.explore.as_deref(), plain.results[0].issue_keys.clone()), (None, vec!["WEB-1".to_string()]));
    }

    /// TEAM-88: `e2e explore` echoes the goal its runner was handed, with the hint about the file
    /// chooser, as the record's goal and as the result's title; both are read as the person typed the
    /// goal, a long one too, whose title would otherwise be cut inside the hint.
    #[test]
    fn an_exploration_is_read_with_the_goal_as_typed_without_the_hint_its_runner_was_handed() {
        let typed = format!("Explore WEB-2 merging PDFs {}", "and splitting them ".repeat(24));
        let typed = typed.trim().to_string();
        let handed = crate::file_chooser::goal_for_runner(&typed);
        assert!(handed.len() > MAX_TITLE_CHARS && typed.len() < MAX_TITLE_CHARS, "the title would be cut inside the hint");

        let mut document: Value = serde_json::from_slice(&report(serde_json::json!([
            { "id": "e", "titlePath": [handed], "file": "explore", "status": "passed", "attempts": [] },
            { "id": "t", "titlePath": [handed], "file": "tests/odd.e2e.ts", "status": "passed", "attempts": [] },
        ])))
        .unwrap();
        document["run"]["explore"] = serde_json::json!({ "goal": handed, "steps": [], "findings": [] });
        let run = parse_json(document.to_string().as_bytes()).unwrap();
        let kept: Value = serde_json::from_str(run.explore.as_deref().unwrap()).unwrap();

        assert_eq!(kept["goal"], typed.as_str());
        assert_eq!(run.results[0].title, typed);
        // A test of a file of the suite keeps its title as written, cut as always.
        assert_eq!(run.results[1].title, cut(&handed, MAX_TITLE_CHARS));
        assert!(run.results[1].title.starts_with(&typed) && run.results[1].title.contains("If a control"), "{}", run.results[1].title);
    }

    #[test]
    fn a_record_of_an_exploration_too_large_to_keep_loses_its_steps_then_its_least_severe_findings() {
        let finding = |index: usize| serde_json::json!({ "index": index, "title": format!("finding {index}"), "actual": "y".repeat(400_000) });
        let small = serde_json::json!({ "goal": "g", "steps": [], "findings": [finding(0)] });
        assert_eq!(kept_explore(&small).map(|kept| kept.len()), Some(serde_json::to_string(&small).unwrap().len()));

        let long_steps = serde_json::json!({ "goal": "g", "steps": ["s".repeat(MAX_EXPLORE_BYTES)], "findings": [finding(0)] });
        let kept: Value = serde_json::from_str(&kept_explore(&long_steps).unwrap()).unwrap();
        assert_eq!((kept["steps"].clone(), kept["findings"].as_array().map(Vec::len)), (serde_json::json!([]), Some(1)));

        let many = serde_json::json!({ "goal": "g", "steps": [], "findings": (0..8).map(finding).collect::<Vec<_>>() });
        let kept = kept_explore(&many).unwrap();
        let findings: Vec<i64> = serde_json::from_str::<Value>(&kept).unwrap()["findings"].as_array().unwrap().iter().map(|f| f["index"].as_i64().unwrap()).collect();
        assert!(kept.len() <= MAX_EXPLORE_BYTES);
        assert_eq!(findings, vec![0, 1, 2, 3, 4]);
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap()["trimmed"], serde_json::json!({ "steps": 0, "findings": 3 }));

        assert_eq!(kept_explore(&serde_json::json!("not a record")), None);
    }

    #[test]
    fn a_record_cut_to_size_says_how_many_steps_and_findings_it_lost() {
        let read = |record: &Value| serde_json::from_str::<Value>(&kept_explore(record).unwrap()).unwrap();
        let step = |index: usize| serde_json::json!({ "index": index, "title": "t", "instruction": "i", "summary": "s".repeat(800_000) });
        let finding = |index: usize| serde_json::json!({ "index": index, "kind": "issue", "actual": "y".repeat(900_000) });

        // Kept whole: nothing was lost, and nothing says so.
        let small = serde_json::json!({ "goal": "g", "steps": [step(1)], "findings": [] });
        assert_eq!(read(&small).get(TRIMMED), None);

        // Steps that do not fit all go; every finding still fits.
        let long_steps = serde_json::json!({ "goal": "g", "steps": [step(1), step(2), step(3)], "findings": [{ "index": 0, "kind": "warning" }] });
        let kept = read(&long_steps);
        assert_eq!((kept["steps"].clone(), kept["findings"].as_array().map(Vec::len)), (serde_json::json!([]), Some(1)));
        assert_eq!(kept[TRIMMED], serde_json::json!({ "steps": 3, "findings": 0 }));

        // Then the last findings: two of three fit beside the steps' loss.
        let both = serde_json::json!({ "goal": "g", "steps": [step(1), step(2)], "findings": [finding(0), finding(1), finding(2)] });
        let kept = read(&both);
        assert_eq!(kept["findings"].as_array().map(Vec::len), Some(2));
        assert_eq!(kept[TRIMMED], serde_json::json!({ "steps": 2, "findings": 1 }));
        assert!(kept_explore(&both).unwrap().len() <= MAX_EXPLORE_BYTES);
    }

    #[test]
    fn a_record_cut_to_size_keeps_a_critical_issue_reported_last_and_loses_the_least_severe_findings() {
        let finding = |index: usize, kind: &str, severity: i64| serde_json::json!({ "index": index, "kind": kind, "severity": severity, "actual": "y".repeat(500_000) });
        // As the framework writes them: in the order reported, the critical issue last.
        let record = serde_json::json!({ "goal": "g", "steps": [], "findings": [
            finding(0, "warning", 1), finding(1, "warning", 3), finding(2, "issue", 2), finding(3, "warning", 2), finding(4, "issue", 4), finding(5, "issue", 5)
        ] });
        let kept: Value = serde_json::from_str(&kept_explore(&record).unwrap()).unwrap();
        let ranked: Vec<(String, i64)> =
            kept["findings"].as_array().unwrap().iter().map(|f| (f["kind"].as_str().unwrap().to_string(), f["severity"].as_i64().unwrap())).collect();

        assert_eq!(ranked, vec![("issue".to_string(), 5), ("issue".to_string(), 4), ("issue".to_string(), 2), ("warning".to_string(), 3)]);
        assert_eq!(kept[TRIMMED], serde_json::json!({ "steps": 0, "findings": 2 }));
    }

    #[test]
    fn a_severity_outside_one_to_five_ranks_as_none_as_the_web_app_lists_it() {
        let finding = |index: usize, severity: i64| serde_json::json!({ "index": index, "kind": "issue", "severity": severity, "actual": "y".repeat(500_000) });
        // A stray 9 would have ranked above the critical issues and kept its place; it ranks last of the issues.
        let record = serde_json::json!({ "goal": "g", "steps": [], "findings": [finding(0, 9), finding(1, 5), finding(2, 4), finding(3, 1), finding(4, 3)] });
        let kept: Value = serde_json::from_str(&kept_explore(&record).unwrap()).unwrap();
        let indexes: Vec<i64> = kept["findings"].as_array().unwrap().iter().map(|f| f["index"].as_i64().unwrap()).collect();

        assert_eq!(indexes, vec![1, 2, 4, 3]);
        assert_eq!(finding_rank(&serde_json::json!({ "kind": "issue", "severity": 0 })), finding_rank(&serde_json::json!({ "kind": "issue", "severity": -2 })));
    }

    #[test]
    fn an_exploration_started_signed_in_is_one_and_its_sign_in_names_no_issue() {
        let mut document: Value = serde_json::from_slice(&report(serde_json::json!([
            { "id": "s", "kind": "setup", "titlePath": ["sign in as WEB-2's office owner"], "file": "setup/owner.setup.e2e.ts", "status": "passed", "attempts": [] },
            { "id": "e", "kind": "test", "titlePath": ["Explore WEB-1"], "file": "explore", "status": "passed", "attempts": [] },
        ])))
        .unwrap();
        document["run"]["explore"] = serde_json::json!({ "goal": "Explore WEB-1", "steps": [], "findings": [] });
        let mut run = parse_json(document.to_string().as_bytes()).unwrap();
        run.find_issue_keys(&HashSet::from(["WEB".to_string()]));

        assert!(run.explores_only());
        assert_eq!(run.results.iter().map(|result| (result.file.as_str(), result.setup)).collect::<Vec<_>>(), vec![("setup/owner.setup.e2e.ts", true), ("explore", false)]);
        assert!(run.results.iter().all(|result| result.issue_keys.is_empty()));

        // A test of the suite beside it makes it a run of the suite, whose setup names its issues as any test does.
        document["run"]["results"].as_array_mut().unwrap().push(serde_json::json!({ "id": "t", "titlePath": ["WEB-3 cart"], "file": "tests/cart.e2e.ts", "status": "passed", "attempts": [] }));
        let mut suite = parse_json(document.to_string().as_bytes()).unwrap();
        suite.find_issue_keys(&HashSet::from(["WEB".to_string()]));
        assert!(!suite.explores_only());
        assert_eq!(find(&suite, "sign in as WEB-2's office owner").issue_keys, vec!["WEB-2"]);
    }

    #[test]
    fn a_setup_file_is_told_by_its_name_when_the_report_does_not_say() {
        assert!(is_setup_file("setup/owner.setup.e2e.ts"));
        assert!(is_setup_file("auth.setup.ts"));
        assert!(!is_setup_file("tests.setup.d/cart.e2e.ts"));
        assert!(!is_setup_file("tests/setup.e2e.ts"));
    }

    #[test]
    fn a_record_of_very_many_findings_is_cut_in_one_pass_to_the_most_it_can_keep() {
        // Written out again for every finding it loses, this record would take hours.
        let finding = |index: usize| serde_json::json!({ "i": index });
        let findings: Vec<Value> = (0..400_000).map(finding).collect();
        let kept = kept_explore(&serde_json::json!({ "goal": "g", "findings": findings })).unwrap();
        let indexes: Vec<i64> = serde_json::from_str::<Value>(&kept).unwrap()["findings"].as_array().unwrap().iter().map(|f| f["i"].as_i64().unwrap()).collect();

        assert!(kept.len() <= MAX_EXPLORE_BYTES);
        assert_eq!(indexes, (0..indexes.len() as i64).collect::<Vec<_>>(), "the first findings, in order");
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap()["trimmed"]["findings"], serde_json::json!(400_000 - indexes.len()));
        // One more would not fit.
        let next = serde_json::to_string(&finding(indexes.len())).unwrap().len() + 1;
        assert!(kept.len() + next > MAX_EXPLORE_BYTES);
    }
}
