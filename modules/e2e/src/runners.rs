//! The runners that take test jobs (`docs/runners.md`). A runner says it is there by asking
//! for a job; what it said then is kept, so that a job can be sent to one runner by name and
//! the list of runners can show who is connected and what they are carrying out.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use hub_app::access::{visible_projects, ProjectAccess};
use hub_app::db::{query_all, query_one};
use hub_app::services::runner_credentials::{self, GONE};
use hub_app::{ApiError, ApiResult, AuthUser, Tx};
use hub_core::runners::{Runner, RunnerActive, RunnerWork};
use hub_core::Id;
use rusqlite::{Connection, Row};

/// A runner is connected while it asked for work this recently.
const ONLINE_MINUTES: i64 = 2;

/// What a runner says about itself each time it asks for a job.
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub id: String,
    pub name: String,
    /// Project keys it works for; none: every project its person can edit.
    pub projects: Option<Vec<String>>,
    /// Somebody's computer with the person at it, or a service.
    pub interactive: bool,
    /// It takes only jobs sent to it by name.
    pub pinned_only: bool,
    /// The team's runner: it works on anyone's jobs with that person's own keys.
    pub shared: bool,
    pub version: String,
    /// The kinds of job it can do: "run", "list" since runners list a branch's tests,
    /// "explore" since they explore an app (TEAM-25), and "scenarios" since they verify the tests
    /// made from an exploration (TEAM-30), and "scenario-run" since they run a scenario composed in
    /// team-hub (TEAM-84); and what it does with them ("suites", "org-model", "own-suite",
    /// "scenario-files", "explore-brief", "explore-budgets", "explore-codex-login",
    /// "explore-claude-login", "scenarios-claude-login").
    pub kinds: Vec<String>,
    /// Until when its Codex (ChatGPT) sign-in is at its usage limit (TEAM-156), as `limited_until`
    /// reads what the claim said; none when it said nothing of a limit.
    pub codex_limited_until: Option<String>,
}

/// A runner that names no kinds is one from before jobs had kinds: it can only run the suite.
/// "suites" is not a kind of job but what a runner does with one: it finds the suites on the
/// commit itself, and runs the suite a job names (`docs/e2e-jobs.md` → "Finding the suites").
/// Nor is "org-model": an exploration's runner builds the organization's model it is handed, and
/// starts signed in as the job's session (TEAM-27, `docs/e2e-jobs.md` → "Exploring the app"). Nor
/// is "own-suite": a runner that finds no suite in the repository, or has no repository to check
/// out, explores and verifies in a suite of its own made from team-hub's scaffold (TEAM-24,
/// `docs/e2e-jobs.md` → "Without a suite in the repository"). Nor is "scenario-files": the runner of
/// a scenario's run downloads the test files its upload steps use (TEAM-89, `docs/e2e-jobs.md` →
/// "Test files"). Nor is "explore-brief": an exploration's runner hands the agent what earlier runs of
/// the project left, as instructions in the config it writes (TEAM-29, `docs/e2e-jobs.md` → "What the
/// next exploration starts with"). Nor is "explore-budgets": an exploration's runner passes the steps
/// and the time limit the job names to `e2e explore` (TEAM-133, `docs/e2e-jobs.md` → "Exploring the
/// app"). Nor is "explore-codex-login": a desktop app that holds its person's Codex (ChatGPT) sign-in
/// explores on it (TEAM-134, `docs/e2e-jobs.md` → "The model and its key"), and names it only while it
/// does. Nor is "explore-claude-login": a desktop app whose Claude Code login is its person's Claude
/// subscription explores on that (TEAM-157), and names it only while it is. Nor is
/// "scenarios-claude-login": such an app also verifies the tests made from an exploration on that
/// subscription (TEAM-163), and names it only while it is.
pub fn kinds_or_run(kinds: Option<Vec<String>>) -> Vec<String> {
    let kinds: Vec<String> = kinds
        .unwrap_or_default()
        .into_iter()
        .filter(|kind| {
            [
                "run", "list", "suites", "explore", "org-model", "scenarios", "own-suite", "scenario-run", "scenario-files", "explore-brief",
                "explore-budgets", "explore-codex-login", "explore-claude-login", "scenarios-claude-login",
            ]
            .contains(&kind.as_str())
        })
        .collect();

    match kinds.is_empty() {
        true => vec!["run".to_string()],
        false => kinds,
    }
}

struct Known {
    id: String,
    /// None for a runner that signs in with a credential of its own, which is nobody's.
    user_id: Option<Id>,
    name: String,
    projects: Option<Vec<String>>,
    interactive: bool,
    pinned_only: bool,
    shared: bool,
    version: String,
    last_seen_at: String,
    kinds: Vec<String>,
    codex_limited_until: Option<String>,
}

const COLUMNS: &str = "id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds, codex_limited_until";

fn map_known(row: &Row) -> rusqlite::Result<Known> {
    let projects: Option<String> = row.get(3)?;

    Ok(Known {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        projects: projects.and_then(|text| serde_json::from_str(&text).ok()),
        interactive: row.get(4)?,
        pinned_only: row.get(5)?,
        version: row.get(6)?,
        last_seen_at: row.get(7)?,
        shared: row.get(8)?,
        kinds: serde_json::from_str(&row.get::<_, String>(9)?).unwrap_or_default(),
        codex_limited_until: row.get(10)?,
    })
}

/// A time a runner says its sign-in is limited until (`codexLimitedUntil` of the claim), as it is kept:
/// RFC 3339 in UTC with milliseconds, so that times compare as text. One that cannot be read is none:
/// a runner is not refused work for a hint it gives.
pub fn limited_until(said: Option<&str>) -> Option<String> {
    let said = said.map(str::trim).filter(|said| !said.is_empty())?;

    DateTime::parse_from_rfc3339(said).ok().map(|at| iso(at.with_timezone(&Utc)))
}

/// Until when a runner's Codex sign-in is at its usage limit, while that is still ahead of `now`.
fn codex_limited(runner: &Known, now: DateTime<Utc>) -> Option<String> {
    runner.codex_limited_until.clone().filter(|until| *until > iso(now))
}

/// A runner working for this organization; another's answers like one never seen.
fn in_org(connection: &Connection, org_id: Id, id: &str) -> ApiResult<Option<Known>> {
    query_one(connection, &format!("SELECT {COLUMNS} FROM e2e_runner WHERE id = ?1 AND org_id = ?2"), (id, org_id), map_known)
}

fn works_for(projects: Option<&[String]>, key: &str) -> bool {
    projects.is_none_or(|projects| projects.iter().any(|project| project.eq_ignore_ascii_case(key)))
}

/// Notes that a runner is there, with what it now says about itself. An id belongs to the
/// organization the runner works for, and in it to the person whose token first used it. A
/// service an owner of that organization runs, or the instance's administrator, can be its
/// shared runner: what a test job hands it (the project's secrets, a token of the GitHub App for
/// the job's repository) is the organization's, which its owners hold anyway, and no person's own
/// key. Checked on every claim, so a runner stops being shared once its person stops owning. A runner
/// with a credential of its own, which an owner made, is always such a shared one.
pub fn seen(tx: &Tx, user: &AuthUser, presence: &Presence) -> ApiResult<()> {
    if presence.shared && (presence.interactive || !(user.is_owner() || user.is_operator())) {
        return Err(ApiError::forbidden("Only a runner of an owner of the organization, with nobody at it, can be shared"));
    }

    if user.runner.is_some() && !presence.shared {
        return Err(ApiError::forbidden("A runner that signs in with a credential of its own is a shared one"));
    }

    runner_credentials::check_runner_id(tx, user, &presence.id)?;

    if in_org(tx, user.org, &presence.id)?.is_some_and(|known| known.user_id != user.person()) {
        return Err(ApiError::conflict("That runner id belongs to somebody else's runner"));
    }

    tx.execute(
        "INSERT INTO e2e_runner (id, user_id, name, projects, interactive, pinned_only, version, last_seen_at, shared, kinds, org_id, codex_limited_until)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (org_id, id) DO UPDATE SET name = ?3, projects = ?4, interactive = ?5, pinned_only = ?6, version = ?7, last_seen_at = ?8, shared = ?9, kinds = ?10,
         codex_limited_until = ?12",
        rusqlite::params![
            presence.id,
            user.person(),
            presence.name,
            presence.projects.as_ref().map(serde_json::to_string).transpose()?,
            presence.interactive,
            presence.pinned_only,
            presence.version,
            &tx.now,
            presence.shared,
            serde_json::to_string(&presence.kinds)?,
            user.org,
            // Each claim says it anew: one that says nothing (the limit was lifted, or an older app) clears it.
            presence.codex_limited_until,
        ],
    )?;

    Ok(())
}

/// The name of the runner a job of this project may be sent to by `user`. A service takes
/// work from anyone who may start it; somebody's computer only from its owner.
/// Whether a runner finds suites itself, so it may list a branch's tests and run one suite.
pub fn finds_suites(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "suites")
}

/// Whether a runner lists tests the way this server keeps them: by suite.
pub fn lists_tests(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "list") && finds_suites(kinds)
}

/// Whether a runner explores an app toward a goal with `e2e explore` (`docs/e2e-jobs.md` →
/// "Exploring the app"). A runner from before explorations would take one for a run of the suite.
pub fn explores(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "explore")
}

/// Whether an exploring runner takes the organization's model with its key, and the session a
/// job names (TEAM-27). One from before drops both: it would run the suite's own model, signed out.
pub fn takes_org_model(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "org-model")
}

/// Whether an exploring runner hands its agent the brief of earlier runs that comes with the claim
/// (TEAM-29). One from before drops it: it still explores, without it, and the job keeps none.
pub fn takes_briefs(kinds: &[String]) -> bool {
    explores(kinds) && kinds.iter().any(|kind| kind == "explore-brief")
}

/// Whether the runner of `org_id` with this id takes the organization's model and a job's session.
pub fn runner_takes_org_model(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| takes_org_model(&runner.kinds)))
}

/// Whether an exploring runner passes the steps and the time limit an exploration names to `e2e
/// explore` (TEAM-133). One from before drops them: it would explore with e2e's defaults, 8 steps and
/// 10 minutes.
pub fn takes_explore_budgets(kinds: &[String]) -> bool {
    explores(kinds) && kinds.iter().any(|kind| kind == "explore-budgets")
}

/// Whether the runner of `org_id` with this id passes an exploration's steps and time limit on.
pub fn runner_takes_explore_budgets(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| takes_explore_budgets(&runner.kinds)))
}

/// Whether an exploring runner explores on its person's own Codex (ChatGPT) sign-in (TEAM-134): a
/// desktop app names "explore-codex-login" only while it holds one. A runner nobody sits at, or the
/// team's, never has one; that is checked apart (`codex_login_runner`), since only a person's own
/// computer may say so.
pub fn explores_on_codex_login(kinds: &[String]) -> bool {
    explores(kinds) && kinds.iter().any(|kind| kind == "explore-codex-login")
}

/// Why the runner of `org_id` with this id cannot take an exploration `user` asks for on their own
/// Codex (ChatGPT) sign-in, or none when it can (TEAM-134): only `user`'s own desktop app (somebody's
/// computer with the person at it, not shared), whose last claim said it holds a sign-in. The same
/// rule as an agent run on `codex-login` (`docs/runners.md`): nobody else's computer, service or
/// shared runner is ever handed one. One whose sign-in is at its usage limit (TEAM-156) names no
/// "explore-codex-login" until the limit resets, but still holds the sign-in: the job is taken, and
/// waits for it.
pub fn codex_login_runner(connection: &Connection, user: &AuthUser, runner_id: &str) -> ApiResult<Option<&'static str>> {
    let Some(runner) = in_org(connection, user.org, runner_id)? else { return Ok(Some(NOT_YOUR_DESKTOP)) };
    let signed_in = explores_on_codex_login(&runner.kinds) || (explores(&runner.kinds) && codex_limited(&runner, Utc::now()).is_some());

    Ok(match (runner.user_id == Some(user.id) && runner.interactive && !runner.shared, signed_in) {
        (false, _) => Some(NOT_YOUR_DESKTOP),
        (true, false) => Some(NOT_SIGNED_IN_TO_CODEX),
        (true, true) => None,
    })
}

/// Whether an exploring runner explores on its person's own Claude subscription (TEAM-157): a desktop
/// app names "explore-claude-login" only while its Claude Code login is a subscription, not an API
/// key. As for Codex, only a person's own computer may say so (`claude_login_runner`).
pub fn explores_on_claude_login(kinds: &[String]) -> bool {
    explores(kinds) && kinds.iter().any(|kind| kind == "explore-claude-login")
}

/// Why the runner of `org_id` with this id cannot take an exploration `user` asks for on their own
/// Claude subscription, or none when it can (TEAM-157): the rule of `codex_login_runner`, only
/// `user`'s own desktop app whose last claim named "explore-claude-login".
pub fn claude_login_runner(connection: &Connection, user: &AuthUser, runner_id: &str) -> ApiResult<Option<&'static str>> {
    let Some(runner) = in_org(connection, user.org, runner_id)? else { return Ok(Some(NOT_YOUR_DESKTOP_FOR_CLAUDE)) };

    Ok(match (runner.user_id == Some(user.id) && runner.interactive && !runner.shared, explores_on_claude_login(&runner.kinds)) {
        (false, _) => Some(NOT_YOUR_DESKTOP_FOR_CLAUDE),
        (true, false) => Some(NOT_SIGNED_IN_TO_CLAUDE),
        (true, true) => None,
    })
}

/// Whether a runner verifies the tests made from an exploration on its person's own Claude
/// subscription (TEAM-163): a desktop app names "scenarios-claude-login" beside "scenarios" only while
/// its Claude Code login is a subscription. An app from before names "explore-claude-login" alone, and
/// would verify such tests with no model at all, so that is not enough.
pub fn verifies_on_claude_login(kinds: &[String]) -> bool {
    verifies_scenarios(kinds) && kinds.iter().any(|kind| kind == "scenarios-claude-login")
}

/// Why the runner of `org_id` with this id cannot verify the tests made from an exploration that `user`
/// asks for on their own Claude subscription, or none when it can (TEAM-163): the rule of
/// `claude_login_runner`, only `user`'s own desktop app whose last claim named "scenarios-claude-login".
pub fn claude_login_verifier(connection: &Connection, user: &AuthUser, runner_id: &str) -> ApiResult<Option<&'static str>> {
    let Some(runner) = in_org(connection, user.org, runner_id)? else { return Ok(Some(NOT_YOUR_DESKTOP_TO_VERIFY)) };

    Ok(match (runner.user_id == Some(user.id) && runner.interactive && !runner.shared, verifies_on_claude_login(&runner.kinds)) {
        (false, _) => Some(NOT_YOUR_DESKTOP_TO_VERIFY),
        (true, false) => Some(NOT_SIGNED_IN_TO_CLAUDE_TO_VERIFY),
        (true, true) => None,
    })
}

/// Why an exploration on the requester's Codex sign-in cannot go to a runner: it is not their own
/// desktop app.
pub const NOT_YOUR_DESKTOP: &str =
    "An exploration on your Codex sign-in goes to your own desktop app: pick it under Where it is carried out, or use the organization's key";
/// ... or it is, but its last claim said it holds no sign-in (or it is from before TEAM-134, and
/// cannot explore on one).
pub const NOT_SIGNED_IN_TO_CODEX: &str = "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key";
/// Why an exploration on the requester's Claude subscription cannot go to a runner: it is not their
/// own desktop app.
pub const NOT_YOUR_DESKTOP_FOR_CLAUDE: &str =
    "An exploration on your Claude subscription goes to your own desktop app: pick it under Where it is carried out, or use the organization's key";
/// ... or it is, but its last claim said its Claude Code login is no subscription (signed out, an API
/// key, or an app from before TEAM-157).
pub const NOT_SIGNED_IN_TO_CLAUDE: &str =
    "Your desktop app does not see a Claude subscription: sign in to Claude Code with your Claude account on that computer (an older app: update it first), or use the organization's key";

/// Why the tests made from an exploration cannot be verified on the requester's Claude subscription by
/// a runner: it is not their own desktop app (TEAM-163).
pub const NOT_YOUR_DESKTOP_TO_VERIFY: &str =
    "Tests verified on your Claude subscription go to your own desktop app: pick it under Where they are verified, or use the organization's key";
/// ... or it is, but its last claim said its Claude Code login is no subscription, or it is from before
/// TEAM-163 and cannot verify on one.
pub const NOT_SIGNED_IN_TO_CLAUDE_TO_VERIFY: &str =
    "Your desktop app cannot verify tests on a Claude subscription: sign in to Claude Code with your Claude account on that computer and update the app to 0.7.8 or newer, or use the organization's key";

/// Whether a runner verifies the tests made from an exploration (TEAM-30, `docs/e2e-jobs.md` →
/// "Scenarios from an exploration"). A runner from before would take such a job for a run of the suite.
pub fn verifies_scenarios(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "scenarios")
}

/// Whether the runner of `org_id` with this id verifies the tests made from an exploration.
pub fn runner_verifies_scenarios(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| verifies_scenarios(&runner.kinds)))
}

/// Whether a runner makes a suite of its own where the repository has none, or where there is no
/// repository (TEAM-24). A runner from before would fail such a job for want of a suite.
pub fn makes_own_suite(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "own-suite")
}

/// Whether the runner of `org_id` with this id makes a suite of its own.
pub fn runner_makes_own_suite(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| makes_own_suite(&runner.kinds)))
}

/// Whether a runner runs a scenario composed in team-hub of the steps of the library (TEAM-84): it
/// names `scenario-run`, and `own-suite`, since such a run is always in team-hub's own suite (a
/// `scenario-run` job is handed only to a runner that names both, `jobs::next_for`).
pub fn runs_scenarios(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| kind == "scenario-run") && makes_own_suite(kinds)
}

/// Whether the runner of `org_id` with this id runs scenarios composed in team-hub.
pub fn runner_runs_scenarios(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| runs_scenarios(&runner.kinds)))
}

/// Whether a runner downloads the test files of a scenario's upload steps before it runs the scenario
/// (TEAM-89): it runs scenarios and names `scenario-files`. A runner from before would run the
/// scenario without them, and its upload steps would find nothing to upload.
pub fn takes_scenario_files(kinds: &[String]) -> bool {
    runs_scenarios(kinds) && kinds.iter().any(|kind| kind == "scenario-files")
}

/// Whether the runner of `org_id` with this id downloads the test files of a scenario's run.
pub fn runner_takes_scenario_files(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| takes_scenario_files(&runner.kinds)))
}

/// Whether the runner of `org_id` with this id explores.
pub fn runner_explores(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| explores(&runner.kinds)))
}

/// Whether the runner of `org_id` with this id finds suites itself.
pub fn runner_finds_suites(connection: &Connection, org_id: Id, runner_id: &str) -> ApiResult<bool> {
    Ok(in_org(connection, org_id, runner_id)?.is_some_and(|runner| finds_suites(&runner.kinds)))
}

pub fn pinnable(connection: &Connection, user: &AuthUser, project: &ProjectAccess, runner_id: &str) -> ApiResult<String> {
    let runner = in_org(connection, user.org, runner_id)?.ok_or_else(|| ApiError::bad_request("That runner has not connected to this server"))?;

    if runner.interactive && runner.user_id != Some(user.id) {
        return Err(ApiError::forbidden("That runner is somebody's computer; only its owner sends work to it by name"));
    }

    if query_one(connection, &format!("SELECT 1 FROM e2e_runner n WHERE n.id = ?1 AND n.org_id = ?2 AND {GONE}"), (runner_id, user.org), |_| Ok(()))?.is_some() {
        return Err(ApiError::bad_request("The credential of that runner was revoked, so it takes no more work: choose another runner"));
    }

    if !works_for(runner.projects.as_deref(), &project.key) {
        return Err(ApiError::bad_request("That runner does not work for this project"));
    }

    Ok(runner.name)
}

/// Whether a connected runner of the project's organization could list its tests now: one
/// that can list, works for the project, and takes work from anyone, or is the runner the job
/// would be sent to.
pub fn can_list(connection: &Connection, project: &ProjectAccess, on_runner: Option<&str>, now: DateTime<Utc>) -> ApiResult<bool> {
    let online_since = iso(now - Duration::minutes(ONLINE_MINUTES));
    let runners = query_all(
        connection,
        &format!("SELECT {COLUMNS} FROM e2e_runner n WHERE last_seen_at >= ?1 AND org_id = (SELECT org_id FROM project WHERE id = ?2) AND NOT {GONE}"),
        (&online_since, project.id),
        map_known,
    )?;
    let project_key = project.key.as_str();

    Ok(runners.iter().any(|runner| {
        let reachable = match on_runner {
            Some(id) => runner.id == id,
            None => !runner.pinned_only,
        };

        reachable && lists_tests(&runner.kinds) && works_for(runner.projects.as_deref(), project_key)
    }))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The runners of the viewer's organization as the list every module contributes to shows
/// them: the viewer's own, and other people's while they are connected, each with the jobs it
/// holds in projects the viewer may see.
pub fn known(connection: &Connection, viewer: &AuthUser, now: DateTime<Utc>) -> ApiResult<Vec<Runner>> {
    let online_since = iso(now - Duration::minutes(ONLINE_MINUTES));
    let (visible, params) = visible_projects(viewer, "j.project_id");
    let held: Vec<(String, RunnerActive)> = query_all(
        connection,
        &format!(
            "SELECT j.runner_id, p.key, j.git_ref, j.id FROM e2e_job j JOIN project p ON p.id = j.project_id
             WHERE j.state IN ('claimed', 'running') AND j.runner_id IS NOT NULL AND {visible} ORDER BY j.id"
        ),
        rusqlite::params_from_iter(params),
        |row| {
            let (key, git_ref, id): (String, String, Id) = (row.get(1)?, row.get(2)?, row.get(3)?);

            Ok((row.get(0)?, RunnerActive { title: format!("{key} · tests · {git_ref}"), href: crate::jobs::job_path(&key, id) }))
        },
    )?;
    let runners = query_all(
        connection,
        &format!("SELECT {COLUMNS} FROM e2e_runner n WHERE org_id = ?3 AND (user_id = ?1 OR last_seen_at >= ?2) AND NOT {GONE} ORDER BY name, id"),
        (viewer.id, &online_since, viewer.org),
        map_known,
    )?;

    Ok(runners
        .into_iter()
        .map(|runner| {
            let online = runner.last_seen_at >= online_since;
            // Only to those who may send it work on that sign-in: the runner's own person.
            let codex_limited_until = codex_limited(&runner, now).filter(|_| runner.user_id == Some(viewer.id));

            Runner {
                work: vec![RunnerWork {
                    module: "e2e".to_string(),
                    what: ["tests"]
                        .into_iter()
                        .chain(lists_tests(&runner.kinds).then_some("test lists"))
                        .chain(explores(&runner.kinds).then_some("explorations"))
                        .chain(makes_own_suite(&runner.kinds).then_some("own suites"))
                        .chain(runs_scenarios(&runner.kinds).then_some("scenario runs"))
                        .chain(takes_scenario_files(&runner.kinds).then_some("scenario files"))
                        .map(str::to_string)
                        .collect(),
                    projects: runner.projects,
                    pinned_only: runner.pinned_only,
                    online,
                    last_seen_at: runner.last_seen_at.clone(),
                    active: held.iter().filter(|(runner_id, _)| *runner_id == runner.id).map(|(_, active)| active.clone()).collect(),
                    // What it explores on besides the organization's model: the person's own Claude
                    // subscription, while its claims name it (TEAM-157); and what it verifies the tests
                    // made from an exploration on (TEAM-163).
                    engines: explores_on_claude_login(&runner.kinds)
                        .then(|| "claude-login".to_string())
                        .into_iter()
                        .chain(verifies_on_claude_login(&runner.kinds).then(|| "scenarios-claude-login".to_string()))
                        .collect(),
                    codex_limited_until,
                }],
                id: runner.id,
                name: runner.name,
                user_id: runner.user_id,
                interactive: runner.interactive,
                shared: runner.shared,
                online,
                last_seen_at: runner.last_seen_at,
                version: Some(runner.version).filter(|version| !version.is_empty()),
            }
        })
        .collect())
}
