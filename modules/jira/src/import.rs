//! The import: a project's configuration first, then its issues page by page, then what
//! connects them (parents, links). It runs on its own thread as a job, can be run again at
//! any time, and only ever adds to or updates what it brought itself.
//!
//! Each page of issues is fetched on the job's thread (network), converted to Markdown on
//! the worker pool (computation) and written in one transaction.
//!
//! Files attached in Jira (TEAM-87) are downloaded on the job's thread too, before the write, and
//! become the issue's attachments here: at most `MAX_ATTACHMENT_BYTES` each, counted toward the
//! organization's storage quota like any file added here. A `jira_item` row (kind `attachment`)
//! remembers each, so it is brought once and never sent back to Jira. One that is larger, finds no
//! room, or cannot be downloaded stays in Jira: the report says why, and the description lists it
//! under `## Attachments in Jira` with a link on the site (never through Atlassian's API gateway,
//! which a browser cannot open). A file deleted in Jira later stays here; one deleted here is not
//! brought again.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use hub_app::access::ProjectAccess;
use hub_app::db::{now_iso, query_all, query_one};
use hub_app::services::account_deletion::{is_deleted, DELETED_NAME, THEIR_ORGS};
use hub_app::services::accounts;
use hub_app::services::history::FieldChange;
use hub_app::services::org_deletion;
use hub_app::services::orgs::members_of;
use hub_app::services::issues::{
    import_change, import_comment, import_issue, import_worklog, reindex_issue, store_attachment, ImportedIssue, MAX_ATTACHMENT_BYTES,
};
use hub_app::services::projects::{
    add_component, add_status, add_type, create_project, delete_status, delete_type, update_status, ComponentInput, NewProject, StatusInput,
    TypeInput,
};
use hub_app::services::sprints::{create_sprint, SprintInput};
use hub_app::services::storage;
use hub_app::services::users::create_switched_off;
use hub_app::services::versions::{create_version, VersionInput};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::keys::{is_project_key, parse_issue_key};
use hub_core::text::{slugify, truncate};
use hub_core::{Id, LinkType, ProjectRole, StatusCategory, TypeLevel, User, DEFAULT_PRIORITY};
use rayon::prelude::*;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::client::{self, file_name, Client, SearchCursor, NOT_ANSWERED, OUT_OF_TIME, PAGE_SIZE};
use crate::csv::Parsed;
use crate::jobs;
use crate::link;
use crate::mapping::{self, clean_name, default_priority, default_type, fold, guess_category, type_icon, Structure};
use crate::remote::{self, Fields, Missing, RemoteAttachment, RemoteHistory, RemoteIssue, RemoteSprint, RemoteType, RemoteUser, RemoteVersion};
use crate::structure::{self, Kind, Remote};
use crate::synced::{merge, note_conflict, note_conflicts, same_text, snapshot, split_files, Snapshot, Synced, FILES_HEADING};
use crate::types::{JiraImportMode, JiraJobState, JiraJobStep, JiraMapping, JiraNote, JiraReport, JiraUserMapping};
use crate::write_back;

pub(crate) const LABEL: &str = "Jira";

/// An issue was written as Jira has it. For the open pages only: the activity feed leaves it out.
const ISSUE_READ_EVENT: &str = "jira.issue";
const MAX_SUMMARY: usize = 255;
/// Lists in a report stop here; the counters keep counting.
const MAX_NOTES: usize = 500;
/// How many issues that did not come through whole an import reads again on their own. The one
/// that waited longest since an import last tried it comes first; the rest wait for the next one.
const MAX_REREADS: usize = 500;
/// After how many imports in a row Jira answered that it no longer has an issue, it is given up.
const GIVEN_UP: i64 = 3;
/// How many bytes of Jira's files an import holds at once, give or take one file: a page whose files
/// take more is written in parts, and so are the files of one issue that take more.
const FILE_BYTES_AT_ONCE: usize = 64 * 1024 * 1024;
/// Why a file did not come when the import was cancelled while it was to be downloaded.
const CANCELLED: &str = "The import was cancelled";

thread_local! {
    /// How long a read nobody started (`NO_JOB`: a periodic or webhook read, or the read after a
    /// change sent to Jira) may spend downloading Jira's files, all of them together. It holds up
    /// the reads of every other organization meanwhile, and nobody can cancel it. What does not
    /// come by then comes with a later read (`Fetched::PutOff`). Only the downloads count.
    static UNATTENDED_FILE_TIME: Cell<Duration> = const { Cell::new(Duration::from_secs(120)) };
}

/// Sets `UNATTENDED_FILE_TIME` for the reads run on this thread from now on. For tests.
#[doc(hidden)]
pub fn set_unattended_file_time(time: Duration) {
    UNATTENDED_FILE_TIME.with(|cell| cell.set(time));
}
/// Where Atlassian's API gateway serves a Jira site: `…/ex/jira/{cloud id}/rest/…`. A browser
/// cannot open it, so no link points there.
const ATLASSIAN_GATEWAY: &str = "https://api.atlassian.com/ex/jira/";

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub into_existing: bool,
    pub overwrite_local: bool,
    pub full: bool,
}

pub struct Request {
    pub job_id: Id,
    pub admin: AuthUser,
    pub project_key: String,
    pub options: Options,
    pub mapping: Option<JiraMapping>,
}

pub enum Source {
    /// Jira's REST API, with the stored address and token.
    Api,
    /// An uploaded CSV export, already read.
    Csv(Box<Parsed>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Done,
    Cancelled,
}

/// What is remembered about a project that was imported before.
#[derive(Debug, Clone, Default)]
pub struct Stored {
    /// The newest `updated` Jira reported, as Jira wrote it.
    pub cursor: Option<String>,
    pub mapping: Option<JiraMapping>,
}

/// What is remembered about the organization's project with this key.
pub fn stored(connection: &Connection, org_id: Id, project_key: &str) -> ApiResult<Option<Stored>> {
    query_one(
        connection,
        "SELECT j.cursor, j.mapping FROM jira_project j JOIN project p ON p.id = j.project_id WHERE p.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
        (project_key, org_id),
        |row| {
            let mapping: String = row.get(1)?;

            Ok(Stored { cursor: row.get(0)?, mapping: serde_json::from_str(&mapping).ok() })
        },
    )
}

/// The people of an organization, deactivated ones among them, with their e-mail addresses: the
/// people Jira's people may be matched to.
pub fn members(connection: &Connection, org_id: Id) -> ApiResult<Vec<(Id, String)>> {
    query_all(
        connection,
        "SELECT u.id, u.email FROM user u JOIN org_member m ON m.user_id = u.id WHERE m.org_id = ?1 ORDER BY u.id",
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// Who a person of Jira was matched to, or created as, by an earlier import of the organization,
/// if they are still one of its members. Before organizations had their own Jira people, an
/// import could link an account to somebody of another organization; such a link is not trusted.
pub fn known_person(connection: &Connection, org_id: Id, account: &str) -> ApiResult<Option<Id>> {
    query_one(
        connection,
        &format!("SELECT user_id FROM jira_user WHERE org_id = ? AND account = ? AND {}", members_of("user_id")),
        (org_id, account, org_id),
        |row| row.get(0),
    )
}

/// A former member of `org_id` (`org_former_member`) behind a person of Jira: whom an earlier
/// import matched the account to, or the one with their address.
fn former_person(connection: &Connection, org_id: Id, account: &str, email: Option<&str>) -> ApiResult<Option<Id>> {
    let email = email.map(str::trim).filter(|email| !email.is_empty()).unwrap_or_default();

    query_one(
        connection,
        "SELECT f.user_id FROM org_former_member f JOIN user u ON u.id = f.user_id
         WHERE f.org_id = ?1 AND f.user_id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)
           AND (f.user_id IN (SELECT user_id FROM jira_user WHERE org_id = ?1 AND account = ?2) OR u.email = ?3)
         ORDER BY f.user_id IN (SELECT user_id FROM jira_user WHERE org_id = ?1 AND account = ?2) DESC LIMIT 1",
        (org_id, account, email),
        |row| row.get(0),
    )
}

/// The name of a person of Jira to write down here: Jira's own (`name`), unless they are `user_id`,
/// whose account here was deleted.
fn shown_name(connection: &Connection, user_id: Option<Id>, name: String) -> ApiResult<String> {
    match user_id {
        Some(user_id) if is_deleted(connection, user_id)? => Ok(DELETED_NAME.to_string()),
        _ => Ok(name),
    }
}

fn name_deleted(user: &mut JiraUserMapping) {
    user.name = DELETED_NAME.to_string();
    user.email = None;
}

/// `mapping` to write down for a project of `org_id`: without the name and address Jira gives for
/// somebody whose account here was deleted.
fn without_deleted(connection: &Connection, org_id: Id, mapping: &JiraMapping) -> ApiResult<JiraMapping> {
    let deleted: Vec<String> = query_all(
        connection,
        "SELECT j.account FROM jira_user j JOIN user u ON u.id = j.user_id WHERE j.org_id = ?1 AND u.deleted_at IS NOT NULL",
        [org_id],
        |row| row.get(0),
    )?;
    let mut mapping = mapping.clone();
    mapping.users.iter_mut().filter(|user| deleted.contains(&user.account)).for_each(name_deleted);

    Ok(mapping)
}

/// Forgets what imports wrote down of `person`, whose account is being deleted: the name and address
/// Jira gave for them, beside the account of Jira they were matched to, their name among those an
/// import made accounts for, and what is said of an issue assigned to them that Jira did not take
/// (`push`).
pub fn forget_name(tx: &Tx, person: &User) -> ApiResult<()> {
    tx.execute("UPDATE jira_user SET name = ?2 WHERE user_id = ?1", (person.id, DELETED_NAME))?;

    let mappings: Vec<(Id, String)> = query_all(
        tx,
        "SELECT j.project_id, j.mapping FROM jira_project j
         WHERE EXISTS (SELECT 1 FROM json_each(j.mapping, '$.users') u WHERE json_extract(u.value, '$.userId') = ?1)",
        [person.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    for (project_id, mapping) in mappings {
        let mut mapping: JiraMapping = serde_json::from_str(&mapping)?;
        mapping.users.iter_mut().filter(|user| user.user_id == Some(person.id)).for_each(name_deleted);
        tx.execute("UPDATE jira_project SET mapping = ?2 WHERE project_id = ?1", (project_id, serde_json::to_string(&mapping)?))?;
    }

    tx.execute(
        &format!(
            "UPDATE jira_job SET report = replace(report, json_quote(?2), json_quote(?3)) WHERE instr(report, json_quote(?2)) > 0 AND org_id IN ({THEIR_ORGS})"
        ),
        (person.id, &person.name, DELETED_NAME),
    )?;
    tx.execute(
        "UPDATE jira_problem SET reason = ?2 || substr(reason, instr(reason, ?3))
         WHERE subject = 'assignee' AND instr(reason, ?3) > 1 AND issue_id IN (SELECT id FROM issue WHERE assignee_id = ?1)",
        (person.id, DELETED_NAME, " has no account in Jira that is known here"),
    )?;

    Ok(())
}

/// Runs the job on a thread of its own: it blocks on the network and may take long.
pub fn spawn(app: &App, request: Request, source: Source) -> ApiResult<()> {
    spawn_then(app, request, source, None)
}

/// Like `spawn`; an import that is done then lets go of the project's tie to Jira, or switches
/// sending changes there on, as `then` says (`link.rs`), in the transaction that ends the job.
pub fn spawn_then(app: &App, request: Request, source: Source, then: Option<JiraImportMode>) -> ApiResult<()> {
    let app = app.clone();
    let job_id = request.job_id;

    std::thread::Builder::new()
        .name("jira-import".to_string())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                after_reads(&app, job_id)?;

                match source {
                    Source::Api => run_api(&app, &request, None),
                    Source::Csv(parsed) => run_csv(&app, &request, *parsed),
                }
            }));
            let (state, error) = match outcome {
                Ok(Ok(End::Done)) => (JiraJobState::Done, None),
                Ok(Ok(End::Cancelled)) => (JiraJobState::Cancelled, None),
                Ok(Err(error)) => (JiraJobState::Failed, Some(error.message)),
                Err(_) => (JiraJobState::Failed, Some("The import stopped unexpectedly; what it had imported is kept".to_string())),
            };
            let (state, error) = match then.filter(|_| state == JiraJobState::Done) {
                Some(mode) => match link::finish(&app, job_id, &request.admin, mode) {
                    Ok(()) => return,
                    Err(error) => (JiraJobState::Failed, Some(error.message)),
                },
                None => (state, error),
            };

            if let Err(error) = jobs::finish(&app, job_id, state, error.as_deref()) {
                tracing::error!(job = job_id, "could not record the end of a Jira import: {}", error.message);
            }
        })
        .map(|_| ())
        .map_err(|error| ApiError::internal(format!("could not start the import: {error}")))
}

/// Waits until the worker reads none of the projects that job `job_id` writes, the way it reads a
/// project whose changes do not go to Jira (`push::pull_only`, TEAM-57): two importers would write
/// the same project at once. The job is queued already, so no read of them starts after this.
/// Not in `run_api`, which that read goes through itself.
fn after_reads(app: &App, job_id: Id) -> ApiResult<()> {
    // The projects a read of which the job keeps from starting, as `pull_only` asks.
    let projects: Vec<Id> = app.read(|connection| {
        query_all(
            connection,
            "SELECT j.project_id FROM jira_job job JOIN jira_project j JOIN project p ON p.id = j.project_id
             WHERE job.id = ?1 AND p.org_id = job.org_id
               AND (j.project_id = job.project_id OR job.project_id IS NULL AND j.remote_key = job.project_key COLLATE NOCASE)",
            [job_id],
            |row| row.get(0),
        )
    })?;

    for project_id in projects {
        write_back::read_done(project_id);
    }

    Ok(())
}

fn announce(app: &App, request: &Request, step: JiraJobStep) -> ApiResult<()> {
    app.write(Actor::system(LABEL), |tx| jobs::progress(tx, request.job_id, step, None, 0, &JiraReport::default()))
}

/// How much further back than the mark an import reads, in minutes: Jira's search index does
/// not show every change at once (Atlassian says recent updates may not be visible yet).
const OVERLAP_MINUTES: i64 = 15;

/// How much further back still the window starts when Jira named no time zone that can be used:
/// the mark's own offset stands in for the zone, and the clocks may have changed since Jira
/// wrote the mark, so that Jira reads the date an hour from where it was meant.
const UNKNOWN_ZONE_MINUTES: i64 = 60;

/// The mark of a project's last import from Jira: where the next one goes on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    /// The instant of the newest change that was read.
    at: DateTime<Utc>,
    /// The offset Jira wrote that moment with.
    own: FixedOffset,
    /// The time zone of the account behind the token, when Jira named one that can be used.
    zone: Option<Tz>,
}

impl Mark {
    fn new(text: &str, zone: Option<Tz>) -> Option<Self> {
        Some(Self { at: remote::moment(text)?, own: remote::offset(text)?, zone })
    }
}

/// The query of an import: every issue of the project, or those changed from the quarter of an
/// hour before the mark on. One text, made before the first page: a relative date would be
/// worked out anew by Jira, from its own clock, for every page.
fn jql(project_key: &str, since: Option<&Mark>) -> String {
    match since {
        Some(mark) => format!("project = \"{project_key}\" AND updated >= \"{}\" ORDER BY key ASC", window_start(mark)),
        None => format!("project = \"{project_key}\" ORDER BY key ASC"),
    }
}

/// Where the window of an import starts, as Jira reads a date in a query: a local time, to the
/// minute, in the time zone of the account behind the token. Jira named none that can be used:
/// the offset it wrote the mark with stands in for it, and an hour more is read.
///
/// The mark is an instant, and so is the start: it is worked out as one, never on the clock
/// face. Across a change of the clocks those are not the same, and the local time worked out on
/// the face may not even exist.
///
/// In the hour the clocks go back a local time exists twice. Taken as the later of its two
/// instants, the start would be an hour later than meant, past the mark: what changed in
/// between would not be read. The last minute before that hour is asked for instead, and the
/// window is longer than a quarter of an hour.
fn window_start(mark: &Mark) -> String {
    let start = mark.at - chrono::Duration::minutes(OVERLAP_MINUTES);
    // A date in a query has no seconds: to the minute, rounded down.
    let start = start - chrono::Duration::nanoseconds(i64::from(start.timestamp_subsec_nanos()));
    let Some(zone) = mark.zone else {
        // Jira reads the date in the zone of the account all the same, which that offset only
        // comes near: written in summer and read in winter, it is an hour past where it was meant.
        let start = start - chrono::Duration::minutes(UNKNOWN_ZONE_MINUTES);

        return start.with_timezone(&mark.own).format("%Y-%m-%d %H:%M").to_string();
    };

    let mut start = start;

    // No hour exists twice for longer than this.
    for _ in 0..(4 * 60) {
        if !matches!(zone.from_local_datetime(&start.with_timezone(&zone).naive_local()), chrono::LocalResult::Ambiguous(..)) {
            break;
        }

        start -= chrono::Duration::minutes(1);
    }

    start.with_timezone(&zone).format("%Y-%m-%d %H:%M").to_string()
}

/// One issue of Jira's answer, as the import stores it. None when Jira sent it without what an
/// issue cannot do without.
pub(crate) fn read(client: &Client, value: &serde_json::Value, fields: &Fields) -> Option<RemoteIssue> {
    let mut issue = remote::issue(value, fields)?;

    // Server and Data Center put the whole changelog into a search result, however long: there
    // is nothing to ask for.
    issue.history_short &= client.cloud;

    Some(issue)
}

/// Fetches what a search result left out: Jira caps the comments, work logs and changelog
/// entries it embeds. A failure here is reported on the issue rather than stopping the import:
/// the issue is then stored as not fully imported, and read again by the next import.
pub(crate) fn complete(client: &Client, issue: &mut RemoteIssue) -> Vec<String> {
    let mut problems = Vec::new();
    let mut history = false;

    if issue.comments_short {
        match client.comments(&issue.key) {
            Ok(comments) => issue.comments = comments,
            Err(error) => problems.push(format!("only the first {} comments came through: {}", issue.comments.len(), error.message)),
        }
    }

    if issue.worklogs_short {
        match client.worklogs(&issue.key) {
            Ok(worklogs) => issue.worklogs = worklogs,
            Err(error) => problems.push(format!("only the first {} work logs came through: {}", issue.worklogs.len(), error.message)),
        }
    }

    if issue.history_short {
        match client.changelog(&issue.key) {
            Ok(entries) => issue.history = entries,
            Err(error) => {
                problems.push(format!("its history is incomplete: {}", error.message));
                history = true;
            }
        }
    }

    if !problems.is_empty() {
        issue.missing = Some(if history { Missing::History } else { Missing::Items });
    }

    problems
}

/// An import nobody asked for and nobody watches.
pub fn run_unattended(app: &App, request: &Request) -> ApiResult<()> {
    run_api(app, request, None).map(|_| ())
}

/// The same, through `client`, connected already: the caller checked the site it reaches, and the
/// whole import reads that site only (a client of an Atlassian connection stops once the
/// organization's connection reaches another site).
pub fn run_unattended_on(app: &App, request: &Request, client: &Client) -> ApiResult<()> {
    run_api(app, request, Some(client)).map(|_| ())
}

fn run_api(app: &App, request: &Request, connected: Option<&Client>) -> ApiResult<End> {
    let sending = app.read(|connection| {
        query_one(
            connection,
            "SELECT j.base_url FROM jira_project j JOIN project p ON p.id = j.project_id
             WHERE j.remote_key = ?1 COLLATE NOCASE AND j.write_back = 1 AND p.org_id = ?2",
            (&request.project_key, request.admin.org),
            |row| row.get::<_, String>(0),
        )
    })?;
    let _exclusive = sending.as_ref().map(|_| write_back::exclusive());

    announce(app, request, JiraJobStep::Connecting)?;

    let mut connecting = None;
    let client: &Client = match connected {
        Some(client) => client,
        None => {
            let mut client = client::connect(app, request.admin.org)?;

            client.detect()?;
            connecting.insert(client)
        }
    };

    // What goes to Jira goes only to the site the project came from.
    if let Some(came_from) = &sending {
        write_back::same_site(came_from, client.site())?;
    }

    // Nothing read after this may date the mark (see `Importer::mark`). The start of the run is
    // taken from Jira's clock, by which Jira dates its issues: this machine's may differ from it.
    let clock = Utc::now();

    announce(app, request, JiraJobStep::Structure)?;

    let structure = mapping::fetch(client, &request.project_key)?;
    let fields = client.fields()?;
    let known = app.read(|connection| stored(connection, request.admin.org, &structure.key))?.unwrap_or_default();
    let mut importer = Importer::prepare(app, request, &structure, known.mapping.as_ref(), fields.clone(), client.site(), true)?;

    importer.started = client.server_time;
    importer.account = client.account.clone();
    importer.api_base = client.base().to_string();
    importer.clock = clock;

    let mark = (!request.options.full).then(|| known.cursor.as_deref()).flatten().and_then(|cursor| Mark::new(cursor, client.time_zone));
    let query = jql(&structure.key, mark.as_ref());

    importer.total = client.count(&query);
    importer.save(app, JiraJobStep::Issues)?;

    let pages = (|| {
        let mut cursor = SearchCursor::default();

        while !cursor.done {
            if app.read(|connection| jobs::cancel_requested(connection, request.admin.org, request.job_id))? {
                return Ok(End::Cancelled);
            }

            let page = client.search(&query, &fields, &mut cursor)?;
            let mut issues = Vec::with_capacity(page.issues.len());

            importer.total = importer.total.or(page.total);

            for value in &page.issues {
                let key = value["key"].as_str().unwrap_or("?").to_string();

                importer.read.insert(key.clone());

                match read(client, value, &fields) {
                    Some(mut issue) => {
                        for problem in complete(client, &mut issue) {
                            importer.note(format!("{key}: {problem}"));
                        }

                        issues.push(issue);
                    }
                    // No issue came of it, but Jira may have said when it changed.
                    None => importer.fail(&key, "Jira sent it without a key or a creation date", value["fields"]["updated"].as_str()),
                }
            }

            importer.store_fetching(app, client, &issues)?;
        }

        if !importer.reread(app, request, client, &fields)? {
            return Ok(End::Cancelled);
        }

        Ok(End::Done)
    })();

    importer.close(app, pages)
}

fn run_csv(app: &App, request: &Request, parsed: Parsed) -> ApiResult<End> {
    announce(app, request, JiraJobStep::Structure)?;

    let known = app.read(|connection| stored(connection, request.admin.org, &parsed.structure.key))?.unwrap_or_default();
    // With an address configured the issues link back to Jira; without one they still import.
    let base_url = app.read(|connection| client::reach(connection, &app.config.secret_key, request.admin.org))?.site();
    let mut importer = Importer::prepare(app, request, &parsed.structure, known.mapping.as_ref(), Fields::default(), &base_url, false)?;

    parsed.problems.iter().take(50).for_each(|problem| importer.note(problem.clone()));
    importer.total = Some(parsed.issues.len() as i64);
    importer.save(app, JiraJobStep::Issues)?;

    let pages = (|| {
        for page in parsed.issues.chunks(PAGE_SIZE) {
            if app.read(|connection| jobs::cancel_requested(connection, request.admin.org, request.job_id))? {
                return Ok(End::Cancelled);
            }

            importer.store_page(app, page)?;
        }

        Ok(End::Done)
    })();

    importer.close(app, pages)
}

/// The Markdown of one issue's texts; made for a whole page of issues at once.
struct Converted {
    description: String,
    comments: Vec<String>,
    worklogs: Vec<String>,
}

impl Converted {
    fn of(issue: &RemoteIssue) -> Self {
        Self {
            description: issue.description.to_markdown(),
            comments: issue.comments.iter().map(|comment| comment.body.to_markdown()).collect(),
            worklogs: issue.worklogs.iter().map(|worklog| worklog.comment.to_markdown()).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct LocalStatus {
    id: Id,
    name: String,
    category: StatusCategory,
}

/// Ids looked up while importing. Dropped whenever an issue is rolled back, because what it
/// created on the way (a person, a sprint) is gone with it.
#[derive(Default)]
struct Cache {
    types: HashMap<String, (Id, TypeLevel)>,
    statuses: HashMap<String, LocalStatus>,
    users: HashMap<String, Option<Id>>,
    components: HashMap<String, Id>,
    versions: HashMap<String, Id>,
    sprints: HashMap<String, Option<(Id, String)>>,
}

/// One entry of an issue's history, ready to be written.
struct Step {
    /// Jira's changelog id; zero for a step the import worked out itself.
    history: i64,
    at: String,
    author: Option<RemoteUser>,
    field: &'static str,
    old: Option<String>,
    new: Option<String>,
    old_ref: Option<String>,
    new_ref: Option<String>,
}

impl Step {
    fn text(entry: &RemoteHistory, field: &'static str, old: Option<String>, new: Option<String>) -> Self {
        Self { history: entry.id, at: entry.created.clone(), author: entry.author.clone(), field, old, new, old_ref: None, new_ref: None }
    }

    fn reference(
        history: i64,
        at: &str,
        author: Option<RemoteUser>,
        field: &'static str,
        old: Option<(Id, String)>,
        new: Option<(Id, String)>,
    ) -> Self {
        Self {
            history,
            at: at.to_string(),
            author,
            field,
            old_ref: old.as_ref().map(|(id, _)| id.to_string()),
            new_ref: new.as_ref().map(|(id, _)| id.to_string()),
            old: old.map(|(_, name)| name),
            new: new.map(|(_, name)| name),
        }
    }
}

/// A move between sprints, by Jira's sprint ids: the changelog id (zero when the import worked
/// it out), when, who, from where and to where.
type SprintMove = (i64, String, Option<RemoteUser>, Option<String>, Option<String>);

/// An issue's past and what follows from it for its present.
struct Timeline {
    steps: Vec<Step>,
    sprint: Option<(Id, String)>,
    status_since: String,
    resolved_at: Option<String>,
}

/// An issue whose parent had not been imported yet when it was.
struct Deferred {
    id: Id,
    key: String,
    parent_key: String,
    updated: String,
}

enum Outcome {
    Created,
    Updated,
    Unchanged,
    /// Nothing of it is applied, and what waits for the next import waits on: Jira's answer is
    /// older than the version of the issue stored here, or all the issue lacks is a parent that
    /// is not here yet.
    Waits,
    /// Left as it is although Jira has something for it: it stays on the list of what the next
    /// import reads on its own.
    Skipped(&'static str),
}

/// What the next import from Jira is to do about an issue this one did not get through whole.
enum Left {
    /// Nothing: it is whole now, or was found whole.
    Nothing,
    /// Read it again on its own, for this reason.
    Again(String),
    /// Leave it as it was: this import learned nothing new of it.
    AsItWas,
}

/// What an issue has here beside its fields, for when its status stays as it is.
struct Kept {
    updated_at: String,
    status_since: String,
    resolved_at: Option<String>,
}

impl Kept {
    fn of(connection: &Connection, id: Id) -> ApiResult<Self> {
        Ok(connection.query_row("SELECT updated_at, status_since, resolved_at FROM issue WHERE id = ?1", [id], |row| {
            Ok(Self { updated_at: row.get(0)?, status_since: row.get(1)?, resolved_at: row.get(2)? })
        })?)
    }
}

/// How far the report had got, to take back what a rolled-back issue added to it.
struct Marks {
    users_created: usize,
    unmapped: usize,
    counters: [i64; 7],
    deferred: usize,
    incomplete: usize,
    links: usize,
}

/// What `jira_issue` says about an issue that was imported before.
struct Known {
    remote_updated: Option<String>,
    fingerprint: String,
    last_history: i64,
    history_through: String,
}

pub(crate) fn link_kind(type_name: &str) -> (LinkType, bool) {
    let name = fold(type_name);

    if name.contains("block") {
        (LinkType::Blocks, true)
    } else if name.contains("duplicat") {
        (LinkType::Duplicates, true)
    } else {
        (LinkType::Relates, name.contains("relate"))
    }
}

/// The sprint an issue is in according to Jira's list of all it has been in: the running
/// one, else a planned one, else the last completed one.
fn pick(sprints: &[RemoteSprint]) -> Option<&RemoteSprint> {
    let last = |state: &str| sprints.iter().rev().find(|sprint| sprint.state == state);

    last("active")
        .or_else(|| last("future"))
        .or_else(|| sprints.iter().filter(|sprint| sprint.state == "closed").max_by(|left, right| left.completed.cmp(&right.completed)))
}

/// The last id of a changelog's `from`/`to` for sprints, which lists every sprint so far.
fn last_id(ids: &Option<String>) -> Option<String> {
    ids.as_deref().and_then(|ids| ids.split(',').map(str::trim).rfind(|id| !id.is_empty())).map(String::from)
}

fn fits(level: TypeLevel, parent: TypeLevel) -> bool {
    match level {
        TypeLevel::Epic => false,
        TypeLevel::Standard => parent == TypeLevel::Epic,
        TypeLevel::Subtask => parent == TypeLevel::Standard,
    }
}

/// What became of a file Jira has that is not here yet, found out before the page is written.
enum Fetched {
    Bytes(Vec<u8>),
    /// Larger than a file an issue takes.
    TooLarge,
    /// More than the organization's storage quota leaves room for.
    NoRoom,
    /// Jira did not give it: why. Asked again only when Jira changes the issue.
    Failed(String),
    /// Jira did not answer, or the time for files ran out: why. The issue is read again on its own
    /// by the next import, which brings the file.
    PutOff(String),
    /// Not downloaded yet: the files held already took `FILE_BYTES_AT_ONCE`. It comes with a write
    /// of its own, after the issue's (`bring_waiting`).
    Later,
}

/// Where a link to a file Jira has opens for a person: on the site, `site`, when Jira named it
/// through the API at `api_base` or through Atlassian's gateway. None, an empty text, when it
/// would only open through the gateway and the site is not known.
pub fn site_link(url: &str, api_base: &str, site: &str) -> String {
    let site = site.trim_end_matches('/');
    let api_base = api_base.trim_end_matches('/');

    if !api_base.is_empty() && api_base != site {
        if let Some(rest) = url.strip_prefix(api_base).filter(|rest| rest.starts_with('/')) {
            return if site.is_empty() { String::new() } else { format!("{site}{rest}") };
        }
    }

    match url.strip_prefix(ATLASSIAN_GATEWAY) {
        Some(rest) => match rest.split_once('/') {
            Some((_, rest)) if !site.is_empty() && !rest.is_empty() => format!("{site}/{rest}"),
            _ => String::new(),
        },
        None => url.to_string(),
    }
}

/// The size Jira says a file has; 0 when it does not say.
fn declared(file: &RemoteAttachment) -> usize {
    file.size.and_then(|size| usize::try_from(size).ok()).unwrap_or(0)
}

fn file_size(bytes: i64) -> String {
    match bytes {
        ..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", (bytes + 512) / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// A sprint as a row has it: what the import writes to one for Jira's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SprintValues {
    pub(crate) name: String,
    pub(crate) goal: String,
    pub(crate) state: String,
    pub(crate) start: Option<String>,
    pub(crate) end: Option<String>,
    pub(crate) completed: Option<String>,
}

impl SprintValues {
    /// Jira's sprint as it is written here. Anything that is not `active` or `closed` is planned.
    pub(crate) fn of(sprint: &RemoteSprint) -> Self {
        let name = sprint.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let day = |instant: &Option<String>| instant.as_deref().and_then(remote::day);
        let state = match sprint.state.as_str() {
            "active" | "closed" => sprint.state.as_str(),
            _ => "future",
        };

        Self {
            name: if name.is_empty() { format!("Sprint {}", sprint.id) } else { name },
            goal: sprint.goal.trim().to_string(),
            state: state.to_string(),
            start: day(&sprint.start),
            end: day(&sprint.end),
            completed: if state == "closed" { sprint.completed.clone().or(sprint.end.clone()) } else { None },
        }
    }

    /// A row of the sprint table.
    pub(crate) fn of_row(row: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self { name: row.get(0)?, goal: row.get(1)?, state: row.get(2)?, start: row.get(3)?, end: row.get(4)?, completed: row.get(5)? })
    }

    /// Whether all that became of `before` is that it was started or completed, with the days
    /// that were open filled in.
    fn follows(&self, before: &Self) -> bool {
        let stage = |values: &Self| ["future", "active", "closed"].iter().position(|state| *state == values.state);
        let same = |now: &Option<String>, then: &Option<String>| then.is_none() || now == then;

        stage(self) > stage(before)
            && self.name == before.name
            && self.goal == before.goal
            && same(&self.start, &before.start)
            && same(&self.end, &before.end)
    }

    /// The same, in the state that is written, which may be planned where Jira's runs.
    fn written(&self, state: &str) -> Self {
        Self { state: state.to_string(), ..self.clone() }
    }
}

/// What the import last wrote to a sprint, and the state Jira's sprint had then. When the row
/// no longer matches, the sprint was planned here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SprintSnapshot {
    /// The row as the import left it.
    #[serde(flatten)]
    pub(crate) written: SprintValues,
    /// Jira's state of the sprint: `active` also when another sprint kept it planned here.
    pub(crate) remote_state: String,
}

impl SprintSnapshot {
    /// Jira's sprint as it was when the row was written.
    pub(crate) fn remote(&self) -> SprintValues {
        SprintValues { state: self.remote_state.clone(), ..self.written.clone() }
    }
}

/// One of Jira's sprints on its way to the row here that stands for it.
struct SprintPlan<'a> {
    id: Id,
    remote_id: &'a str,
    jira: SprintValues,
    /// The row as it is before the import touches it.
    local: SprintValues,
    snapshot: Option<SprintSnapshot>,
    /// Jira's values are written; otherwise the row is left as it is.
    apply: bool,
    /// The state that is written: Jira's, unless another sprint runs here.
    state: String,
    /// What the report says of the sprint, if anything.
    note: Option<String>,
}

/// Names the sprint that runs here, if none was yet: whichever runs before the import does,
/// then the first of Jira's. `jira_runs` says whether Jira runs it too.
fn claim(running: &mut Option<(Id, String, bool)>, id: Id, name: &str, jira_runs: bool) {
    running.get_or_insert((id, name.to_string(), jira_runs));
}

/// A digest of the fields an import writes. When it no longer matches what the import left,
/// somebody has edited the issue here.
pub(crate) fn fingerprint(connection: &Connection, issue_id: Id) -> ApiResult<String> {
    let values: Vec<rusqlite::types::Value> = connection.query_row(
        "SELECT type_id, status_id, priority, summary, description, assignee_id, reporter_id, parent_id, sprint_id, version_id, points,
                due_date, estimate_minutes,
                (SELECT group_concat(label, char(31)) FROM (SELECT label FROM issue_label WHERE issue_id = i.id ORDER BY label COLLATE NOCASE)),
                (SELECT group_concat(component_id) FROM (SELECT component_id FROM issue_component WHERE issue_id = i.id ORDER BY component_id))
         FROM issue i WHERE i.id = ?1",
        [issue_id],
        |row| (0..15).map(|index| row.get(index)).collect(),
    )?;
    let mut hasher = Sha256::new();

    for value in values {
        hasher.update(format!("{value:?}").as_bytes());
        hasher.update([0]);
    }

    Ok(hex::encode(&hasher.finalize()[..16]))
}

/// The version of an issue as it is kept here (`jira_issue.remote_updated`). Jira's says its
/// zone. The times of a file come without theirs and are read as if Jira's clock kept UTC, so
/// one is kept without a zone too: the same file is known again, and a file's version never
/// passes for Jira's. Jira's answers are not measured against it (`older`), and the first
/// import from Jira reads the issue whole.
fn kept_version(history: bool, updated: &str) -> &str {
    if history {
        updated
    } else {
        updated.trim_end_matches('Z')
    }
}

/// A moment that says its zone, as Jira writes one; none without one.
fn dated(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .map(|moment| moment.with_timezone(&Utc))
        .ok()
}

/// Whether Jira's answer is older than the version of the issue stored here, compared as
/// instants. Jira's search index may still hold the issue from before a change, and something
/// may have been pushed to it while an import was reading a page it is on: such an answer must
/// not overwrite what is here, nor move the version back. One that is as old is not older: a
/// full import, or one with Jira set to win, still applies Jira's fields to the same version.
/// Only Jira's version counts, the one that says its zone: a version kept from a file
/// (`kept_version`) is that of another clock, and one that cannot be read as an instant is
/// compared by nothing.
fn older(stored: Option<&str>, updated: &str) -> bool {
    stored.and_then(dated).zip(remote::moment(updated)).is_some_and(|(stored, updated)| updated < stored)
}

/// A moment as Jira writes one, in the offset of the text `raw` came in: the zone of the account
/// as Jira last wrote it. Without one that can be used, that offset is the nearest there is to
/// the zone Jira reads a date of a query in.
fn capped(at: DateTime<Utc>, raw: &str) -> String {
    at.with_timezone(&remote::offset(raw).unwrap_or_else(|| Utc.fix())).format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string()
}

/// A digest of the body the import writes to a comment, as `import_comment` stores it.
pub(crate) fn body_digest(body: &str) -> String {
    hex::encode(&Sha256::digest(body.trim().as_bytes())[..16])
}

pub(crate) struct Importer {
    job_id: Id,
    admin: AuthUser,
    overwrite_local: bool,
    create_users: bool,
    /// False for a CSV file, which says where an issue is but not how it got there.
    has_history: bool,
    project_id: Id,
    project_key: String,
    base_url: String,
    /// Where Jira's API is when that is not the site (through Atlassian): a link Jira gives through
    /// it is written with the site instead. Empty when unknown.
    pub(crate) api_base: String,
    /// Jira's files of the issues about to be written that are not here yet, by Jira's id of each.
    fetched: HashMap<String, Fetched>,
    /// The files put off for a write of their own (`Fetched::Later`), by the number of their issue.
    waiting: HashMap<i64, HashSet<String>>,
    /// Why Jira is not asked for more files, once it stopped answering, the read was cancelled or
    /// its time for files ran out (`file_time`): for the rest of the page, or of a read nobody
    /// started.
    unanswered: Option<String>,
    /// How much longer this read may spend downloading Jira's files; no end for one a person started.
    file_time: Option<Duration>,
    /// The issues with a file put off for the next import (`Fetched::PutOff`), by number.
    put_off: HashSet<i64>,
    fields: Fields,
    /// Jira's name (folded) to the name and meaning here.
    type_names: HashMap<String, (String, TypeLevel)>,
    status_names: HashMap<String, (String, StatusCategory)>,
    /// The statuses' names by their ids: the changelog has them untranslated, or as they were.
    status_ids: HashMap<String, String>,
    priorities: HashMap<String, i64>,
    user_choices: HashMap<String, Id>,
    /// Jira's people's addresses by account, as its list of people has them: the changelog names
    /// a person by account alone, and the address still finds who they are here.
    user_emails: HashMap<String, String>,
    sprint_info: HashMap<String, RemoteSprint>,
    off_board: Option<HashSet<String>>,
    cache: Cache,
    matched: HashSet<String>,
    report: JiraReport,
    total: Option<i64>,
    processed: i64,
    deferred: Vec<Deferred>,
    /// Issues Jira gave only part of. They stay not fully imported to the end of the run,
    /// also when they waited for a parent.
    incomplete: Vec<Id>,
    links: Vec<(String, String, LinkType)>,
    /// The newest change the run read: as an instant, and as Jira wrote it.
    newest: Option<(DateTime<Utc>, String)>,
    /// When the run began by Jira's own clock, when Jira said what time it has. The mark never
    /// passes it.
    started: Option<DateTime<Utc>>,
    /// When the run began by the clock here, for when Jira did not say.
    clock: DateTime<Utc>,
    /// An issue the run could neither date nor ask for again by its key: the mark then stays
    /// where it is.
    undated: bool,
    /// Issues Jira sent that there was nothing to store of, to be read again by the next import.
    unstored: Vec<Unstored>,
    /// Issues Jira no longer has under the key they were known by here: not to be read again.
    gone: Vec<String>,
    /// Issues Jira said it no longer had under their key: to be asked again, a while.
    unfound: Vec<String>,
    /// The issues the search of this run brought: they are not read again on their own.
    read: HashSet<String>,
    /// The account behind the token: what was sent from here is under it in Jira.
    pub(crate) account: Option<String>,
    /// Whether the project's changes go to Jira: what was edited here and in Jira is then put
    /// together field by field (`synced.rs`).
    merging: bool,
    /// An issue is put together although Jira's version of it is the one stored here.
    always: bool,
    /// The values of an issue's fields that were just sent to Jira.
    agreed: HashMap<String, serde_json::Value>,
    /// The rows that stand for Jira's versions and components, by Jira's names of them (folded);
    /// none for one deleted here.
    names: HashMap<(&'static str, String), Option<Id>>,
}

/// An issue Jira sent that there was nothing to store of: the next import reads it again on its own.
struct Unstored {
    key: String,
    reason: String,
}

/// What an issue that did not come through whole lacks.
fn lacking(missing: Missing) -> &'static str {
    match missing {
        Missing::Items => "its comments or work logs are missing",
        Missing::History => "its history is missing",
    }
}

/// No place's clock is further ahead of UTC.
const LARGEST_OFFSET_HOURS: i64 = 14;
const NOT_NEWER: &str = "What was imported from Jira may be newer than this file; it was left as it is here";

/// Why an issue whose parent is not here yet waits for the next import.
const PARENT_MISSING: &str = "its parent is not here yet";
/// Why an issue with a file Jira did not give in time waits for the next import.
const FILES_PUT_OFF: &str = "a file of it did not come from Jira yet";
/// Why a file did not come: what Jira sent was not as large as Jira said the file is.
const NOT_THE_FILE: &str = "Jira sent something other than the file";
/// Why the fields of an issue edited here were left as they are.
const EDITED_HERE: &str = "Edited here after it was imported; the newer version in Jira was not applied";

impl Importer {
    /// Creates or finds the project and gives it what Jira's project has: statuses in
    /// workflow order, types, components, versions and sprints.
    pub(crate) fn prepare(
        app: &App,
        request: &Request,
        structure: &Structure,
        stored: Option<&JiraMapping>,
        fields: Fields,
        base_url: &str,
        has_history: bool,
    ) -> ApiResult<Self> {
        let key = structure.key.trim().to_uppercase();

        if !is_project_key(&key) {
            return Err(ApiError::bad_request(format!(
                "\"{key}\" cannot be a project key here (2 to 10 letters and digits, starting with a letter), and issue keys must stay as they are"
            )));
        }

        let local_users = app.read(|connection| members(connection, request.admin.org))?;
        let mapping = mapping::resolve(structure, &local_users, stored, request.mapping.as_ref());
        let mut importer = Self {
            job_id: request.job_id,
            admin: request.admin.clone(),
            overwrite_local: request.options.overwrite_local,
            create_users: mapping.create_users,
            has_history,
            project_id: 0,
            project_key: key,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_base: String::new(),
            fetched: HashMap::new(),
            waiting: HashMap::new(),
            unanswered: None,
            file_time: None,
            put_off: HashSet::new(),
            fields,
            type_names: mapping.types.iter().map(|entry| (fold(&entry.jira_name), (entry.name.clone(), entry.level))).collect(),
            status_names: mapping.statuses.iter().map(|entry| (fold(&entry.jira_name), (entry.name.clone(), entry.category))).collect(),
            status_ids: structure
                .statuses
                .iter()
                .filter(|status| !status.id.is_empty())
                .map(|status| (status.id.clone(), status.name.clone()))
                .collect(),
            priorities: mapping.priorities.iter().map(|entry| (fold(&entry.jira_name), entry.priority.clamp(1, 5))).collect(),
            user_choices: mapping.users.iter().filter_map(|entry| Some((entry.account.clone(), entry.user_id?))).collect(),
            user_emails: mapping.users.iter().filter_map(|entry| Some((entry.account.clone(), entry.email.clone()?))).collect(),
            sprint_info: structure.sprints.iter().map(|sprint| (sprint.id.clone(), sprint.clone())).collect(),
            off_board: structure.off_board.clone(),
            cache: Cache::default(),
            matched: HashSet::new(),
            report: JiraReport::default(),
            total: None,
            processed: 0,
            deferred: Vec::new(),
            incomplete: Vec::new(),
            links: Vec::new(),
            newest: None,
            started: None,
            clock: Utc::now(),
            undated: false,
            unstored: Vec::new(),
            gone: Vec::new(),
            unfound: Vec::new(),
            read: HashSet::new(),
            account: None,
            merging: false,
            always: false,
            agreed: HashMap::new(),
            names: HashMap::new(),
        };

        app.write(Actor::user_via(request.admin.id, LABEL), |tx| {
            // Asking Jira took a while: nothing is made in an organization that can only be read by now.
            org_deletion::refuse_if_frozen(tx, request.admin.org)?;

            importer.structure(tx, request, structure, &mapping)
        })?;
        importer.start_files();

        Ok(importer)
    }

    /// Starts a read's downloads of Jira's files: Jira is asked again, and a read nobody started
    /// gets its `UNATTENDED_FILE_TIME`.
    fn start_files(&mut self) {
        self.unanswered = None;
        self.file_time = (self.job_id == jobs::NO_JOB).then(|| UNATTENDED_FILE_TIME.with(Cell::get));
    }

    fn access(&self) -> ProjectAccess {
        ProjectAccess { id: self.project_id, key: self.project_key.clone(), role: ProjectRole::Admin }
    }

    fn note(&mut self, text: String) {
        if self.report.unmapped.len() < MAX_NOTES && !self.report.unmapped.contains(&text) {
            self.report.unmapped.push(text);
        }
    }

    /// An issue there is nothing to store of. `updated` is Jira's text of when it changed, when
    /// Jira said.
    fn fail(&mut self, key: &str, reason: &str, updated: Option<&str>) {
        self.processed += 1;
        self.report.failed.push(JiraNote { key: key.to_string(), reason: reason.to_string() });

        // An issue there is no saying when it changed can only be kept inside the next window by
        // leaving the mark where it is, and only one that cannot be asked for again needs that:
        // any other is read again on its own.
        match (parse_issue_key(key), updated.and_then(remote::instant)) {
            (Some(_), _) => self.unstored.push(Unstored { key: key.to_string(), reason: reason.to_string() }),
            (None, None) => self.undated = true,
            (None, Some(_)) => {}
        }
    }

    /// Notes that an issue did not come through whole, for the next import from Jira to read it
    /// again on its own: the mark goes on. `updated` is Jira's version of it whose fields were
    /// stored here, when they were: an issue Jira left alone since is only made whole, never
    /// overwritten. Only an import from Jira keeps the list: a file says nothing of what will
    /// come from there. The row says when it was last tried, and the next import reads the issue
    /// that waited longest first.
    fn wait(&self, tx: &Tx, key: &str, reason: &str, updated: Option<&str>) -> ApiResult<()> {
        if !self.has_history || parse_issue_key(key).is_none() {
            return Ok(());
        }

        tx.execute(
            "INSERT INTO jira_pending (project_id, remote_key, reason, remote_updated, since, tried_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (project_id, remote_key) DO UPDATE SET reason = ?3, remote_updated = coalesce(?4, remote_updated), tried_at = ?5, missing = 0",
            (self.project_id, key, reason, updated, &tx.now),
        )?;

        Ok(())
    }

    /// An issue came through whole, or was found whole and unchanged: nothing is left to read again.
    fn through(&self, tx: &Tx, key: &str) -> ApiResult<()> {
        if self.has_history {
            tx.execute("DELETE FROM jira_pending WHERE project_id = ?1 AND remote_key = ?2", (self.project_id, key))?;
        }

        Ok(())
    }

    /// Whether all or part of what an issue waits for is its parent. Kept apart from the reason:
    /// whatever else is said of the issue, it goes on waiting for its parent.
    fn awaits_parent(&self, tx: &Tx, key: &str, awaits: bool) -> ApiResult<()> {
        tx.execute("UPDATE jira_pending SET awaits_parent = ?3 WHERE project_id = ?1 AND remote_key = ?2", (self.project_id, key, awaits))?;

        Ok(())
    }

    /// Jira answered once more that it no longer has an issue under its key. It answers so too
    /// for an issue the account may not see just now (a permission or a security level was
    /// changed, and may be changed back): the issue is asked again, and given up after
    /// `GIVEN_UP` such answers in a row. Each is said.
    fn note_unfound(&mut self, tx: &Tx, key: &str) -> ApiResult<()> {
        tx.execute(
            "UPDATE jira_pending SET missing = missing + 1, tried_at = ?3 WHERE project_id = ?1 AND remote_key = ?2",
            (self.project_id, key, &tx.now),
        )?;

        let times: Option<i64> =
            query_one(tx, "SELECT missing FROM jira_pending WHERE project_id = ?1 AND remote_key = ?2", (self.project_id, key), |row| row.get(0))?;

        if let Some(times) = times.filter(|times| *times < GIVEN_UP) {
            self.note(format!(
                "{key}: Jira says it no longer has it under this key ({times} of {GIVEN_UP}); after the third such answer it is not read again"
            ));
        } else if times.is_some() {
            self.through(tx, key)?;
            self.note(format!("{key}: Jira no longer has it under this key; it is not read again"));
        }

        Ok(())
    }

    /// Reads again, each on its own, the issues that did not come through whole in an earlier
    /// import and that the search of this one did not already bring. They may come through now:
    /// what failed in Jira then may answer, and an issue left alone because it was edited here
    /// is free again once the edit is undone or Jira is set to win. The one that waited longest
    /// since an import last tried it comes first, and at most `MAX_REREADS` of them. What fails
    /// here is said of the issue and does not stop the import. False once a cancel is asked for.
    fn reread(&mut self, app: &App, request: &Request, client: &Client, fields: &Fields) -> ApiResult<bool> {
        // By when each was last tried, not since when it waits: rows that never come through (a
        // collision, an edit made here) are tried in every import, and ordered by `since` alone
        // they would be read first in every one, and a newer issue never.
        let waiting: Vec<String> = app.read(|connection| {
            query_all(
                connection,
                "SELECT remote_key FROM jira_pending WHERE project_id = ?1 ORDER BY tried_at, since, remote_key",
                [self.project_id],
                |row| row.get(0),
            )
        })?;
        let mut waiting: Vec<String> = waiting.into_iter().filter(|key| !self.read.contains(key)).collect();
        let behind = waiting.len().saturating_sub(MAX_REREADS);

        waiting.truncate(MAX_REREADS);

        if behind > 0 {
            self.note(format!(
                "An import reads at most {MAX_REREADS} issues again that did not come through whole; {behind} more of them wait for the next one"
            ));
        }

        if waiting.is_empty() {
            return Ok(true);
        }

        if let Some(total) = self.total {
            self.total = Some(total.max(self.processed) + waiting.len() as i64);
        }

        self.save(app, JiraJobStep::Issues)?;

        let mut issues = Vec::with_capacity(waiting.len().min(PAGE_SIZE));

        // A cancel is looked for before each, not after a page of them: each may take long.
        for (key, position) in waiting.iter().zip(0..) {
            if app.read(|connection| jobs::cancel_requested(connection, request.admin.org, request.job_id))? {
                // What was read to here is kept.
                self.store_fetching(app, client, &issues)?;

                return Ok(false);
            }

            // Jira answers for an issue that moved to another project under its new key.
            match client.issue(key, fields) {
                Ok(Some(value)) if value["key"].as_str().is_none_or(|answered| answered == key) => match read(client, &value, fields) {
                    Some(mut issue) => {
                        for problem in complete(client, &mut issue) {
                            self.note(format!("{key}: {problem}"));
                        }

                        issues.push(issue);

                        if issues.len() == PAGE_SIZE {
                            self.store_fetching(app, client, &std::mem::take(&mut issues))?;
                        }
                    }
                    None => self.fail(key, "Jira sent it without a key or a creation date", value["fields"]["updated"].as_str()),
                },
                // Moved to another project: not this project's any more.
                Ok(Some(_)) => {
                    self.gone.push(key.to_string());
                    self.note(format!("{key}: Jira no longer has it under this key; it is not read again"));
                    self.processed += 1;
                }
                Ok(None) => {
                    self.unfound.push(key.to_string());
                    self.processed += 1;
                }
                // Not about this issue: the token was rejected, Jira is busy or unreachable. The
                // next would end the same, so none is asked for; what waits waits as it was.
                Err(error) if error.code == NOT_ANSWERED => {
                    // Jira may fail on this one issue only: it goes to the end of the line, so that
                    // it does not hold up the others in every import.
                    app.write(Actor::system(LABEL), |tx| {
                        tx.execute(
                            "UPDATE jira_pending SET tried_at = ?3 WHERE project_id = ?1 AND remote_key = ?2",
                            (self.project_id, key, &tx.now),
                        )?;

                        Ok(())
                    })?;

                    let left = waiting.len() - position;

                    self.note(format!(
                        "Jira did not answer while the issues that did not come through whole were read again: {}. The others wait for the next import ({left} of them)",
                        error.message
                    ));
                    self.total = self.total.map(|total| total.saturating_sub(left as i64));

                    break;
                }
                Err(error) => self.fail(key, &error.message, None),
            }
        }

        self.store_fetching(app, client, &issues)?;

        Ok(true)
    }

    /// Writes down what the run has noted so far: the issues to read again and those never again.
    fn keep(&mut self, tx: &Tx) -> ApiResult<()> {
        for key in std::mem::take(&mut self.gone) {
            self.through(tx, &key)?;
        }

        for key in std::mem::take(&mut self.unfound) {
            self.note_unfound(tx, &key)?;
        }

        for unstored in std::mem::take(&mut self.unstored) {
            self.wait(tx, &unstored.key, &unstored.reason, None)?;
        }

        Ok(())
    }

    /// The mark for the next import: the newest change the run read, as Jira wrote it, but
    /// never a moment after the run began by Jira's own clock. An issue dated after that may
    /// have changed too late for the search of this run to see it: it has to stay inside the
    /// next window. When Jira said nothing of its clock, this machine's stands in, and the
    /// earlier of it and the newest change is the limit: an issue dated later may be dated by a
    /// clock ahead of this one.
    fn mark(&self) -> Option<String> {
        if self.undated {
            return None;
        }

        let (newest, raw) = self.newest.as_ref()?;
        let started = self.started.unwrap_or(self.clock);

        Some(if *newest > started { capped(started, raw) } else { raw.clone() })
    }

    fn save(&self, app: &App, step: JiraJobStep) -> ApiResult<()> {
        app.write(Actor::system(LABEL), |tx| jobs::progress(tx, self.job_id, step, self.total, self.processed, &self.report))
    }

    fn structure(&mut self, tx: &Tx, request: &Request, structure: &Structure, mapping: &JiraMapping) -> ApiResult<()> {
        let key = self.project_key.clone();
        let existing: Option<Id> =
            query_one(tx, "SELECT id FROM project WHERE key = ?1 AND org_id = ?2", (&key, self.admin.org), |row| row.get(0))?;

        self.project_id = match existing {
            Some(id) => {
                let imported: Option<Id> = query_one(tx, "SELECT project_id FROM jira_project WHERE project_id = ?1", [id], |row| row.get(0))?;

                if imported.is_none() && !request.options.into_existing {
                    return Err(ApiError::conflict(format!(
                        "A project with the key {key} already exists here. Choose “import into the existing project” to add Jira's issues to it."
                    )));
                }

                id
            }
            // The worker was about to read a project that has just been deleted here.
            None if self.job_id == jobs::NO_JOB => return Err(ApiError::not_found("Project")),
            None => {
                let lead_email = structure.lead.as_ref().and_then(|lead| lead.email.clone()).unwrap_or_default();
                let lead: Option<Id> = query_one(
                    tx,
                    "SELECT u.id FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?2 AND m.active = 1 WHERE u.email = ?1 AND u.active = 1",
                    (lead_email.trim(), self.admin.org),
                    |row| row.get(0),
                )?;
                let name = clean_name(&structure.name);
                let new = NewProject {
                    key: key.clone(),
                    name: if name.is_empty() { key.clone() } else { name },
                    description: truncate(structure.description.trim(), 2000),
                    board_mode: mapping.board_mode,
                    is_private: false,
                    lead_id: lead,
                    template: None,
                    language: None,
                };

                self.report.project_created = true;

                create_project(tx, &self.admin, &new)?.summary.id
            }
        };

        jobs::attach(tx, self.job_id, self.project_id)?;
        self.merging = write_back::is_on(tx, self.project_id)?;

        if self.merging && !self.has_history {
            return Err(ApiError::conflict("What changes in this project goes to Jira; a file cannot be imported into it"));
        }

        let access = self.access();
        let created = self.report.project_created;

        // Statuses, in the order of the mapping, which is Jira's workflow order. Several of
        // Jira's statuses may share one here.
        let mut targets: Vec<(String, StatusCategory, bool)> = Vec::new();

        for entry in &mapping.statuses {
            let on_board = self.off_board.as_ref().is_none_or(|off_board| !off_board.contains(&fold(&entry.jira_name)));
            let name = clean_name(&entry.name);

            match targets.iter_mut().find(|(known, _, _)| fold(known) == fold(&name)) {
                Some(target) => target.2 |= on_board,
                None if !name.is_empty() => targets.push((name, entry.category, on_board)),
                None => {}
            }
        }

        for (position, (name, category, on_board)) in targets.iter().enumerate() {
            let existing: Option<Id> =
                query_one(tx, "SELECT id FROM status WHERE project_id = ?1 AND name = ?2", (self.project_id, name), |row| row.get(0))?;
            let position = created.then_some(position as i64);
            let input = StatusInput { name: Some(name.clone()), category: Some(*category), on_board: Some(*on_board), wip_limit: None, require_version: None, review_after_merge: None, position };

            match existing {
                // A status the new project came with: it takes Jira's place and meaning.
                Some(id) if created => update_status(tx, &access, id, &StatusInput { name: None, ..input })?,
                Some(_) => {}
                None => {
                    add_status(tx, &access, &input)?;
                }
            }
        }

        if created && !targets.is_empty() {
            let defaults: Vec<(Id, String)> =
                query_all(tx, "SELECT id, name FROM status WHERE project_id = ?1", [self.project_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

            for (id, name) in defaults {
                if !targets.iter().any(|(target, _, _)| fold(target) == fold(&name)) {
                    delete_status(tx, &access, id, None)?;
                }
            }
        }

        // Types. A new project keeps its epic and subtask types even when Jira's project has
        // none, so the levels stay available; unused ordinary types go.
        let wanted: Vec<String> = mapping.types.iter().map(|entry| entry.jira_name.clone()).collect();

        for jira_name in &wanted {
            self.issue_type(tx, jira_name)?;
        }

        if created && mapping.types.iter().any(|entry| entry.level == TypeLevel::Standard) {
            let defaults: Vec<(Id, String)> =
                query_all(tx, "SELECT id, name FROM issue_type WHERE project_id = ?1 AND level = 'standard'", [self.project_id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;

            for (id, name) in defaults {
                if !mapping.types.iter().any(|entry| fold(&entry.name) == fold(&name)) {
                    delete_type(tx, &access, id, None)?;
                }
            }

            self.cache.types.clear();
        }

        for component in &structure.components {
            let theirs = Remote::component(component);

            if !self.merging || self.agreed_row(tx, Kind::Component, &theirs)?.is_none() {
                let made = self.component(tx, &component.name, &component.description)?;

                self.pair_row(tx, Kind::Component, &theirs, made)?;
            }
        }

        for version in &structure.versions {
            let theirs = Remote::version(version);

            if !self.merging || self.agreed_row(tx, Kind::Version, &theirs)?.is_none() {
                let made = self.version(tx, version)?;

                self.pair_row(tx, Kind::Version, &theirs, made)?;
            }
        }

        // Oldest first: a sprint that never started counts as planned to start last.
        let mut sprints: Vec<&RemoteSprint> = structure.sprints.iter().collect();
        sprints
            .sort_by_key(|sprint| (sprint.start.is_none() && sprint.state != "closed", sprint.start.clone(), sprint.id.parse::<i64>().unwrap_or(0)));

        // Deleted here: not made again.
        let mut kept = Vec::new();

        for sprint in sprints {
            if structure::is_deleted(tx, self.project_id, &format!("sprint:{}", sprint.id))? {
                self.cache.sprints.insert(sprint.id.clone(), None);
            } else {
                kept.push(sprint);
            }
        }

        let sprints = kept;

        let rows = self.sync_sprints(tx, &sprints)?;

        for (sprint, (id, name)) in sprints.iter().zip(rows) {
            self.cache.sprints.insert(sprint.id.clone(), Some((id, name)));
        }

        tx.execute(
            "INSERT INTO jira_project (project_id, remote_key, base_url, mapping) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (project_id) DO UPDATE SET remote_key = ?2, base_url = CASE WHEN ?3 = '' THEN base_url ELSE ?3 END, mapping = ?4",
            (self.project_id, &structure.key, &self.base_url, serde_json::to_string(&without_deleted(tx, self.admin.org, mapping)?)?),
        )?;

        Ok(())
    }

    /// The person here behind a person of Jira, among the members of the organization the import
    /// is for: the administrator's choice, whoever they were matched to before, the member with
    /// their e-mail address, or (when the import may create accounts) a new inactive one. None
    /// means only the name can be kept.
    fn user(&mut self, tx: &Tx, person: &RemoteUser) -> ApiResult<Option<Id>> {
        if let Some(known) = self.cache.users.get(&person.account) {
            return Ok(*known);
        }

        let org = self.admin.org;
        let exists = |id: Id| -> ApiResult<Option<Id>> {
            query_one(tx, &format!("SELECT id FROM user WHERE id = ? AND {}", members_of("id")), (id, org), |row| row.get(0))
        };
        let mut found = match self.user_choices.get(&person.account) {
            Some(id) => exists(*id)?,
            None => None,
        };

        if found.is_none() {
            found = known_person(tx, org, &person.account)?;
        }

        // Where Jira names the person without an address (the changelog does), the one its list of
        // people gives them.
        let email = person.email.as_deref().or_else(|| self.user_emails.get(&person.account).map(String::as_str));

        if found.is_none() {
            if let Some(email) = email.map(str::trim).filter(|email| !email.is_empty()) {
                found = query_one(tx, &format!("SELECT id FROM user WHERE email = ? AND {}", members_of("id")), (email, org), |row| row.get(0))?;
            }
        }

        // Somebody who has left the organization, or was removed from it, is still the person its
        // work names: found by the account an import met or by their address, neither taken back
        // in nor made again as a new account.
        if found.is_none() {
            found = former_person(tx, org, &person.account, email)?;
        }

        if found.is_some() && self.matched.insert(person.account.clone()) {
            self.report.users_matched += 1;
        }

        if found.is_none() && self.create_users {
            found = Some(self.create_account(tx, person)?);
            self.matched.insert(person.account.clone());
        }

        if let Some(id) = found {
            tx.execute(
                "INSERT INTO jira_user (account, user_id, name, org_id) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (org_id, account) DO UPDATE SET user_id = ?2, name = ?3",
                (&person.account, id, shown_name(tx, found, person.name.clone())?, org),
            )?;
        }

        self.cache.users.insert(person.account.clone(), found);

        Ok(found)
    }

    /// An account for somebody who only exists in Jira: no password and switched off, so
    /// nobody can sign in with it, but their name stays on what they wrote and did.
    fn create_account(&mut self, tx: &Tx, person: &RemoteUser) -> ApiResult<Id> {
        let name: String = person.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
        let name = if name.is_empty() { person.account.chars().take(80).collect() } else { name };
        let slug = slugify(&person.account, 48);
        let slug = if slug.is_empty() { hex::encode(&Sha256::digest(person.account.as_bytes())[..8]) } else { slug };
        // Jira Cloud rarely tells e-mail addresses; an address that cannot exist stands in. The
        // address and the stand-in may be taken by the account another organization has for the
        // same person: then a stand-in of this organization's own.
        let addresses = person.email.iter().cloned().chain([
            format!("jira-{slug}@imported.invalid"),
            format!("jira-{slug}.org{}@imported.invalid", self.admin.org),
        ]);
        let mut created = Err(ApiError::internal("no address for a new account"));

        for email in addresses {
            // One kept from new accounts counts as taken.
            if accounts::is_barred(tx.app(), tx, &email)? {
                continue;
            }

            created = create_switched_off(tx, self.admin.org, &name, &email);

            if created.is_ok() {
                break;
            }
        }

        let user = created?;
        self.report.users_created.push(user.name);

        Ok(user.id)
    }

    /// Who did something, for a comment or a history entry.
    fn actor(&mut self, tx: &Tx, person: Option<&RemoteUser>) -> ApiResult<Actor> {
        let Some(person) = person else { return Ok(Actor::system(LABEL)) };

        Ok(match self.user(tx, person)? {
            Some(id) => Actor::user(id),
            None => Actor::system(format!("{LABEL} · {}", person.name)),
        })
    }

    fn issue_type(&mut self, tx: &Tx, jira_name: &str) -> ApiResult<(Id, TypeLevel)> {
        let jira_name = if jira_name.trim().is_empty() { "Task" } else { jira_name.trim() };
        let folded = fold(jira_name);

        if let Some(found) = self.cache.types.get(&folded) {
            return Ok(*found);
        }

        let (name, level) = match self.type_names.get(&folded) {
            Some(known) => known.clone(),
            None => {
                let default = default_type(&RemoteType { name: jira_name.to_string(), subtask: false, epic: folded == "epic" });

                self.note(format!("The issue type “{jira_name}” was not in the mapping; it was added as “{}”", default.name));
                self.type_names.insert(folded.clone(), (default.name.clone(), default.level));

                (default.name, default.level)
            }
        };
        let name = if clean_name(&name).is_empty() { "Task".to_string() } else { clean_name(&name) };
        let existing: Option<(Id, String)> =
            query_one(tx, "SELECT id, level FROM issue_type WHERE project_id = ?1 AND name = ?2", (self.project_id, &name), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let found = match existing {
            Some((id, actual)) => {
                let actual = TypeLevel::parse(&actual).unwrap_or(TypeLevel::Standard);

                if actual != level {
                    self.note(format!("The type “{name}” already exists here on the {actual} level; that level is kept"));
                }

                (id, actual)
            }
            None => {
                let input = TypeInput { name: Some(name.clone()), level: Some(level), icon: Some(type_icon(&name, level).to_string()) };

                (add_type(tx, &self.access(), &input)?, level)
            }
        };

        self.cache.types.insert(folded, found);

        Ok(found)
    }

    fn status(&mut self, tx: &Tx, jira_name: &str) -> ApiResult<LocalStatus> {
        let jira_name = if jira_name.trim().is_empty() { "To Do" } else { jira_name.trim() };
        let folded = fold(jira_name);

        if let Some(found) = self.cache.statuses.get(&folded) {
            return Ok(found.clone());
        }

        let mapped = self.status_names.get(&folded).cloned();
        let (name, category) = mapped.clone().unwrap_or_else(|| (clean_name(jira_name), guess_category(jira_name)));
        let name = if name.is_empty() { "To Do".to_string() } else { name };
        let existing: Option<(Id, String, String)> =
            query_one(tx, "SELECT id, name, category FROM status WHERE project_id = ?1 AND name = ?2", (self.project_id, &name), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        let found = match existing {
            Some((id, name, category)) => LocalStatus { id, name, category: StatusCategory::parse(&category).unwrap_or(StatusCategory::InProgress) },
            None => {
                // A status that only the history knows (Jira's workflow has dropped it since)
                // is kept, off the board, so the history still says where the issue was.
                let input = StatusInput {
                    name: Some(name.clone()),
                    category: Some(category),
                    on_board: Some(mapped.is_some()),
                    wip_limit: None,
                    require_version: None, review_after_merge: None,
                    position: None,
                };
                let id = add_status(tx, &self.access(), &input)?;

                if mapped.is_none() {
                    self.note(format!(
                        "The status “{jira_name}” is not in the project's workflow any more; it was kept for the history, off the board"
                    ));
                }

                LocalStatus { id, name, category }
            }
        };

        self.cache.statuses.insert(folded, found.clone());

        Ok(found)
    }

    /// The row here of one of Jira's versions or components, brought up to date with it; none
    /// when there is none yet. Whether it has another name here, or was deleted here, its name
    /// in Jira stands for it from then on.
    fn agreed_row(&mut self, tx: &Tx, kind: Kind, theirs: &Remote) -> ApiResult<Option<Option<Id>>> {
        let row = structure::pull(tx, kind, self.project_id, theirs)?;

        if let Some(id) = row {
            self.names.insert((kind.table(), fold(&theirs.name)), id);
        }

        Ok(row)
    }

    fn pair_row(&mut self, tx: &Tx, kind: Kind, theirs: &Remote, made: Option<Id>) -> ApiResult<()> {
        if let Some(id) = made.filter(|_| self.merging && !theirs.id.is_empty()) {
            structure::adopt(tx, kind, self.project_id, theirs, id)?;
            self.names.insert((kind.table(), fold(&theirs.name)), Some(id));
        }

        Ok(())
    }

    fn component(&mut self, tx: &Tx, name: &str, description: &str) -> ApiResult<Option<Id>> {
        if let Some(known) = self.names.get(&("component", fold(name))) {
            return Ok(*known);
        }

        let name = clean_name(name);
        let folded = fold(&name);

        if name.is_empty() {
            return Ok(None);
        }

        if let Some(found) = self.cache.components.get(&folded) {
            return Ok(Some(*found));
        }

        let existing: Option<Id> =
            query_one(tx, "SELECT id FROM component WHERE project_id = ?1 AND name = ?2", (self.project_id, &name), |row| row.get(0))?;
        let id = match existing {
            Some(id) => id,
            None => {
                self.report.components += 1;

                add_component(tx, &self.access(), &ComponentInput { name: Some(name), description: Some(truncate(description, 500)), lead_id: None })?
            }
        };

        self.cache.components.insert(folded, id);

        Ok(Some(id))
    }

    fn version(&mut self, tx: &Tx, version: &RemoteVersion) -> ApiResult<Option<Id>> {
        if let Some(known) = self.names.get(&("version", fold(&version.name))) {
            return Ok(*known);
        }

        let name = version.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let folded = fold(&name);

        if name.is_empty() {
            return Ok(None);
        }

        if let Some(found) = self.cache.versions.get(&folded) {
            return Ok(Some(*found));
        }

        let existing: Option<Id> =
            query_one(tx, "SELECT id FROM version WHERE project_id = ?1 AND name = ?2", (self.project_id, &name), |row| row.get(0))?;
        let id = match existing {
            Some(id) => {
                // Released in Jira since the last import.
                if version.released {
                    let released_at = version.release_date.as_ref().map(|date| format!("{date}T12:00:00.000Z")).unwrap_or_else(|| tx.now.clone());

                    tx.execute("UPDATE version SET released = 1, released_at = ?1 WHERE id = ?2 AND released = 0", (released_at, id))?;
                }

                id
            }
            None => {
                let input = VersionInput {
                    name: Some(name),
                    description: Some(truncate(&version.description, 500)),
                    start_date: version.start_date.clone(),
                    release_date: version.release_date.clone(),
                    archived: None,
                };
                let id = create_version(tx, &self.access(), &input)?.id;

                // A release that happened in Jira happened then, not now: the service would
                // stamp it with the present, so the imported state is written as it was.
                if version.released || version.archived {
                    let released_at = version.release_date.as_ref().map(|date| format!("{date}T12:00:00.000Z")).unwrap_or_else(|| tx.now.clone());

                    tx.execute(
                        "UPDATE version SET released = ?1, released_at = ?2, archived = ?3 WHERE id = ?4",
                        (version.released, version.released.then_some(released_at), version.archived, id),
                    )?;
                }

                self.report.versions += 1;

                id
            }
        };

        self.cache.versions.insert(folded, id);

        Ok(Some(id))
    }

    /// The sprint here for one of Jira's that the project's boards did not list (one of another
    /// board, that an issue has been in), brought in under the same rules as the others.
    fn ensure_sprint(&mut self, tx: &Tx, sprint: &RemoteSprint) -> ApiResult<(Id, String)> {
        Ok(self.sync_sprints(tx, std::slice::from_ref(&sprint))?[0].clone())
    }

    /// Brings the sprints here for Jira's `sprints` up to date with them, and writes down what
    /// it wrote. Jira's values reach a row only while it still is what the import last left:
    /// a sprint planned here is left as it is, silently while Jira's did not change, and said
    /// in the report where it did. A row the import remembers nothing of (from before it wrote
    /// snapshots, or taken for Jira's sprint by its name) is left as soon as it differs from
    /// Jira's, for it may have been planned here. One sprint runs at a time here, whichever Jira
    /// runs; the one that ran here before the import keeps running, and a sprint that ran here
    /// and is planned afterwards is said. Returns each sprint's id and the name its row has
    /// afterwards.
    fn sync_sprints(&mut self, tx: &Tx, sprints: &[&RemoteSprint]) -> ApiResult<Vec<(Id, String)>> {
        let mut plans = Vec::new();

        for sprint in sprints {
            let jira = SprintValues::of(sprint);
            let (id, created) = self.sprint_row(tx, sprint, &jira.name)?;
            let local =
                query_one(tx, "SELECT name, goal, state, start_date, end_date, completed_at FROM sprint WHERE id = ?1", [id], SprintValues::of_row)?
                    .unwrap_or_default();
            let snapshot: Option<SprintSnapshot> =
                query_one(tx, "SELECT snapshot FROM jira_sprint WHERE project_id = ?1 AND remote_id = ?2", (self.project_id, &sprint.id), |row| {
                    Ok(row.get::<_, Option<String>>(0)?.and_then(|snapshot| serde_json::from_str(&snapshot).ok()))
                })?
                .flatten();
            // An import from before it wrote snapshots planned a sprint here whenever Jira ran
            // it next to another. A planned row is nothing planned here as long as Jira runs it.
            let as_written = jira.written(if local.state == "future" && jira.state == "active" { "future" } else { &jira.state });
            let changed_here = snapshot.as_ref().map_or(local != as_written && !jira.follows(&local), |snapshot| snapshot.written != local);

            plans.push(SprintPlan {
                id,
                remote_id: sprint.id.as_str(),
                state: jira.state.clone(),
                jira,
                local,
                snapshot,
                apply: created || self.overwrite_local || !changed_here,
                note: None,
            });
        }

        // One sprint runs at a time here. The one that runs before the import keeps running,
        // whether Jira runs it too or it was started here; then one Jira runs.
        let mut running: Option<(Id, String, bool)> = None;

        for plan in plans.iter().filter(|plan| !plan.apply && plan.local.state == "active") {
            claim(&mut running, plan.id, &plan.local.name, plan.jira.state == "active");
        }

        let listed: Vec<Id> = plans.iter().map(|plan| plan.id).collect();
        let elsewhere: Vec<(Id, String, Option<String>, Option<SprintSnapshot>)> = query_all(
            tx,
            "SELECT s.id, s.name, j.remote_id, j.snapshot FROM sprint s LEFT JOIN jira_sprint j ON j.sprint_id = s.id AND j.project_id = ?1
             WHERE s.project_id = ?1 AND s.state = 'active'",
            [self.project_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, Option<String>>(3)?.and_then(|snapshot| serde_json::from_str(&snapshot).ok()),
                ))
            },
        )?;

        for (id, name, remote_id, snapshot) in elsewhere.into_iter().filter(|(id, _, _, _)| !listed.contains(id)) {
            // Whether Jira runs it too: the structure says of the boards' sprints, and what the
            // import last wrote says of the others (a sprint of another board an issue is in).
            let jira_runs = remote_id.as_deref().is_some_and(|id| {
                self.sprint_info
                    .get(id)
                    .map_or(snapshot.as_ref().is_some_and(|snapshot| snapshot.remote_state == "active"), |sprint| sprint.state == "active")
            });

            claim(&mut running, id, &name, jira_runs);
        }

        for plan in plans.iter().filter(|plan| plan.apply && plan.local.state == "active" && plan.jira.state == "active") {
            claim(&mut running, plan.id, &plan.jira.name, true);
        }

        for plan in plans.iter_mut().filter(|plan| plan.apply && plan.jira.state == "active") {
            plan.state = "active".to_string();

            match &running {
                Some((id, name, jira_runs)) if *id != plan.id => {
                    plan.state = "future".to_string();
                    plan.note = Some(if *jira_runs {
                        format!(
                            "Jira runs “{name}” and “{}” at the same time; a project here runs one sprint at a time, so “{}” is planned, not running",
                            plan.jira.name, plan.jira.name
                        )
                    } else {
                        format!(
                            "“{name}” runs here but not in Jira; a project here runs one sprint at a time, so “{}” is planned, not running",
                            plan.jira.name
                        )
                    });
                }
                None => running = Some((plan.id, plan.jira.name.clone(), true)),
                _ => {}
            }
        }

        let mut rows = Vec::new();

        for plan in plans.iter_mut() {
            let mut name = plan.local.name.clone();

            if plan.apply {
                // The services start and complete sprints at the present moment; a sprint that
                // ran in Jira keeps Jira's state and dates, so they are written as they were.
                let written = plan.jira.written(&plan.state);

                tx.execute(
                    "UPDATE sprint SET name = ?1, goal = ?2, state = ?3, start_date = ?4, end_date = ?5, completed_at = ?6 WHERE id = ?7",
                    (&written.name, &written.goal, &written.state, &written.start, &written.end, &written.completed, plan.id),
                )?;
                tx.execute(
                    "UPDATE jira_sprint SET snapshot = ?1 WHERE project_id = ?2 AND remote_id = ?3",
                    (serde_json::to_string(&SprintSnapshot { written, remote_state: plan.jira.state.clone() })?, self.project_id, plan.remote_id),
                )?;
                name = plan.jira.name.clone();

                // Jira moves what was not done out of a completed sprint, and says so on none
                // of the issues: they are read once more.
                if self.merging && plan.state == "closed" && plan.local.state != "closed" {
                    let left: Vec<Id> = query_all(
                        tx,
                        "SELECT i.id FROM issue i JOIN jira_issue j ON j.issue_id = i.id JOIN status s ON s.id = i.status_id
                         WHERE i.sprint_id = ?1 AND s.category != 'done'",
                        [plan.id],
                        |row| row.get(0),
                    )?;

                    for id in left {
                        tx.execute("UPDATE jira_issue SET remote_updated = NULL WHERE issue_id = ?1", [id])?;
                        write_back::mark(tx, id, false)?;
                    }
                }

                // A sprint that ran here is planned only when Jira has it planned and won, or
                // because another sprint runs here; either way the report says it.
                if plan.local.state == "active" && plan.state == "future" {
                    plan.note
                        .get_or_insert_with(|| format!("Sprint “{}” ran here before the import and is planned now, as Jira has it", plan.local.name));
                }
            } else if plan.snapshot.is_none() {
                if self.merging {
                    write_back::note_problem(
                        tx,
                        self.project_id,
                        None,
                        &format!("sprint:{}", plan.id),
                        &format!("Sprint “{name}” differs from Jira's; make them the same on either side"),
                    )?;
                }

                plan.note
                    .get_or_insert_with(|| format!("Sprint “{name}” differs from Jira and may have been planned here; it was left as it is here"));
            } else if plan.snapshot.as_ref().is_some_and(|snapshot| snapshot.remote() != plan.jira) {
                plan.note.get_or_insert_with(|| format!("Sprint “{name}” was changed here and in Jira; it was left as it is here"));
            }

            if let Some(note) = &plan.note {
                self.note(note.clone());
            }

            rows.push((plan.id, name));
        }

        Ok(rows)
    }

    /// The sprint here that stands for one of Jira's, and whether the import made it just now,
    /// so that nothing can have been planned in it here since. In a project that existed before,
    /// a sprint of the same name is the same sprint; it may have been planned here, so it is
    /// treated like any row the import remembers nothing of.
    fn sprint_row(&mut self, tx: &Tx, sprint: &RemoteSprint, name: &str) -> ApiResult<(Id, bool)> {
        let mapped: Option<Id> =
            query_one(tx, "SELECT sprint_id FROM jira_sprint WHERE project_id = ?1 AND remote_id = ?2", (self.project_id, &sprint.id), |row| {
                row.get(0)
            })?;

        if let Some(id) = mapped {
            return Ok((id, false));
        }

        let same_name: Option<Id> = query_one(
            tx,
            "SELECT id FROM sprint WHERE project_id = ?1 AND name = ?2 AND id NOT IN (SELECT sprint_id FROM jira_sprint WHERE project_id = ?1)",
            (self.project_id, &name),
            |row| row.get(0),
        )?;
        let created = same_name.is_none();
        let id = match same_name {
            Some(id) => id,
            None => {
                self.report.sprints += 1;

                create_sprint(tx, &self.access(), &SprintInput { name: Some(name.to_string()), ..Default::default() })?.id
            }
        };

        tx.execute("INSERT INTO jira_sprint (project_id, remote_id, sprint_id) VALUES (?1, ?2, ?3)", (self.project_id, &sprint.id, id))?;

        Ok((id, created))
    }

    fn sprint(&mut self, tx: &Tx, remote_id: &str) -> ApiResult<Option<(Id, String)>> {
        if let Some(found) = self.cache.sprints.get(remote_id) {
            return Ok(found.clone());
        }

        let mapped: Option<(Id, String)> = query_one(
            tx,
            "SELECT s.id, s.name FROM jira_sprint j JOIN sprint s ON s.id = j.sprint_id WHERE j.project_id = ?1 AND j.remote_id = ?2",
            (self.project_id, remote_id),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let found = match (mapped, self.sprint_info.get(remote_id).cloned()) {
            (Some(found), _) => Some(found),
            (None, Some(info)) if structure::is_deleted(tx, self.project_id, &format!("sprint:{}", info.id))? => None,
            // A sprint of another board that the issue has been in.
            (None, Some(info)) => Some(self.ensure_sprint(tx, &info)?),
            (None, None) => None,
        };

        self.cache.sprints.insert(remote_id.to_string(), found.clone());

        Ok(found)
    }

    /// When the sprint was completed, if it has been.
    fn closed_at(&self, remote_id: &str) -> Option<String> {
        let sprint = self.sprint_info.get(remote_id).filter(|sprint| sprint.state == "closed")?;

        sprint.completed.clone().or(sprint.end.clone())
    }

    /// Converts a page of issues (in parallel) and writes it in one transaction. An issue
    /// that cannot be stored is rolled back on its own and reported; the others go through.
    fn store_page(&mut self, app: &App, issues: &[RemoteIssue]) -> ApiResult<()> {
        let converted: Vec<Converted> = issues.par_iter().map(Converted::of).collect();

        let written = app.write(Actor::system(LABEL), |tx| {
            // The page took a while to read, its files longer: its organization may have been
            // suspended, or asked to be deleted, meanwhile, and then none of it is stored.
            org_deletion::refuse_if_frozen(tx, self.admin.org)?;
            self.keep(tx)?;

            for (issue, converted) in issues.iter().zip(&converted) {
                self.store_one(app, tx, issue, converted)?;
            }

            // With the page: an import that stops here finds these issues unchanged the next
            // time, and their links would never be read again.
            self.links = self.write_links(tx)?;

            jobs::progress(tx, self.job_id, JiraJobStep::Issues, self.total, self.processed, &self.report)
        });

        // What was not written is downloaded again by the next read that wants it.
        self.fetched.clear();

        written
    }

    /// Writes a page of issues read through `client`, with the files Jira has of them that are not
    /// here yet, downloaded first: never while the database is held for writing. A page whose files
    /// would take more than `FILE_BYTES_AT_ONCE` is written in parts.
    fn store_fetching(&mut self, app: &App, client: &Client, issues: &[RemoteIssue]) -> ApiResult<()> {
        let stored = (|| {
            let mut rest = issues;

            while !rest.is_empty() {
                let ready = self.fetch_files(app, client, rest)?;

                self.store_page(app, &rest[..ready])?;

                for issue in &rest[..ready] {
                    self.bring_waiting(app, client, issue)?;
                }

                rest = &rest[ready..];
            }

            Ok(())
        })();

        self.waiting.clear();

        stored
    }

    /// Brings the files of an issue just written that were put off for want of room in memory
    /// (`Fetched::Later`), as many at a time as `FILE_BYTES_AT_ONCE` holds, each in a write of its
    /// own. Only those: what became of the issue's other files is known already.
    fn bring_waiting(&mut self, app: &App, client: &Client, issue: &RemoteIssue) -> ApiResult<()> {
        while self.waiting.contains_key(&issue.number) {
            self.fetch_files(app, client, std::slice::from_ref(issue))?;
            self.waiting.remove(&issue.number);

            let brought = app.write(Actor::system(LABEL), |tx| {
                // As with a page: these took a while to download, after the issue was stored.
                org_deletion::refuse_if_frozen(tx, self.admin.org)?;

                let brought = self.bring_files(app, tx, issue)?;

                if brought {
                    self.announce(tx, issue.number)?;
                }

                // The issue went through already: what was put off now has it read again.
                if self.put_off.remove(&issue.number) {
                    self.wait(tx, &issue.key, FILES_PUT_OFF, None)?;
                }

                Ok(brought)
            });

            self.put_off.remove(&issue.number);

            self.fetched.clear();

            if brought.is_err() {
                self.waiting.remove(&issue.number);
            }

            brought?;
        }

        Ok(())
    }

    /// Downloads the files Jira has of the first of `issues` that are not here yet, as many issues'
    /// as `FILE_BYTES_AT_ONCE` holds. Answers how many issues that is: one at least, whose files
    /// past what memory holds are put off (`Fetched::Later`). What cannot be here is not downloaded
    /// at all: a file Jira says is larger than an issue takes, or than the organization has room
    /// for. Nor is one that may be on its way from here, whose answer was lost: the write takes it
    /// for what was sent (`arrived`). Of an issue with files put off, only those are wanted.
    fn fetch_files(&mut self, app: &App, client: &Client, issues: &[RemoteIssue]) -> ApiResult<usize> {
        let wanted: Vec<Vec<RemoteAttachment>> = app.read(|connection| {
            issues
                .iter()
                .map(|issue| {
                    let waiting = self.waiting.get(&issue.number);
                    let files: Vec<&RemoteAttachment> = issue
                        .attachments
                        .iter()
                        .filter(|file| !file.id.is_empty() && waiting.is_none_or(|ids| ids.contains(&file.id)))
                        .collect();

                    if files.is_empty() {
                        return Ok(Vec::new());
                    }

                    let local: Option<Id> = query_one(
                        connection,
                        "SELECT id FROM issue WHERE project_id = ?1 AND number = ?2",
                        (self.project_id, issue.number),
                        |row| row.get(0),
                    )?;
                    // What the write will not take is not downloaded: an issue deleted here, or
                    // one that has the key here and did not come from Jira.
                    let Some(id) = local else {
                        if structure::is_deleted(connection, self.project_id, &issue.key)? {
                            return Ok(Vec::new());
                        }

                        return Ok(files.into_iter().cloned().collect());
                    };
                    let from_jira: Option<i64> = query_one(connection, "SELECT 1 FROM jira_issue WHERE issue_id = ?1", [id], |row| row.get(0))?;

                    if from_jira.is_none() {
                        return Ok(Vec::new());
                    }

                    let known: HashSet<String> =
                        query_all(connection, "SELECT remote_id FROM jira_item WHERE issue_id = ?1 AND kind = 'attachment'", [id], |row| row.get(0))?
                            .into_iter()
                            .collect();
                    let sending: Vec<(Id, String)> = query_all(
                        connection,
                        "SELECT local_id, remote_id FROM jira_item WHERE issue_id = ?1 AND kind = 'attachment' AND remote_id LIKE 'sending:%'",
                        [id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;
                    let here: HashMap<Id, (String, i64)> =
                        query_all(connection, "SELECT id, filename, size FROM attachment WHERE issue_id = ?1", [id], |row| {
                            Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
                        })?
                        .into_iter()
                        .collect();
                    let on_its_way = |file: &RemoteAttachment| {
                        let sent_as = remote::file_fingerprint(&file.filename, file.size.unwrap_or(-1));

                        self.account.is_some()
                            && sending.iter().any(|(local_id, marker)| {
                                marker.ends_with(&format!(":{sent_as}"))
                                    || here.get(local_id).is_some_and(|(filename, size)| {
                                        file_name(filename) == file.filename && file.size.is_none_or(|known| known == *size)
                                    })
                            })
                    };

                    Ok(files.into_iter().filter(|file| !known.contains(&file.id) && !on_its_way(file)).cloned().collect())
                })
                .collect()
        })?;

        if wanted.iter().all(Vec::is_empty) {
            return Ok(issues.len());
        }

        let mut room = app.read(|connection| storage::room(connection, app, self.admin.org))?;
        let mut held = 0;

        // A read a person started asks again with each page: they can cancel it.
        if self.file_time.is_none() {
            self.unanswered = None;
        }

        for (index, files) in wanted.iter().enumerate() {
            // One whose size Jira does not say may be as large as a file can be.
            let coming: usize = files.iter().map(|file| file.size.map_or(MAX_ATTACHMENT_BYTES, |_| declared(file)).min(MAX_ATTACHMENT_BYTES)).sum();

            if index > 0 && held > 0 && held + coming > FILE_BYTES_AT_ONCE {
                return Ok(index);
            }

            for file in files {
                // Once Jira stops answering, it is not asked for the rest: each would wait as long.
                if self.unanswered.is_none() && app.read(|connection| jobs::cancel_requested(connection, self.admin.org, self.job_id))? {
                    self.unanswered = Some(CANCELLED.to_string());
                }

                let within = self.file_time;

                if self.unanswered.is_none() && within == Some(Duration::ZERO) {
                    self.unanswered = Some(OUT_OF_TIME.to_string());
                }

                // One whose size Jira does not say may be as large as a file can be.
                let estimate = file.size.map_or(MAX_ATTACHMENT_BYTES, |_| declared(file)).min(MAX_ATTACHMENT_BYTES);
                let fetched = if declared(file) > MAX_ATTACHMENT_BYTES {
                    Fetched::TooLarge
                } else if declared(file) as u64 > room {
                    Fetched::NoRoom
                } else if let Some(message) = &self.unanswered {
                    Fetched::PutOff(message.clone())
                } else if held > 0 && held + estimate > FILE_BYTES_AT_ONCE {
                    Fetched::Later
                } else {
                    let started = Instant::now();
                    let content = client.attachment_content(file, MAX_ATTACHMENT_BYTES, within);

                    if let Some(left) = &mut self.file_time {
                        *left = left.saturating_sub(started.elapsed());
                    }

                    match content {
                        // Not the file Jira listed: a login page, say, on a redirect within the site.
                        Ok(Some(bytes)) if file.size.is_some_and(|size| size != bytes.len() as i64) => Fetched::Failed(NOT_THE_FILE.to_string()),
                        Ok(Some(bytes)) if bytes.len() as u64 > room => Fetched::NoRoom,
                        Ok(Some(bytes)) => {
                            room -= bytes.len() as u64;
                            held += bytes.len();
                            Fetched::Bytes(bytes)
                        }
                        Ok(None) => Fetched::TooLarge,
                        Err(error) if error.code == NOT_ANSWERED => {
                            self.unanswered = Some(error.message.clone());

                            Fetched::PutOff(error.message)
                        }
                        // This one broke off: the next may come, and this one may next time.
                        Err(error) if error.code == client::BROKE_OFF => Fetched::PutOff(error.message),
                        Err(error) => Fetched::Failed(error.message),
                    }
                };

                self.fetched.insert(file.id.clone(), fetched);
            }
        }

        Ok(issues.len())
    }

    fn marks(&self) -> Marks {
        let report = &self.report;

        Marks {
            users_created: report.users_created.len(),
            unmapped: report.unmapped.len(),
            counters: [report.comments, report.worklogs, report.changes, report.sprints, report.versions, report.components, report.users_matched],
            deferred: self.deferred.len(),
            incomplete: self.incomplete.len(),
            links: self.links.len(),
        }
    }

    fn rewind(&mut self, marks: Marks) {
        let report = &mut self.report;

        report.users_created.truncate(marks.users_created);
        report.unmapped.truncate(marks.unmapped);
        [report.comments, report.worklogs, report.changes, report.sprints, report.versions, report.components, report.users_matched] = marks.counters;
        self.deferred.truncate(marks.deferred);
        self.incomplete.truncate(marks.incomplete);
        self.links.truncate(marks.links);
        self.matched.clear();
        self.cache = Cache::default();
    }

    /// Tells the open pages that an issue is not what they show any more. Only once it is stored
    /// for good: what is rolled back must not be announced.
    fn announce(&self, tx: &Tx, number: i64) -> ApiResult<()> {
        let id: Option<Id> =
            query_one(tx, "SELECT id FROM issue WHERE project_id = ?1 AND number = ?2", (self.project_id, number), |row| row.get(0))?;

        match id {
            Some(id) => {
                tx.emit(ISSUE_READ_EVENT, Some(self.project_id), Some(id), serde_json::json!({ "key": format!("{}-{number}", self.project_key) }))
            }
            None => Ok(()),
        }
    }

    fn store_one(&mut self, app: &App, tx: &Tx, issue: &RemoteIssue, converted: &Converted) -> ApiResult<()> {
        let marks = self.marks();
        let marks_deferred = marks.deferred;

        tx.execute_batch("SAVEPOINT jira_issue")?;

        let mut brought = false;
        // Jira's files come also to an issue Jira left alone since it was read, and to one edited
        // here, whose fields are not overwritten: a file is added, never put in place of anything.
        let outcome = self.store_issue(tx, issue, converted).and_then(|outcome| match outcome {
            Outcome::Created | Outcome::Updated | Outcome::Unchanged | Outcome::Skipped(EDITED_HERE) => {
                brought = self.bring_files(app, tx, issue)?;

                Ok(outcome)
            }
            outcome => Ok(outcome),
        });

        match &outcome {
            Ok(Outcome::Created | Outcome::Updated) => {
                tx.execute_batch("RELEASE jira_issue")?;
                self.announce(tx, issue.number)?;
            }
            Ok(_) if brought => {
                tx.execute_batch("RELEASE jira_issue")?;
                self.announce(tx, issue.number)?;
            }
            Ok(_) => tx.execute_batch("RELEASE jira_issue")?,
            Err(_) => {
                tx.execute_batch("ROLLBACK TO jira_issue; RELEASE jira_issue")?;
                self.rewind(marks);
                // What was put off for it would go to an issue whose write did not happen.
                self.waiting.remove(&issue.number);
            }
        }

        let put_off = self.put_off.remove(&issue.number);

        // Why the issue is not whole, when it is not: what the report says of it, and what the
        // next import is to do.
        //
        // Jira's version of the issue goes with what waits only when its fields were written now.
        // Of one that was skipped, or failed here, no version was stored: were Jira's passed for
        // stored, the next import would find the issue unchanged, make it whole with Jira's
        // answer and forget that Jira's change was never applied.
        let left = match &outcome {
            Ok(Outcome::Created) => {
                self.report.created += 1;
                issue.missing.map(|missing| Left::Again(lacking(missing).to_string())).unwrap_or(Left::Nothing)
            }
            Ok(Outcome::Updated) => {
                self.report.updated += 1;
                issue.missing.map(|missing| Left::Again(lacking(missing).to_string())).unwrap_or(Left::Nothing)
            }
            Ok(Outcome::Unchanged) => {
                self.report.unchanged += 1;
                Left::Nothing
            }
            Ok(Outcome::Waits) => {
                self.report.unchanged += 1;
                Left::AsItWas
            }
            Ok(Outcome::Skipped(reason)) => {
                self.report.skipped.push(JiraNote { key: issue.key.clone(), reason: reason.to_string() });
                Left::Again(reason.to_string())
            }
            Err(error) => {
                self.report.failed.push(JiraNote { key: issue.key.clone(), reason: error.message.clone() });
                Left::Again(error.message.clone())
            }
        };
        let written = matches!(outcome, Ok(Outcome::Created | Outcome::Updated));
        // Until `relations` has given it its parent, it waits for it: the import may stop first.
        let deferred = self.deferred.len() > marks_deferred;
        let left = match left {
            Left::Nothing if deferred => Left::Again(PARENT_MISSING.to_string()),
            Left::Nothing if put_off => Left::Again(FILES_PUT_OFF.to_string()),
            left => left,
        };

        // What did not come through whole is read again by the next import, on its own: the
        // mark goes on.
        match left {
            Left::Nothing => self.through(tx, &issue.key)?,
            Left::Again(reason) => {
                self.wait(tx, &issue.key, &reason, (written && (issue.missing.is_some() || deferred)).then_some(&issue.updated))?
            }
            // A try all the same: what never gets further must not be read first every time.
            Left::AsItWas => {
                tx.execute(
                    "UPDATE jira_pending SET tried_at = ?3, missing = 0 WHERE project_id = ?1 AND remote_key = ?2",
                    (self.project_id, &issue.key, &tx.now),
                )?;
            }
        }

        if deferred {
            self.awaits_parent(tx, &issue.key, true)?;
        }

        self.processed += 1;

        if let Some(at) = remote::moment(&issue.updated).filter(|_| !issue.updated_raw.is_empty()) {
            if self.newest.as_ref().is_none_or(|(newest, _)| *newest < at) {
                self.newest = Some((at, issue.updated_raw.clone()));
            }
        }

        Ok(())
    }

    /// Brings the files Jira has of an issue just stored that are not here yet, as downloaded before
    /// the write, and lists under its description those that stay in Jira. A file put off for
    /// another write is not listed, nor noted: it is yet to come. Says whether the issue changed
    /// here.
    fn bring_files(&mut self, app: &App, tx: &Tx, issue: &RemoteIssue) -> ApiResult<bool> {
        let local: Option<Id> =
            query_one(tx, "SELECT id FROM issue WHERE project_id = ?1 AND number = ?2", (self.project_id, issue.number), |row| row.get(0))?;
        let Some(id) = local else { return Ok(false) };
        let account = self.account.clone().map(|account| RemoteUser { account, ..Default::default() });
        let known_ids = |tx: &Tx| -> ApiResult<HashSet<String>> {
            Ok(query_all(tx, "SELECT remote_id FROM jira_item WHERE issue_id = ?1 AND kind = 'attachment'", [id], |row| row.get(0))?
                .into_iter()
                .collect())
        };

        // Files that went from here, whose answer was lost: they are here already.
        for file in &issue.attachments {
            if file.id.is_empty() || known_ids(tx)?.contains(&file.id) {
                continue;
            }

            let is_it = |local_id: Id| -> ApiResult<bool> {
                let known: Option<(String, i64)> =
                    query_one(tx, "SELECT filename, size FROM attachment WHERE id = ?1", [local_id], |row| Ok((row.get(0)?, row.get(1)?)))?;

                Ok(known.is_some_and(|(filename, size)| file_name(&filename) == file.filename && file.size.is_none_or(|known| known == size)))
            };
            let sent_as = remote::file_fingerprint(&file.filename, file.size.unwrap_or(-1));

            self.arrived(tx, id, "attachment", &file.id, account.as_ref(), &sent_as, is_it, None)?;
        }

        let known = known_ids(tx)?;
        let mut brought = false;

        for file in issue.attachments.iter().filter(|file| !file.id.is_empty() && !known.contains(&file.id)) {
            let name = file.filename.clone();

            match self.fetched.remove(&file.id) {
                Some(Fetched::Bytes(bytes)) => match self.attach(app, tx, id, file, &bytes) {
                    Ok(()) => brought = true,
                    Err(error) if error.code == "storage_quota" => {
                        self.note(format!("{}: “{name}” stays in Jira: the organization's storage quota is used up", issue.key))
                    }
                    Err(error) if error.code == "disk_reserve" => {
                        self.note(format!("{}: “{name}” stays in Jira: the server is short of disk space", issue.key))
                    }
                    Err(error) => self.note(format!("{}: “{name}” stays in Jira: it could not be brought here ({})", issue.key, error.message)),
                },
                Some(Fetched::TooLarge) => self.note(format!("{}: “{name}” stays in Jira: it is larger than 25 MB", issue.key)),
                Some(Fetched::NoRoom) => self.note(format!("{}: “{name}” stays in Jira: the organization's storage quota is used up", issue.key)),
                Some(Fetched::Failed(message)) => self.note(format!("{}: “{name}” stays in Jira: it could not be brought here ({message})", issue.key)),
                Some(Fetched::PutOff(message)) => {
                    self.note(format!("{}: “{name}” comes from Jira with a later read: it could not be brought now ({message})", issue.key));
                    self.put_off.insert(issue.number);
                }
                Some(Fetched::Later) => {
                    self.waiting.entry(issue.number).or_default().insert(file.id.clone());
                }
                // Not downloaded: read from a file, or Jira's answer came another way.
                None => {}
            }
        }

        // What is here, or was and was deleted here, is not listed; nor what is yet to come.
        let here = known_ids(tx)?;
        let waiting = self.waiting.get(&issue.number);
        let left: Vec<&RemoteAttachment> =
            issue.attachments.iter().filter(|file| !here.contains(&file.id) && waiting.is_none_or(|ids| !ids.contains(&file.id))).collect();
        let listed = self.place_files(tx, id, &self.files_section(&left))?;

        Ok(brought || listed)
    }

    /// Stores a file of Jira's as an attachment of the issue, known from then on as Jira's. Checked
    /// and counted as a file added here (`store_attachment`); the issue's time, history and the
    /// journal are Jira's, as with everything an import writes.
    fn attach(&self, app: &App, tx: &Tx, issue_id: Id, file: &RemoteAttachment, bytes: &[u8]) -> ApiResult<()> {
        let mime = if file.mime.trim().is_empty() { "application/octet-stream" } else { file.mime.trim() };
        let attachment = store_attachment(app, tx, issue_id, &file.filename, mime, bytes)?;

        tx.execute(
            "INSERT OR REPLACE INTO jira_item (issue_id, kind, remote_id, local_id) VALUES (?1, 'attachment', ?2, ?3)",
            (issue_id, &file.id, attachment.id),
        )?;

        Ok(())
    }

    /// The list of Jira's files that are not here, as the import puts it under a description:
    /// each with a link to it on the site, where Jira gave one.
    fn files_section(&self, files: &[&RemoteAttachment]) -> String {
        if files.is_empty() {
            return String::new();
        }

        let lines: Vec<String> = files
            .iter()
            .map(|file| {
                let size = file.size.map(|bytes| format!(" ({})", file_size(bytes))).unwrap_or_default();
                let name = file.filename.replace(['[', ']'], "");
                let url = site_link(&file.url, &self.api_base, &self.base_url);

                if url.is_empty() {
                    format!("- {name}{size}")
                } else {
                    format!("- [{name}]({}){size}", url.replace(' ', "%20").replace(')', "%29"))
                }
            })
            .collect();

        format!("{FILES_HEADING}\n\n{}", lines.join("\n"))
    }

    /// Puts `section` under the description of an issue in place of the list the import put there
    /// before, or takes that list away when `section` is empty. Only the lines the import wrote are
    /// replaced, never what a person wrote (`split_files`): an item a person added to the list is put
    /// with the text above it, which is what goes to Jira. A description edited here gets one too:
    /// the list is the import's, and is never sent to Jira nor taken for an edit. The issue counts as
    /// edited here afterwards only if it did before. Says whether the description changed.
    fn place_files(&self, tx: &Tx, id: Id, section: &str) -> ApiResult<bool> {
        let description: String = tx.query_row("SELECT description FROM issue WHERE id = ?1", [id], |row| row.get(0))?;
        let (text, listed) = split_files(&description);
        let wanted = match (listed, section.is_empty()) {
            (false, true) => return Ok(false),
            (_, true) => text.to_string(),
            (_, false) => format!("{text}\n\n{section}").trim().to_string(),
        };

        if wanted == description {
            return Ok(false);
        }

        let stored: Option<String> = query_one(tx, "SELECT fingerprint FROM jira_issue WHERE issue_id = ?1", [id], |row| row.get(0))?;
        let unedited = stored.is_some_and(|stored| stored == fingerprint(tx, id).unwrap_or_default());

        tx.execute("UPDATE issue SET description = ?1 WHERE id = ?2", (&wanted, id))?;

        if unedited {
            tx.execute("UPDATE jira_issue SET fingerprint = ?1 WHERE issue_id = ?2", (fingerprint(tx, id)?, id))?;
        }

        reindex_issue(tx, id)?;

        Ok(true)
    }

    /// Whether Jira changed a comment of the issue since it was last read here.
    fn comments_changed(&self, tx: &Tx, issue_id: Id, issue: &RemoteIssue) -> ApiResult<bool> {
        for comment in issue.comments.iter().filter(|comment| !comment.body.to_markdown().trim().is_empty()) {
            let seen: Option<Option<String>> = query_one(
                tx,
                "SELECT remote_updated FROM jira_item WHERE issue_id = ?1 AND kind = 'comment' AND remote_id = ?2",
                (issue_id, &comment.id),
                |row| row.get(0),
            )?;

            if seen.flatten().as_deref() != Some(comment.updated.as_str()) {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Whether an import was running at `at`. What one wrote then is no edit made here.
    fn during_import(&self, tx: &Tx, at: &str) -> ApiResult<bool> {
        let running: Option<Id> = query_one(
            tx,
            "SELECT id FROM jira_job WHERE ?1 BETWEEN created_at AND coalesce(finished_at, created_at) AND project_id = ?2 AND org_id = ?3 LIMIT 1",
            (at, self.project_id, self.admin.org),
            |row| row.get(0),
        )?;

        Ok(running.is_some())
    }

    /// The issue's history as entries to write, the sprint it ends up in, and since when it
    /// has been in its status.
    fn timeline(&mut self, tx: &Tx, issue: &RemoteIssue, status: &LocalStatus, local: Option<Id>) -> ApiResult<Timeline> {
        let done = status.category == StatusCategory::Done;
        let mut steps: Vec<Step> = Vec::new();
        // Every change of status: when, and whether the issue was done after it.
        let mut moves: Vec<(String, bool)> = Vec::new();
        let mut initially_done = false;
        let mut sprint_changes: Vec<(&RemoteHistory, Option<String>, Option<String>)> = Vec::new();

        for entry in &issue.history {
            for item in &entry.items {
                let field = item.field.to_lowercase();

                if field == "status" {
                    let (Some(from), Some(to)) = (&item.from_text, &item.to_text) else { continue };
                    let named = |id: &Option<String>, text: &String| id.as_ref().and_then(|id| self.status_ids.get(id)).unwrap_or(text).clone();
                    let (from, to) = (named(&item.from, from), named(&item.to, to));
                    let (old, new) = (self.status(tx, &from)?, self.status(tx, &to)?);

                    if moves.is_empty() {
                        initially_done = old.category == StatusCategory::Done;
                    }

                    moves.push((entry.created.clone(), new.category == StatusCategory::Done));

                    if old.id != new.id {
                        steps.push(Step::reference(
                            entry.id,
                            &entry.created,
                            entry.author.clone(),
                            "status",
                            Some((old.id, old.name)),
                            Some((new.id, new.name)),
                        ));
                    }
                } else if field == "sprint" {
                    sprint_changes.push((entry, last_id(&item.from), last_id(&item.to)));
                } else if field == "assignee" {
                    let mut side = |account: &Option<String>, name: &Option<String>| -> ApiResult<(Option<String>, Option<String>)> {
                        let Some(account) = account else { return Ok((name.clone(), None)) };
                        let person = RemoteUser { account: account.clone(), name: name.clone().unwrap_or_else(|| account.clone()), email: None };
                        let id = self.user(tx, &person)?;

                        Ok((Some(shown_name(tx, id, person.name)?), id.map(|id| id.to_string())))
                    };
                    let (old, old_ref) = side(&item.from, &item.from_text)?;
                    let (new, new_ref) = side(&item.to, &item.to_text)?;

                    if old != new || old_ref != new_ref {
                        steps.push(Step { old_ref, new_ref, ..Step::text(entry, "assignee", old, new) });
                    }
                } else if item.from_text != item.to_text {
                    let field = match field.as_str() {
                        _ if self.fields.is_points(item) => "points",
                        "summary" => "summary",
                        "priority" => "priority",
                        "issuetype" => "type",
                        "fix version" => "version",
                        _ => continue,
                    };
                    let short = |text: &Option<String>| text.as_deref().map(|text| truncate(text, 200));

                    steps.push(Step::text(entry, field, short(&item.from_text), short(&item.to_text)));
                }
            }
        }

        // Whether the issue was done at an instant: what decides if it stayed in a sprint
        // that was completed, or went back to the backlog.
        let finished = issue.resolved.clone().unwrap_or_else(|| issue.updated.clone());
        let done_at = |instant: &str| match moves.iter().take_while(|(at, _)| at.as_str() <= instant).last() {
            Some((_, done)) => *done,
            None if moves.is_empty() => done && finished.as_str() <= instant,
            None => initially_done,
        };

        let mut status_since = moves.last().map_or_else(|| issue.created.clone(), |(at, _)| at.clone());
        let mut resolved_at = initially_done.then(|| issue.created.clone());

        for (at, done) in &moves {
            match (resolved_at.is_some(), done) {
                (false, true) => resolved_at = Some(at.clone()),
                (true, false) => resolved_at = None,
                _ => {}
            }
        }

        if !self.has_history {
            // A file says where the issue is, not how it got there. One step from where it
            // was (the first status for a new issue) keeps the reports from showing work as
            // finished on the day it was created.
            let from: Option<(Id, String, String)> = match local {
                Some(id) => query_one(
                    tx,
                    "SELECT s.id, s.name, i.status_since FROM issue i JOIN status s ON s.id = i.status_id WHERE i.id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?,
                None => {
                    query_one(tx, "SELECT id, name, '' FROM status WHERE project_id = ?1 ORDER BY position, id LIMIT 1", [self.project_id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                }
            };

            match from {
                Some((id, name, _)) if id != status.id => {
                    let at = if done { finished.clone() } else { issue.updated.clone() };

                    steps.push(Step::reference(0, &at, None, "status", Some((id, name)), Some((status.id, status.name.clone()))));
                    status_since = at;
                }
                Some((_, _, since)) if !since.is_empty() => status_since = since,
                _ => {}
            }

            resolved_at = None;
        }

        let resolved_at = done.then(|| resolved_at.or(issue.resolved.clone()).unwrap_or_else(|| status_since.clone()));

        // Sprints. Jira lists every sprint an issue has been in and never says "the sprint
        // ended and this went back to the backlog"; here an issue is in one sprint or none.
        let field = pick(&issue.sprints).map(|sprint| sprint.id.clone());
        let mut current = match sprint_changes.first() {
            Some((_, from, _)) => from.clone(),
            None => field.clone(),
        };
        let mut moved: Vec<SprintMove> = Vec::new();
        let left_behind = |importer: &Self, sprint: &Option<String>, before: Option<&str>| {
            sprint
                .as_deref()
                .and_then(|id| importer.closed_at(id))
                .filter(|closed| before.is_none_or(|before| closed.as_str() < before) && !done_at(closed))
        };

        for (entry, _, to) in &sprint_changes {
            if *to == current {
                continue;
            }

            if let Some(closed) = left_behind(self, &current, Some(&entry.created)) {
                moved.push((0, closed, None, current.take(), None));
            }

            if *to != current {
                moved.push((entry.id, entry.created.clone(), entry.author.clone(), current.clone(), to.clone()));
                current = to.clone();
            }
        }

        if current != field {
            moved.push((0, issue.updated.clone(), None, current.clone(), field.clone()));
            current = field;
        }

        if let Some(closed) = left_behind(self, &current, None) {
            moved.push((0, closed, None, current.take(), None));
        }

        for (history, at, author, old, new) in moved {
            let old = match old {
                Some(id) => self.sprint(tx, &id)?,
                None => None,
            };
            let new = match new {
                Some(id) => self.sprint(tx, &id)?,
                None => None,
            };

            if old.as_ref().map(|(id, _)| id) != new.as_ref().map(|(id, _)| id) {
                steps.push(Step::reference(history, &at, author, "sprint", old, new));
            }
        }

        let sprint = match current {
            Some(id) => self.sprint(tx, &id)?,
            None => None,
        };

        steps.sort_by(|left, right| left.at.cmp(&right.at));

        Ok(Timeline { steps, sprint, status_since, resolved_at })
    }

    fn store_issue(&mut self, tx: &Tx, issue: &RemoteIssue, converted: &Converted) -> ApiResult<Outcome> {
        let local: Option<Id> =
            query_one(tx, "SELECT id FROM issue WHERE project_id = ?1 AND number = ?2", (self.project_id, issue.number), |row| row.get(0))?;
        let known: Option<Known> = match local {
            Some(id) => {
                query_one(tx, "SELECT remote_updated, fingerprint, last_history, history_through FROM jira_issue WHERE issue_id = ?1", [id], |row| {
                    Ok(Known { remote_updated: row.get(0)?, fingerprint: row.get(1)?, last_history: row.get(2)?, history_through: row.get(3)? })
                })?
            }
            None => None,
        };

        let mut edited_since = false;

        match (local, &known) {
            // Deleted here: it is kept in Jira, and nothing of it comes back, whether the project's
            // changes go to Jira or it only reads Jira.
            (None, _) if structure::is_deleted(tx, self.project_id, &issue.key)? => return Ok(Outcome::Waits),
            (None, _) if self.merging => {
                // Being created from here, or it may be: whoever creates it writes it down.
                let creating: Option<i64> = query_one(
                    tx,
                    "SELECT 1 FROM jira_creation WHERE project_id = ?1 AND (remote_key IS NULL OR remote_key = ?2)",
                    (self.project_id, &issue.key),
                    |row| row.get(0),
                )?;

                if creating.is_some() {
                    return Ok(Outcome::Skipped("An issue is being created in Jira from here right now; this one comes with the next import"));
                }
            }
            // Not even with `overwrite_local`: that lets Jira win over an edit of an issue the
            // import brought, and this one never was one of them.
            (Some(_), None) => return Ok(Outcome::Skipped("An issue with this key already exists here and did not come from Jira")),
            (Some(id), Some(known)) => {
                let edited = fingerprint(tx, id)? != known.fingerprint;
                edited_since = edited;
                // Jira's version of the issue as it was last stored here, whole or not.
                let incomplete_version = self.stored_incomplete(tx, &issue.key)?;
                let stored = match &known.remote_updated {
                    Some(stored) => Some(stored.as_str()),
                    None => incomplete_version.as_deref(),
                };

                // Only Jira's answers are compared as versions, and only with Jira's own.
                if self.has_history && older(stored, &issue.updated) {
                    return Ok(Outcome::Waits);
                }

                // A file's times do not say their zone, so whether it is newer than what Jira's
                // import left is only sure past the largest offset there is.
                if !self.has_history {
                    if let Some((kept, moment)) = stored.and_then(dated).zip(remote::moment(&issue.updated)) {
                        if moment != kept && moment - kept <= chrono::Duration::hours(LARGEST_OFFSET_HOURS) {
                            return Ok(Outcome::Skipped(NOT_NEWER));
                        }
                    }
                }

                // Jira's are compared as Jira wrote them. A file's by the moment its time reads
                // as: one kept from Jira may be the same, where Jira's clock keeps UTC.
                let changed = if self.has_history {
                    stored != Some(issue.updated.as_str())
                } else {
                    stored.and_then(remote::moment) != remote::moment(&issue.updated)
                };

                let incomplete = known.remote_updated.is_none();
                let overwrite = self.overwrite_local;

                // One that did not come through whole, and was edited here since, gets now what it
                // lacked then, and nothing else: Jira left it alone, so there is nothing of its
                // fields to apply, and what was edited here stays.
                if self.has_history && incomplete && !changed && edited && !overwrite && !self.merging {
                    return self.make_whole(tx, issue, converted, id, known);
                }

                // What both sides agree on is known from the first time they are put together.
                let never_compared = self.merging && Synced::load(tx, id)?.is_none();

                // With `overwrite_local` an issue Jira left alone is still read for the comments
                // it changed since they were read here.
                if !changed
                    && !incomplete
                    && !self.always
                    && !never_compared
                    && !(edited && overwrite)
                    && !(overwrite && self.comments_changed(tx, id, issue)?)
                {
                    return Ok(Outcome::Unchanged);
                }

                if edited && !overwrite && !self.merging {
                    return Ok(Outcome::Skipped(EDITED_HERE));
                }
            }
            _ => {}
        }

        for sprint in &issue.sprints {
            self.sprint_info.insert(sprint.id.clone(), sprint.clone());
        }

        let (type_id, level) = self.issue_type(tx, &issue.type_name)?;
        let status = self.status(tx, &issue.status_name)?;
        let timeline = self.timeline(tx, issue, &status, local)?;
        let mut parent_id = None;
        let mut waits_for_parent = false;

        if let Some(parent_key) = &issue.parent_key {
            match parse_issue_key(parent_key) {
                Some((project, number)) if project == self.project_key => {
                    let parent: Option<(Id, String)> = query_one(
                        tx,
                        "SELECT i.id, t.level FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.project_id = ?1 AND i.number = ?2",
                        (self.project_id, number),
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;

                    match parent {
                        Some((id, parent_level)) if fits(level, TypeLevel::parse(&parent_level).unwrap_or(TypeLevel::Standard)) => {
                            parent_id = Some(id)
                        }
                        Some(_) => self.note(format!(
                            "{}: {parent_key} cannot be its parent here (epics hold stories, tasks and bugs; those hold subtasks)",
                            issue.key
                        )),
                        // Deleted here: it has none here.
                        None if structure::is_deleted(tx, self.project_id, parent_key)? => {}
                        None => waits_for_parent = true,
                    }
                }
                _ => self.note(format!("{}: its parent {parent_key} is in another project", issue.key)),
            }
        }

        let mut component_ids = Vec::new();

        for name in &issue.components {
            component_ids.extend(self.component(tx, name, "")?);
        }

        let version_id = match issue.fix_versions.first() {
            Some(name) => self.version(tx, &RemoteVersion { name: name.clone(), ..Default::default() })?,
            None => None,
        };

        if issue.fix_versions.len() > 1 {
            self.note(format!("{}: it has {} fix versions; the first, “{}”, is kept", issue.key, issue.fix_versions.len(), issue.fix_versions[0]));
        }

        let assignee_id = match &issue.assignee {
            Some(person) => self.user(tx, person)?,
            None => None,
        };
        let reporter_id = match &issue.reporter {
            Some(person) => self.user(tx, person)?,
            None => None,
        };
        let priority = match &issue.priority {
            Some(name) => self.priorities.get(&fold(name)).copied().unwrap_or_else(|| default_priority(name, 0, 1)),
            None => DEFAULT_PRIORITY,
        };
        let points = issue.points.filter(|points| (0.0..=1000.0).contains(points));

        if issue.points.is_some() && points.is_none() {
            self.note(format!("{}: {} story points is outside what an estimate can be here", issue.key, issue.points.unwrap_or_default()));
        }

        // The files Jira has that are not here are listed under it by `bring_files`, afterwards.
        let description = converted.description.clone();

        let summary = issue.summary.split_whitespace().collect::<Vec<_>>().join(" ");
        let imported = ImportedIssue {
            project_id: self.project_id,
            number: issue.number,
            type_id,
            status_id: status.id,
            priority,
            summary: if summary.is_empty() { "(no summary)".to_string() } else { truncate(&summary, MAX_SUMMARY) },
            description,
            assignee_id,
            reporter_id,
            parent_id,
            sprint_id: timeline.sprint.as_ref().map(|(id, _)| *id),
            version_id,
            points,
            due_date: issue.due_date.clone(),
            estimate_minutes: issue.estimate_seconds.map(|seconds| (seconds + 30) / 60),
            labels: issue.labels.clone(),
            component_ids,
            created_at: issue.created.clone(),
            updated_at: issue.updated.clone(),
            status_since: timeline.status_since.clone(),
            resolved_at: timeline.resolved_at.clone(),
        };
        let before = match local {
            Some(id) => Some((snapshot(tx, id)?, Kept::of(tx, id)?)),
            None => None,
        };
        let id = import_issue(tx, &imported)?;
        let theirs = snapshot(tx, id)?;
        let mut synced = Synced::same(theirs.clone());
        let mut ahead = false;

        if let Some((ours, kept)) = before.filter(|_| self.merging && !self.overwrite_local) {
            let (base, unknown) = match Synced::load(tx, id)? {
                Some(base) => (base, false),
                None if edited_since => (Synced::default(), true),
                // What is here is what the last import left, of both sides.
                None => (Synced::same(ours.clone()), false),
            };
            let merged = merge(&base, &ours, &theirs, &self.agreed, unknown);

            self.restore(tx, id, &imported, &merged.state, &theirs, &kept)?;
            note_conflicts(tx, id, &merged.conflicts, &ours, &theirs)?;
            ahead = !merged.ahead.is_empty() || !merged.conflicts.is_empty();
            synced = merged.synced;

            for field in &merged.ignored {
                write_back::note_problem(tx, self.project_id, Some(id), field, "Jira accepted the change and did not make it")?;
            }

            // One that is just being sent is marked already.
            if !merged.ahead.is_empty() && !self.always {
                write_back::mark(tx, id, false)?;
            }
        } else if self.merging {
            note_conflicts(tx, id, &[], &theirs, &theirs)?;
        }

        let last_history = known.as_ref().map_or(0, |known| known.last_history);
        let history_through = known.as_ref().map_or(String::new(), |known| known.history_through.clone());
        let (newest_history, newest_step) = self.write_history(tx, issue, id, &timeline.steps, last_history, &history_through)?;
        let touched_comments = self.write_comments(tx, issue, converted, id)?;
        self.write_worklogs(tx, issue, converted, id)?;

        let (dropped, in_doubt) = if self.merging { self.drop_items(tx, issue, id)? } else { (false, false) };

        if touched_comments || dropped {
            reindex_issue(tx, id)?;
        }

        if self.merging {
            self.drop_links(tx, issue, id)?;
        }

        for link in &issue.links {
            let (kind, known_type) = link_kind(&link.type_name);
            let (source, target) =
                if link.outward { (issue.key.clone(), link.other_key.clone()) } else { (link.other_key.clone(), issue.key.clone()) };

            if !known_type {
                self.note(format!("Links of the type “{}” were imported as “relates to”", link.type_name));
            }

            self.links.push((source, target, kind));
        }

        let browse_url = if self.base_url.is_empty() { String::new() } else { format!("{}/browse/{}", self.base_url, issue.key) };

        // Until its parent is in, or all of it came through, the issue counts as not imported,
        // so that a run that stops half-way, or Jira, gets another go at it.
        let whole = issue.missing.is_none();
        let version = (whole && !waits_for_parent && !in_doubt).then(|| kept_version(self.has_history, &issue.updated));

        tx.execute(
            "INSERT INTO jira_issue (issue_id, remote_id, remote_key, self_url, browse_url, imported_at, remote_updated, fingerprint, last_history, history_through)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (issue_id) DO UPDATE SET remote_id = ?2, remote_key = ?3, self_url = ?4,
                 browse_url = CASE WHEN ?5 = '' THEN browse_url ELSE ?5 END, imported_at = ?6, remote_updated = ?7, fingerprint = ?8,
                 last_history = ?9, history_through = ?10",
            rusqlite::params![
                id,
                issue.id,
                issue.key,
                issue.self_url,
                browse_url,
                tx.now,
                version,
                // Something here Jira does not have: edited here, whatever it looks like.
                if ahead { String::new() } else { fingerprint(tx, id)? },
                newest_history,
                newest_step
            ],
        )?;

        if self.has_history {
            synced.store(tx, id)?;
        }

        if !whole && !self.incomplete.contains(&id) {
            self.incomplete.push(id);
        }

        if in_doubt {
            write_back::mark(tx, id, false)?;
        }

        if waits_for_parent {
            let parent_key = issue.parent_key.clone().unwrap_or_default();

            self.deferred.push(Deferred { id, key: issue.key.clone(), parent_key, updated: issue.updated.clone() });
        }

        Ok(if local.is_some() { Outcome::Updated } else { Outcome::Created })
    }

    /// The comments of an issue: those Jira has since it was last read here, and the new text of
    /// those Jira edited since. A comment deleted here stays deleted; one edited here keeps its
    /// text here, unless Jira is set to win. Says whether a text here changed.
    fn write_comments(&mut self, tx: &Tx, issue: &RemoteIssue, converted: &Converted, id: Id) -> ApiResult<bool> {
        let mut touched_comments = false;
        let mut kept = 0;

        for (comment, body) in issue.comments.iter().zip(&converted.comments) {
            // One that went out under another name came without it.
            let body = &write_back::unsigned(body);

            if body.trim().is_empty() {
                continue;
            }

            let before: Option<(Id, Option<String>, Option<String>)> = query_one(
                tx,
                "SELECT local_id, remote_updated, body_digest FROM jira_item WHERE issue_id = ?1 AND kind = 'comment' AND remote_id = ?2",
                (id, &comment.id),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;

            let Some((local_id, seen, digest)) = before else {
                let is_it = |local_id: Id| -> ApiResult<bool> {
                    let text: Option<String> = query_one(tx, "SELECT body FROM comment WHERE id = ?1", [local_id], |row| row.get(0))?;

                    Ok(text.is_some_and(|text| same_text(&text, body)))
                };

                let sent_as = comment.body.fingerprint();

                if self.arrived(tx, id, "comment", &comment.id, comment.author.as_ref(), &sent_as, is_it, Some(&comment.updated))? {
                    continue;
                }

                let author = self.actor(tx, comment.author.as_ref())?;
                let local_id = import_comment(tx, id, &author, body, &comment.created, &comment.updated)?;

                tx.execute(
                    "INSERT INTO jira_item (issue_id, kind, remote_id, local_id, remote_updated, body_digest) VALUES (?1, 'comment', ?2, ?3, ?4, ?5)",
                    (id, &comment.id, local_id, &comment.updated, body_digest(body)),
                )?;
                self.report.comments += 1;
                touched_comments = true;
                continue;
            };

            let local: Option<(String, String)> =
                query_one(tx, "SELECT body, updated_at FROM comment WHERE id = ?1 AND issue_id = ?2", (local_id, id), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;

            // Unchanged in Jira since it was read.
            if seen.as_deref() == Some(comment.updated.as_str()) {
                // A comment of an import that remembered no body gets its digest as soon as
                // its text is seen to be Jira's.
                if digest.is_none() && local.as_ref().is_some_and(|(text, _)| text == body) {
                    tx.execute(
                        "UPDATE jira_item SET body_digest = ?1 WHERE issue_id = ?2 AND kind = 'comment' AND remote_id = ?3",
                        (body_digest(body), id, &comment.id),
                    )?;
                }

                continue;
            }

            // Edited in Jira since. A comment deleted here stays deleted.
            let Some((text, updated_at)) = local else {
                tx.execute(
                    "UPDATE jira_item SET remote_updated = ?1 WHERE issue_id = ?2 AND kind = 'comment' AND remote_id = ?3",
                    (&comment.updated, id, &comment.id),
                )?;
                continue;
            };

            // Edited here too: the body is no longer the one the import wrote. A comment of an
            // import that remembered no body counts as edited here when it differs from what
            // Jira sends now and was touched since the import read it, but not by an import:
            // the older one wrote the time of its own run into a comment Jira had edited.
            let edited_here = match &digest {
                Some(digest) => body_digest(&text) != *digest,
                None => text != *body && updated_at != seen.as_deref().unwrap_or_default() && !self.during_import(tx, &updated_at)?,
            };

            // The text here is kept, and so is what is known of Jira's comment: the edit there
            // is not forgotten.
            if edited_here && !self.overwrite_local {
                if self.merging {
                    if same_text(&text, body) {
                        // The same change on both sides.
                        tx.execute(
                            "UPDATE jira_item SET remote_updated = ?1, body_digest = ?2 WHERE issue_id = ?3 AND kind = 'comment' AND remote_id = ?4",
                            (&comment.updated, body_digest(&text), id, &comment.id),
                        )?;
                    } else {
                        note_conflict(tx, id, &format!("comment:{local_id}"), &json!(text), &json!({ "text": body, "updated": &comment.updated }))?;
                    }

                    continue;
                }

                kept += 1;
                continue;
            }

            // Jira's text, at Jira's time, so that it is not taken for an edit made here.
            tx.execute("UPDATE comment SET body = ?1, updated_at = ?2 WHERE id = ?3", (body, &comment.updated, local_id))?;
            tx.execute(
                "UPDATE jira_item SET remote_updated = ?1, body_digest = ?2 WHERE issue_id = ?3 AND kind = 'comment' AND remote_id = ?4",
                (&comment.updated, body_digest(body), id, &comment.id),
            )?;
            touched_comments = true;
        }

        // The text here is kept, and the report says so.
        if kept == 1 {
            self.note(format!("{}: 1 comment was edited here and in Jira; the text here was kept", issue.key));
        } else if kept > 1 {
            self.note(format!("{}: {kept} comments were edited here and in Jira; the texts here were kept", issue.key));
        }

        Ok(touched_comments)
    }

    /// The history of an issue: only what is new since it was last read here, and only all of
    /// it. From a changelog that is not whole, the entries it lacks would never be written:
    /// nothing is, and the count of what was stays where it was. Says how far the history
    /// written goes then.
    fn write_history(
        &mut self,
        tx: &Tx,
        issue: &RemoteIssue,
        id: Id,
        steps: &[Step],
        last_history: i64,
        history_through: &str,
    ) -> ApiResult<(i64, String)> {
        let (mut newest_history, mut newest_step) = (last_history, history_through.to_string());

        // Entries Jira made of pushes from here: that history is here already.
        let pushed: HashSet<i64> =
            query_all(tx, "SELECT history_id FROM jira_pushed_change WHERE issue_id = ?1", [id], |row| row.get(0))?.into_iter().collect();

        for step in steps.iter().filter(|_| issue.missing != Some(Missing::History)) {
            if pushed.contains(&step.history) {
                newest_history = newest_history.max(step.history);
                continue;
            }

            let fresh = if step.history > 0 { step.history > last_history } else { step.at.as_str() > history_through };

            if !fresh {
                continue;
            }

            let actor = self.actor(tx, step.author.as_ref())?;
            let change = FieldChange {
                field: step.field,
                old: step.old.clone(),
                new: step.new.clone(),
                old_ref: step.old_ref.clone(),
                new_ref: step.new_ref.clone(),
            };

            import_change(tx, id, &actor, &change, &step.at)?;
            self.report.changes += 1;
            newest_history = newest_history.max(step.history);

            if step.at > newest_step {
                newest_step = step.at.clone();
            }
        }

        Ok((newest_history, newest_step))
    }

    /// The work logs of an issue that Jira has since it was last read here.
    fn write_worklogs(&mut self, tx: &Tx, issue: &RemoteIssue, converted: &Converted, id: Id) -> ApiResult<()> {
        for (worklog, note) in issue.worklogs.iter().zip(&converted.worklogs) {
            let note = &write_back::unsigned(note);
            let before: Option<Id> = query_one(
                tx,
                "SELECT local_id FROM jira_item WHERE issue_id = ?1 AND kind = 'worklog' AND remote_id = ?2",
                (id, &worklog.id),
                |row| row.get(0),
            )?;

            let is_it = |local_id: Id| -> ApiResult<bool> {
                let known: Option<(i64, String, String)> =
                    query_one(tx, "SELECT minutes, started_at, note FROM worklog WHERE id = ?1", [local_id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?;

                Ok(known.is_some_and(|(minutes, started, text)| {
                    minutes * 60 == worklog.seconds && remote::moment(&started) == remote::moment(&worklog.started) && same_text(&text, note)
                }))
            };

            let sent_as = worklog.fingerprint();

            if before.is_none() && !self.arrived(tx, id, "worklog", &worklog.id, worklog.author.as_ref(), &sent_as, is_it, None)? {
                let user_id = match &worklog.author {
                    Some(person) => self.user(tx, person)?,
                    None => None,
                };
                let local_id = import_worklog(tx, id, user_id, ((worklog.seconds + 30) / 60).max(1), &worklog.started, note)?;

                tx.execute(
                    "INSERT INTO jira_item (issue_id, kind, remote_id, local_id, body_digest) VALUES (?1, 'worklog', ?2, ?3, ?4)",
                    (id, &worklog.id, local_id, &sent_as),
                )?;
                self.report.worklogs += 1;
                continue;
            }

            // A remote change must respect local timesheet approval.
            if let Some(local_id) = before.filter(|local_id| self.merging && *local_id > 0) {
                let digest: Option<String> = tx.query_row(
                    "SELECT body_digest FROM jira_item WHERE issue_id = ?1 AND kind = 'worklog' AND remote_id = ?2",
                    (id, &worklog.id),
                    |row| row.get(0),
                )?;

                if digest.as_ref() == Some(&sent_as) {
                    continue;
                }

                if !is_it(local_id)? {
                    hub_app::services::timesheets::ensure_change(tx, local_id, Some(&worklog.started))?;
                    tx.execute(
                        "UPDATE worklog SET minutes = ?1, started_at = ?2, note = ?3, billable_minutes=min(billable_minutes,?1) WHERE id = ?4",
                        (((worklog.seconds + 30) / 60).max(1), &worklog.started, note.trim(), local_id),
                    )?;
                }

                tx.execute(
                    "UPDATE jira_item SET body_digest = ?1 WHERE issue_id = ?2 AND kind = 'worklog' AND remote_id = ?3",
                    (&sent_as, id, &worklog.id),
                )?;
            }
        }

        Ok(())
    }

    /// Deletes here the comments and work logs that were deleted in Jira. A search may answer
    /// with an issue as it was a moment ago, without what was only just added: what it lacks is
    /// in doubt until the issue itself is read. A comment edited here stays, and so does what came
    /// from a file, or is on its way: only an id of Jira's says that something was there. Says whether
    /// anything was deleted, and whether anything is in doubt.
    fn drop_items(&self, tx: &Tx, issue: &RemoteIssue, id: Id) -> ApiResult<(bool, bool)> {
        if issue.missing.is_some() {
            return Ok((false, false));
        }

        let known: Vec<(String, String, Id, Option<String>)> = query_all(
            tx,
            "SELECT kind, remote_id, local_id, body_digest FROM jira_item
             WHERE issue_id = ?1 AND kind IN ('comment', 'worklog') AND local_id > 0 AND remote_id NOT GLOB '*[^0-9]*'",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let (mut dropped, mut in_doubt) = (false, false);

        for (kind, remote_id, local_id, digest) in known {
            let there = match kind.as_str() {
                "comment" => issue.comments.iter().any(|comment| comment.id == remote_id),
                _ => issue.worklogs.iter().any(|worklog| worklog.id == remote_id),
            };

            if there {
                continue;
            }

            if kind == "comment" {
                let text: Option<String> = query_one(tx, "SELECT body FROM comment WHERE id = ?1", [local_id], |row| row.get(0))?;

                if text.is_some_and(|text| digest != Some(body_digest(&text))) {
                    continue;
                }
            }

            if !self.always {
                in_doubt = true;
                continue;
            }

            if kind == "worklog" {
                hub_app::services::timesheets::ensure_change(tx, local_id, None)?;
            }
            tx.execute(&format!("DELETE FROM {kind} WHERE id = ?1 AND issue_id = ?2"), (local_id, id))?;
            tx.execute("DELETE FROM jira_conflict WHERE issue_id = ?1 AND field = ?2", (id, format!("comment:{local_id}")))?;
            dropped = true;
        }

        Ok((dropped, in_doubt))
    }

    /// Jira's version of an issue that did not come through whole, as it was stored: kept with
    /// what waits for the next import.
    fn stored_incomplete(&self, tx: &Tx, key: &str) -> ApiResult<Option<String>> {
        let stored: Option<Option<String>> =
            query_one(tx, "SELECT remote_updated FROM jira_pending WHERE project_id = ?1 AND remote_key = ?2", (self.project_id, key), |row| {
                row.get(0)
            })?;

        Ok(stored.flatten())
    }

    /// Makes whole an issue that did not come through whole and was edited here since: its
    /// history, comments and work logs, as far as Jira has them. No field of the issue is touched,
    /// and no sprint: Jira left it alone, so there is nothing of its own to apply. Only the parent
    /// it was waiting for, which nobody here could have chosen or taken away, it is given.
    fn make_whole(&mut self, tx: &Tx, issue: &RemoteIssue, converted: &Converted, id: Id, known: &Known) -> ApiResult<Outcome> {
        let status = self.status(tx, &issue.status_name)?;
        let timeline = self.timeline(tx, issue, &status, Some(id))?;
        let (newest_history, newest_step) = self.write_history(tx, issue, id, &timeline.steps, known.last_history, &known.history_through)?;
        let touched_comments = self.write_comments(tx, issue, converted, id)?;
        self.write_worklogs(tx, issue, converted, id)?;

        if touched_comments {
            reindex_issue(tx, id)?;
        }

        // A parent of another project never comes: nothing waits for it.
        let parent_number =
            issue.parent_key.as_deref().and_then(parse_issue_key).filter(|(project, _)| *project == self.project_key).map(|(_, number)| number);
        let parent: Option<(Id, String)> = match parent_number {
            Some(number) => query_one(
                tx,
                "SELECT i.id, t.level FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.project_id = ?1 AND i.number = ?2",
                (self.project_id, number),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?,
            None => None,
        };
        let waits_for_parent = parent_number.is_some() && parent.is_none();
        let awaited: Option<bool> = query_one(
            tx,
            "SELECT awaits_parent FROM jira_pending WHERE project_id = ?1 AND remote_key = ?2",
            (self.project_id, &issue.key),
            |row| row.get(0),
        )?;

        if let Some((parent_id, parent_level)) = parent.filter(|_| awaited == Some(true)) {
            let level: String =
                tx.query_row("SELECT t.level FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.id = ?1", [id], |row| row.get(0))?;

            if fits(TypeLevel::parse(&level).unwrap_or(TypeLevel::Standard), TypeLevel::parse(&parent_level).unwrap_or(TypeLevel::Standard)) {
                self.give_parent(tx, id, parent_id)?;
            }

            self.awaits_parent(tx, &issue.key, false)?;
        }

        if waits_for_parent {
            self.awaits_parent(tx, &issue.key, true)?;
        }

        // Whole now, when nothing is missing any more. The issue itself is left as it is here.
        let whole = issue.missing.is_none() && !waits_for_parent;

        tx.execute(
            "UPDATE jira_issue SET remote_updated = ?1, last_history = ?2, history_through = ?3 WHERE issue_id = ?4",
            (whole.then_some(&issue.updated), newest_history, newest_step, id),
        )?;

        if issue.missing.is_none() && waits_for_parent {
            tx.execute(
                "UPDATE jira_pending SET reason = ?3 WHERE project_id = ?1 AND remote_key = ?2",
                (self.project_id, &issue.key, PARENT_MISSING),
            )?;

            return Ok(Outcome::Waits);
        }

        Ok(Outcome::Updated)
    }

    /// Stores one issue as Jira has it now, put together with what is here. `agreed` are values
    /// just sent to Jira, and `own` the changelog entries that made. Jira's files of it that are not
    /// here yet are downloaded through `client` first.
    pub(crate) fn put(
        &mut self,
        app: &App,
        client: &Client,
        issue: &RemoteIssue,
        agreed: HashMap<String, serde_json::Value>,
        own: &[i64],
    ) -> ApiResult<()> {
        let converted = Converted::of(issue);

        self.waiting.clear();
        self.start_files();
        self.fetch_files(app, client, std::slice::from_ref(issue))?;
        self.always = true;
        self.agreed = agreed;

        let failed = self.report.failed.len();
        let stored = app.write(Actor::system(LABEL), |tx| {
            let local: Option<Id> = query_one(
                tx,
                "SELECT issue_id FROM jira_issue WHERE remote_key = ?1 AND issue_id IN (SELECT id FROM issue WHERE project_id = ?2)",
                (&issue.key, self.project_id),
                |row| row.get(0),
            )?;

            for (id, change) in local.iter().flat_map(|id| own.iter().map(move |change| (id, change))) {
                tx.execute("INSERT OR IGNORE INTO jira_pushed_change (issue_id, history_id) VALUES (?1, ?2)", (id, change))?;
            }

            self.store_one(app, tx, issue, &converted)?;
            self.relations(tx)
        });

        self.fetched.clear();
        self.always = false;
        self.agreed.clear();
        self.links.clear();

        let stored = stored.and_then(|()| self.bring_waiting(app, client, issue));

        self.waiting.clear();
        self.report.unmapped.clear();
        stored?;

        match self.report.failed.drain(failed..).next() {
            Some(failure) => Err(ApiError::conflict(failure.reason)),
            None => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Takes something in Jira for what is on its way there from here, if it is that: it is
    /// there, and only the answer was lost. Answers whether it was.
    fn arrived(
        &self,
        tx: &Tx,
        issue_id: Id,
        kind: &str,
        remote_id: &str,
        author: Option<&RemoteUser>,
        sent_as: &str,
        is_it: impl Fn(Id) -> ApiResult<bool>,
        updated: Option<&str>,
    ) -> ApiResult<bool> {
        if self.account.is_none() || author.map(|author| &author.account) != self.account.as_ref() {
            return Ok(false);
        }

        let sending: Vec<(Id, String)> = query_all(
            tx,
            "SELECT local_id, remote_id FROM jira_item WHERE issue_id = ?1 AND kind = ?2 AND remote_id LIKE 'sending:%' ORDER BY local_id",
            (issue_id, kind),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        for (local_id, marker) in sending {
            // As it was sent, whatever became of it here since; or as it is here.
            if marker.ends_with(&format!(":{sent_as}")) || (local_id > 0 && is_it(local_id)?) {
                tx.execute(
                    "UPDATE jira_item SET remote_id = ?1, remote_updated = ?2 WHERE issue_id = ?3 AND kind = ?4 AND remote_id = ?5",
                    (remote_id, updated, issue_id, kind, marker),
                )?;

                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Puts back what is kept here of an issue after Jira's values were written over it.
    fn restore(&self, tx: &Tx, id: Id, imported: &ImportedIssue, state: &Snapshot, theirs: &Snapshot, kept: &Kept) -> ApiResult<()> {
        if state == theirs {
            return Ok(());
        }

        let id_of = |field: &str| state[field].as_i64();
        let text_of = |field: &str| state[field].as_str().map(String::from);
        let status_id = id_of("status").unwrap_or(imported.status_id);
        let own_status = status_id != imported.status_id;
        // As it is here, with the list of Jira's files it has: `bring_files` puts that list right
        // afterwards, whoever wrote the text above it.
        let description = text_of("description").unwrap_or_else(|| imported.description.clone());
        let description = if state["description"] == theirs["description"] { imported.description.clone() } else { description };
        let names: Vec<String> = serde_json::from_value(state["labels"].clone()).unwrap_or_default();
        let component_ids: Vec<Id> = serde_json::from_value(state["components"].clone()).unwrap_or_default();

        // As they are here: some of it an import would not write (a parent it does not know).
        import_issue(
            tx,
            &ImportedIssue {
                type_id: id_of("type").unwrap_or(imported.type_id),
                status_id,
                priority: id_of("priority").unwrap_or(imported.priority),
                summary: text_of("summary").unwrap_or_else(|| imported.summary.clone()),
                description,
                assignee_id: id_of("assignee"),
                reporter_id: id_of("reporter"),
                parent_id: id_of("parent"),
                sprint_id: id_of("sprint"),
                version_id: id_of("version"),
                points: state["points"].as_f64(),
                due_date: text_of("due"),
                estimate_minutes: id_of("estimate"),
                labels: names,
                component_ids,
                updated_at: imported.updated_at.clone().max(kept.updated_at.clone()),
                status_since: if own_status { kept.status_since.clone() } else { imported.status_since.clone() },
                resolved_at: if own_status { kept.resolved_at.clone() } else { imported.resolved_at.clone() },
                ..imported.clone()
            },
        )?;
        reindex_issue(tx, id)
    }

    /// Whether a link of Jira's is written here: not when it was here before and was taken away
    /// since. Both sides have it then.
    fn agree_link(&self, tx: &Tx, source_id: Id, target_id: Id, kind: LinkType) -> ApiResult<bool> {
        let exists =
            |sql: &str| -> ApiResult<bool> { Ok(query_one(tx, sql, (source_id, target_id, kind.as_str()), |row| row.get::<_, i64>(0))?.is_some()) };
        let (known, here) = match kind {
            LinkType::Relates => (
                exists("SELECT 1 FROM jira_link WHERE type = ?3 AND ((source_id = ?1 AND target_id = ?2) OR (source_id = ?2 AND target_id = ?1))")?,
                exists("SELECT 1 FROM issue_link WHERE type = ?3 AND ((source_id = ?1 AND target_id = ?2) OR (source_id = ?2 AND target_id = ?1))")?,
            ),
            _ => (
                exists("SELECT 1 FROM jira_link WHERE source_id = ?1 AND target_id = ?2 AND type = ?3")?,
                exists("SELECT 1 FROM issue_link WHERE source_id = ?1 AND target_id = ?2 AND type = ?3")?,
            ),
        };

        if known && !here {
            return Ok(false);
        }

        if !known {
            tx.execute("INSERT OR IGNORE INTO jira_link (source_id, target_id, type) VALUES (?1, ?2, ?3)", (source_id, target_id, kind.as_str()))?;
        }

        Ok(true)
    }

    /// Links of an issue that both sides had and Jira no longer has.
    fn drop_links(&mut self, tx: &Tx, issue: &RemoteIssue, id: Id) -> ApiResult<()> {
        let known: Vec<(Id, Id, String, String)> = query_all(
            tx,
            "SELECT l.source_id, l.target_id, l.type, o.key FROM jira_link l
             JOIN issue o ON o.id = CASE WHEN l.source_id = ?1 THEN l.target_id ELSE l.source_id END
             WHERE l.source_id = ?1 OR l.target_id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;

        for (source_id, target_id, kind, other) in known {
            let still = issue.links.iter().any(|link| {
                let theirs = link_kind(&link.type_name).0;

                link.other_key == other && theirs.as_str() == kind && (theirs == LinkType::Relates || link.outward == (source_id == id))
            });

            if !still {
                tx.execute("DELETE FROM jira_link WHERE source_id = ?1 AND target_id = ?2 AND type = ?3", (source_id, target_id, &kind))?;
                tx.execute(
                    "DELETE FROM issue_link WHERE type = ?3 AND ((source_id = ?1 AND target_id = ?2) OR (?3 = 'relates' AND source_id = ?2 AND target_id = ?1))",
                    (source_id, target_id, &kind),
                )?;
            }
        }

        Ok(())
    }

    /// Writes the links both ends of which are here by now; returns the others.
    fn write_links(&mut self, tx: &Tx) -> ApiResult<Vec<(String, String, LinkType)>> {
        let mut elsewhere = Vec::new();
        let org = self.admin.org;

        for (source, target, kind) in std::mem::take(&mut self.links) {
            // Both ends in the organization: a key of another organization's issue is no issue here.
            let id_of = |key: &str| -> ApiResult<Option<Id>> {
                query_one(
                    tx,
                    "SELECT i.id FROM issue i JOIN project p ON p.id = i.project_id WHERE i.key = ?1 COLLATE NOCASE AND p.org_id = ?2",
                    (key, org),
                    |row| row.get(0),
                )
            };

            match (id_of(&source)?, id_of(&target)?) {
                (Some(source_id), Some(target_id)) if source_id != target_id => {
                    if self.merging && !self.agree_link(tx, source_id, target_id, kind)? {
                        continue;
                    }

                    // "Relates" has no direction: one row whichever side it was read from.
                    let mirrored: Option<Id> = match kind {
                        LinkType::Relates => query_one(
                            tx,
                            "SELECT id FROM issue_link WHERE source_id = ?1 AND target_id = ?2 AND type = 'relates'",
                            (target_id, source_id),
                            |row| row.get(0),
                        )?,
                        _ => None,
                    };

                    if mirrored.is_none() {
                        // The link service records a history entry and two events per link,
                        // as for a link made by hand; an imported link is written quietly.
                        self.report.links += tx.execute(
                            "INSERT OR IGNORE INTO issue_link (source_id, target_id, type, created_at) VALUES (?1, ?2, ?3, ?4)",
                            (source_id, target_id, kind.as_str(), &tx.now),
                        )? as i64;
                    }
                }
                (Some(_), Some(_)) => {}
                _ => elsewhere.push((source, target, kind)),
            }
        }

        Ok(elsewhere)
    }

    /// Gives an issue the parent it was waiting for, which both sides have then.
    fn give_parent(&self, tx: &Tx, id: Id, parent_id: Id) -> ApiResult<()> {
        let given = tx.execute("UPDATE issue SET parent_id = ?1 WHERE id = ?2 AND parent_id IS NULL", (parent_id, id))?;

        if let Some(mut synced) = Synced::load(tx, id)?.filter(|_| given > 0) {
            synced.local.insert("parent".to_string(), json!(parent_id));
            synced.remote.insert("parent".to_string(), json!(parent_id));
            synced.store(tx, id)?;
        }

        Ok(())
    }

    /// Parents that were imported after their children, and the links between issues that were
    /// not both here when their pages were written.
    fn relations(&mut self, tx: &Tx) -> ApiResult<()> {
        for deferred in std::mem::take(&mut self.deferred) {
            let parent: Option<(Id, String)> = match parse_issue_key(&deferred.parent_key) {
                Some((_, number)) => query_one(
                    tx,
                    "SELECT i.id, t.level FROM issue i JOIN issue_type t ON t.id = i.type_id WHERE i.project_id = ?1 AND i.number = ?2",
                    (self.project_id, number),
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?,
                None => None,
            };
            let Some((level, kept)): Option<(String, String)> = query_one(
                tx,
                "SELECT t.level, j.fingerprint FROM issue i JOIN issue_type t ON t.id = i.type_id JOIN jira_issue j ON j.issue_id = i.id WHERE i.id = ?1",
                [deferred.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            else {
                // Deleted here while the import ran.
                continue;
            };
            // Its page was committed a while ago: somebody may have edited it here since. Only the
            // parent is written, and an edit stays one.
            let edited = fingerprint(tx, deferred.id)? != kept;
            let level = TypeLevel::parse(&level).unwrap_or(TypeLevel::Standard);
            // One whose parent is not here stays not fully imported, whole as Jira gave it: the
            // parent may come with the next import, and the child is read again on its own then.
            let waits = parent.is_none();
            let incomplete = self.incomplete.contains(&deferred.id) || waits;

            match parent {
                Some((parent_id, parent_level)) if fits(level, TypeLevel::parse(&parent_level).unwrap_or(TypeLevel::Standard)) => {
                    self.give_parent(tx, deferred.id, parent_id)?;
                    tx.emit(ISSUE_READ_EVENT, Some(self.project_id), Some(deferred.id), serde_json::json!({ "key": deferred.key }))?;
                }
                Some(_) => self.note(format!(
                    "{}: {} cannot be its parent here (epics hold stories, tasks and bugs; those hold subtasks)",
                    deferred.key, deferred.parent_key
                )),
                None => self.note(format!("{}: its parent {} was not imported", deferred.key, deferred.parent_key)),
            }

            // What was pushed meanwhile is a later version than the one the page had.
            let version = match self.stored_incomplete(tx, &deferred.key)? {
                Some(version) if !older(Some(&version), &deferred.updated) => deferred.updated.clone(),
                Some(version) => version,
                None => deferred.updated.clone(),
            };

            if !incomplete {
                tx.execute("UPDATE jira_issue SET remote_updated = ?1 WHERE issue_id = ?2", (kept_version(self.has_history, &version), deferred.id))?;
            }

            if !edited {
                tx.execute("UPDATE jira_issue SET fingerprint = ?1 WHERE issue_id = ?2", (fingerprint(tx, deferred.id)?, deferred.id))?;
            }

            if self.has_history && !waits {
                if incomplete {
                    self.awaits_parent(tx, &deferred.key, false)?;
                } else {
                    self.through(tx, &deferred.key)?;
                }
            }
        }

        let elsewhere = self.write_links(tx)?.len();

        if elsewhere > 0 {
            self.note(format!("{elsewhere} links point to issues that are not here (other projects, or issues that were not imported)"));
        }

        Ok(())
    }

    /// Ends the run: relations for whatever was imported (also when the run was cancelled or
    /// failed half-way), and, after a complete run, the mark from which the next one continues.
    fn close(&mut self, app: &App, pages: ApiResult<End>) -> ApiResult<End> {
        let complete = matches!(pages, Ok(End::Done));

        self.save(app, JiraJobStep::Relations)?;

        app.write(Actor::system(LABEL), |tx| {
            self.relations(tx)?;
            self.keep(tx)?;

            if complete {
                // None keeps the mark where it is: nothing was read, or something could not be dated.
                // Only Jira moves the mark: a file says nothing of what changed since it.
                let mark = self.has_history.then(|| self.mark()).flatten();

                tx.execute(
                    "UPDATE jira_project SET cursor = coalesce(?1, cursor), last_import_at = ?2 WHERE project_id = ?3",
                    (mark, now_iso(), self.project_id),
                )?;
            }

            jobs::progress(tx, self.job_id, JiraJobStep::Finished, self.total, self.processed, &self.report)
        })?;

        pages
    }
}

#[cfg(test)]
mod tests {
    use super::{capped, jql, kept_version, older, window_start, Mark};
    use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};

    fn mark(text: &str, zone: Option<&str>) -> Mark {
        Mark::new(text, zone.and_then(|zone| zone.parse().ok())).unwrap()
    }

    #[test]
    fn without_a_mark_the_whole_project_is_read() {
        assert_eq!(jql("WEB", None), "project = \"WEB\" ORDER BY key ASC");
    }

    #[test]
    fn with_a_mark_the_window_starts_a_quarter_of_an_hour_before_it_in_the_zone_of_the_account() {
        // Jira wrote the mark with Warsaw's offset. The account behind the token is in Tokyo
        // now, nine hours ahead of UTC that day.
        let tokyo = mark("2024-03-20T12:00:00.000+0100", Some("Asia/Tokyo"));

        assert_eq!(jql("WEB", Some(&tokyo)), "project = \"WEB\" AND updated >= \"2024-03-20 19:45\" ORDER BY key ASC");

        // The other way: Chicago, five hours behind UTC. Read as if the mark were a local time
        // there, the window would start six hours after the mark.
        assert_eq!(window_start(&mark("2024-03-20T12:00:00.000+0100", Some("America/Chicago"))), "2024-03-20 05:45");
    }

    #[test]
    fn the_start_of_the_window_is_to_the_minute_rounded_down() {
        // 11:44:59.500 less a quarter of an hour is 11:29:59.500: the minute 11:29.
        assert_eq!(window_start(&mark("2024-03-20T11:44:59.500Z", Some("UTC"))), "2024-03-20 11:29");
        assert_eq!(window_start(&mark("2024-03-20T11:45:00.000Z", Some("UTC"))), "2024-03-20 11:30");
    }

    #[test]
    fn without_a_usable_zone_the_window_starts_an_hour_and_a_quarter_before_the_mark_in_its_own_offset() {
        // Jira says nothing of the account's zone (older Servers), or names one that is no zone
        // of the list: the mark keeps the offset it came with, an hour ahead of UTC that day.
        for zone in [None, Some(""), Some("GMT+01:00"), Some("Mars/Olympus")] {
            assert_eq!(window_start(&mark("2024-03-20T12:00:00.000+0100", zone)), "2024-03-20 10:45");
        }
    }

    #[test]
    fn without_a_usable_zone_the_window_still_starts_before_the_mark_once_the_clocks_changed() {
        // The mark was written in summer, with Warsaw's summer offset. The next import runs after
        // the clocks went back, and Jira reads the date with the winter offset, an hour behind it.
        let mark = mark("2024-10-26T02:50:00.000+0200", None);
        let text = window_start(&mark);
        let naive = NaiveDateTime::parse_from_str(&text.replace(' ', "T"), "%Y-%m-%dT%H:%M").unwrap();
        let warsaw: chrono_tz::Tz = "Europe/Warsaw".parse().unwrap();
        let winter = warsaw.offset_from_utc_datetime(&(mark.at + chrono::Duration::days(2)).naive_utc());

        assert_eq!(text, "2024-10-26 01:35");
        // Read with the winter offset, that is the quarter of an hour before the mark: where the
        // window was meant to start. With only that quarter taken off ("2024-10-26 02:35"), Jira
        // would read an instant 45 minutes past the mark.
        assert_eq!(winter.fix().from_local_datetime(&naive).single().unwrap(), mark.at - chrono::Duration::minutes(15));
    }

    #[test]
    fn a_capped_mark_is_written_in_the_offset_of_the_text_it_takes_the_place_of() {
        // Jira wrote the newest change with Warsaw's offset; the cap, the start of the run, gets
        // the same: never UTC, the zone Jira reads it in being the account's.
        let at = "2024-03-20T10:00:00.000Z".parse::<DateTime<Utc>>().unwrap();

        assert_eq!(capped(at, "2024-03-20T12:00:00.000+0100"), "2024-03-20T11:00:00.000+0100");
        assert_eq!(capped(at, "2026-06-28T20:50:00.000-0500"), "2024-03-20T05:00:00.000-0500");
        // Without an offset to take, UTC.
        assert_eq!(capped(at, "2024-03-20T10:00:00Z"), "2024-03-20T10:00:00.000+0000");
        assert_eq!(capped(at, ""), "2024-03-20T10:00:00.000+0000");
    }

    #[test]
    fn only_an_answer_older_than_the_stored_version_is_stale() {
        let stored = Some("2024-03-20T11:00:00.000Z");

        assert!(older(stored, "2024-03-20T10:59:59.999Z"));
        // As old, written with Warsaw's offset, or newer: not stale. Jira's fields can be
        // applied to the same version.
        assert!(!older(stored, "2024-03-20T11:00:00.000Z"));
        assert!(!older(stored, "2024-03-20T12:00:00.000+0100"));
        assert!(!older(stored, "2024-03-20T11:00:00.001Z"));
        // Nothing stored, or nothing that reads as an instant.
        assert!(!older(None, "2020-01-01T00:00:00.000Z"));
        assert!(!older(Some("25/Mar/24 10:00 AM"), "2020-01-01T00:00:00.000Z"));
        // Kept from a file, so without a zone: no version of Jira's, whatever Jira answers.
        assert!(!older(Some("2024-03-20T12:00:00.000"), "2024-03-20T10:00:00.000Z"));
    }

    #[test]
    fn a_file_gives_a_version_that_says_no_zone() {
        assert_eq!(kept_version(true, "2024-03-20T11:00:00.000Z"), "2024-03-20T11:00:00.000Z");
        assert_eq!(kept_version(false, "2024-03-20T11:00:00.000Z"), "2024-03-20T11:00:00.000");
    }

    #[test]
    fn across_the_clocks_springing_forward_the_window_starts_where_it_should() {
        // Warsaw, 31 March 2024: 02:00 becomes 03:00. The mark is 02:50 summer time (00:50 UTC);
        // a quarter of an hour before it is 01:35 winter time, which exists. Taken off the clock
        // face, 02:35, it would be read as after the jump: 45 minutes after the mark.
        assert_eq!(window_start(&mark("2024-03-31T02:50:00.000+0200", Some("Europe/Warsaw"))), "2024-03-31 01:35");
    }

    #[test]
    fn across_the_clocks_going_back_the_window_starts_before_the_hour_that_exists_twice() {
        // Warsaw, 27 October 2024: 03:00 summer time becomes 02:00 winter time. The mark is the
        // first 02:30 (00:30 UTC); a quarter of an hour before it is 02:15, which exists twice.
        let warsaw: chrono_tz::Tz = "Europe/Warsaw".parse().unwrap();
        let twice = warsaw.from_local_datetime(&NaiveDate::from_ymd_opt(2024, 10, 27).unwrap().and_hms_opt(2, 15, 0).unwrap());

        assert!(matches!(twice, LocalResult::Ambiguous(..)), "02:15 exists twice");

        // So the window starts at the last minute before that hour, and is longer.
        assert_eq!(window_start(&mark("2024-10-27T02:30:00.000+0200", Some("Europe/Warsaw"))), "2024-10-27 01:59");
        assert_eq!(window_start(&mark("2024-10-27T02:30:00.000+0100", Some("Europe/Warsaw"))), "2024-10-27 01:59");

        // Past that hour there is nothing to step back from.
        assert_eq!(window_start(&mark("2024-10-27T03:30:00.000+0100", Some("Europe/Warsaw"))), "2024-10-27 03:15");
    }

    #[test]
    fn a_zone_that_does_not_keep_the_clocks_change_never_steps_back() {
        // Tokyo has no summer time: whatever the day, the window is the quarter of an hour.
        let tokyo = mark("2026-06-28T23:50:00.000+0900", Some("Asia/Tokyo"));

        assert_eq!(jql("WEB", Some(&tokyo)), "project = \"WEB\" AND updated >= \"2026-06-28 23:35\" ORDER BY key ASC");
    }

    #[test]
    fn a_mark_jira_wrote_without_an_offset_is_read_as_utc() {
        let utc = mark("2026-06-28T23:50:00Z", None);

        // An hour and a quarter before it: Jira named no zone that can be used.
        assert_eq!(window_start(&utc), "2026-06-28 22:35");
        assert_eq!(utc.at, "2026-06-28T23:50:00Z".parse::<DateTime<Utc>>().unwrap());
    }
}
