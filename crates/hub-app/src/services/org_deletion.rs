//! Deleting an organization with everything in it (TEAM-63).
//!
//! Any owner asks, typing the organization's name (`request`). For `GRACE_DAYS` the organization is
//! then frozen: its people still read everything, nobody changes its data (`auth` refuses every
//! write with `FROZEN`, but for what [`EvenFrozen`](crate::auth::EvenFrozen) lets through: what
//! is each person's own, and leaving it), and any owner can take the request back (`cancel`). The
//! administrator of the instance sees the pending deletions with each organization's storage. The
//! freeze has a second cause, the administrator's suspension of an organization
//! (`services::suspension`), whose owners may still ask for its deletion. An organization nobody but one
//! person can sign in to goes with that person's account (`services::account_deletion`), and then nobody
//! is left to take the deletion back. The
//! first organization of the instance is never deleted. The request and its withdrawal are written
//! to the organization's audit log, which goes with it.
//!
//! Once the grace period is over the cleanup of old data deletes it (`run_due`, at most once an
//! hour): first its people, so that nobody reads a half-deleted organization (each session moves to
//! another organization of the person's, or to none for somebody who belonged to this one alone,
//! who lands where a new account does; their account stays, unless it never had a password: see
//! below), then what each module keeps
//! (`Module::org_deleting`), then each project a few issues at a time, then every row left with
//! its `org_id`, and the organization's row last. Its GitHub installations are forgotten here and
//! stay installed on GitHub; its Atlassian connection and every key go with its settings, and
//! nothing is said to Atlassian; its registration of Jira's webhooks (`jira_webhook`) goes with
//! the rest of its rows, and nothing is said to Jira either.
//!
//! An account without a password that no organization has any more (somebody brought from Jira, or
//! invited, who never came in) goes at the end of the same round (`users::drop_all_unclaimed`,
//! TEAM-201). A suspended one stays while the suspension lasts, which would go with it.
//!
//! Its archives (`services::exports`) go right after its people, rows first and then their files
//! and its folder of archives (`exports/<organization>`). The deletion is not asked for while an
//! archive is being made, and none is started while the organization waits; one still being made
//! when the deletion starts is stopped: it finds no row to finish and leaves no file.
//!
//! Every step is a series of short transactions, so the writing connection is never held for
//! long, and every step can run again: a deletion that stopped half way (a restart) carries on in
//! the next round, because the organization's row is still there. Files go after the rows naming
//! them, through a journal written in the same transaction (`org_deletion_file`), so a file is
//! never left behind for good.
//!
//! The copies of the database (`services::backups`) are not touched: one made while the organization was
//! there holds its rows until the copy goes. One the server made by itself goes at most
//! `backups::KEPT_DAYS` days after it was made, and one made by hand when somebody deletes it.

use std::path::{Component, Path};

use axum::http::StatusCode;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use hub_core::{AuditKind, Id, OrgDeletion};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{get_setting, set_setting, Actor, App, Tx};
use crate::auth::{self, AuthUser};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::Target;
use crate::services::orgs::{self, FIRST_ORG};
use crate::services::retention::BATCH;
use crate::services::{exports, membership, projects, users};

/// How long an organization waits, frozen, between an owner's request and its deletion.
pub const GRACE_DAYS: i64 = 7;
/// The code of the refusal of a write to an organization whose data can only be read: one that is
/// to be deleted, or that the instance's administrator suspended (`services::suspension`).
pub const FROZEN: &str = "org_frozen";
/// The organizations that go on working, for a query of background work to choose from: neither to
/// be deleted nor suspended, as `is_frozen` asks of one.
pub const WORKING_ORGS: &str = "(SELECT id FROM organization WHERE delete_after IS NULL AND suspended_at IS NULL)";
/// The event that tells an organization's people that a deletion was requested or taken back:
/// the pages load the organization again.
pub const CHANGED: &str = "org.deletion";
/// Who the writes of a deletion are made by.
const DELETION: &str = "deletion";
/// Rows that take many others with them (an issue its comments and history, a test run its
/// results) go this many at a time; a module drains the biggest of those others first.
pub const SMALL_BATCH: usize = 20;
/// The highest id an organization that was deleted had, so that a new one never gets it.
const LAST_DELETED: &str = "orgs.lastDeleted";

fn stamp(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The refusal of a write to an organization that is to be deleted.
pub fn frozen() -> ApiError {
    ApiError::new(
        StatusCode::LOCKED,
        FROZEN,
        "This organization is to be deleted: until then its data can only be read, and only an owner can take the deletion back",
    )
}

/// The refusal of a write to an organization the instance's administrator suspended. It does not say
/// why: somebody invited into the organization reads it too, and the reason is for its people.
pub fn suspended() -> ApiError {
    ApiError::new(StatusCode::LOCKED, FROZEN, "The administrator of this instance suspended this organization: its data can only be read")
}

/// The deletion an owner of `org_id` asked for, while it waits; none otherwise.
pub fn pending(connection: &Connection, org_id: Id) -> ApiResult<Option<OrgDeletion>> {
    query_one(
        connection,
        "SELECT o.deletion_requested_at, u.name, o.delete_after FROM organization o LEFT JOIN user u ON u.id = o.deletion_requested_by
         WHERE o.id = ?1 AND o.delete_after IS NOT NULL",
        [org_id],
        |row| Ok(OrgDeletion { requested_at: row.get(0)?, requested_by: row.get(1)?, delete_after: row.get(2)? }),
    )
}

/// Whether the data of `org_id` can only be read: it is to be deleted, or suspended by the
/// instance's administrator. Whatever works for an organization in the background asks this again
/// before each step that writes for it, since either may come while it is at work.
pub fn is_frozen(connection: &Connection, org_id: Id) -> ApiResult<bool> {
    Ok(causes(connection, org_id)? != (false, false))
}

/// The two causes of the freeze of `org_id`: whether it is suspended, and whether it is to be deleted.
fn causes(connection: &Connection, org_id: Id) -> ApiResult<(bool, bool)> {
    let found: Option<(bool, bool)> = query_one(
        connection,
        "SELECT suspended_at IS NOT NULL, delete_after IS NOT NULL FROM organization WHERE id = ?1",
        [org_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    Ok(found.unwrap_or_default())
}

/// Refuses a write to `org_id` while its data can only be read. Of an organization that is both to
/// be deleted and suspended it says the suspension, which no owner can lift.
pub fn refuse_if_frozen(connection: &Connection, org_id: Id) -> ApiResult<()> {
    match causes(connection, org_id)? {
        (true, _) => Err(suspended()),
        (false, true) => Err(frozen()),
        (false, false) => Ok(()),
    }
}

/// Refuses what an organization still does while it is suspended, but not while it is to be deleted:
/// starting an archive of its data.
pub fn refuse_if_to_be_deleted(connection: &Connection, org_id: Id) -> ApiResult<()> {
    match causes(connection, org_id)? {
        (_, true) => Err(frozen()),
        (_, false) => Ok(()),
    }
}

/// An owner of the caller's organization asks to delete it, typing its name as `confirmed`; it is
/// deleted `GRACE_DAYS` after `now` unless an owner takes the request back. Refused for the first
/// organization of the instance, and while it cannot go yet (`refuse_if_busy`).
pub fn request(tx: &Tx, caller: &AuthUser, confirmed: &str, now: DateTime<Utc>) -> ApiResult<OrgDeletion> {
    caller.require_owner()?;

    if caller.org == FIRST_ORG {
        return Err(ApiError::conflict("The first organization of this instance cannot be deleted"));
    }

    let org = orgs::organization(tx, caller.org)?;

    if confirmed.trim() != org.name {
        return Err(ApiError::bad_request("Type the organization's name to delete it"));
    }

    if org.deletion.is_some() {
        return Err(ApiError::conflict("The organization is to be deleted already"));
    }

    refuse_if_busy(tx.app(), tx, caller.org)?;
    set_off(tx, caller.org, caller.id, now)?;

    pending(tx, caller.org)?.ok_or_else(|| ApiError::internal("the deletion just requested is not there"))
}

/// Refuses to let `org_id` be deleted for now: while a module is busy with it
/// (`Module::org_deletion_refused`), while an archive of it is being made
/// (`exports::refuse_deletion_while_running`), and while it holds the last administrator of the
/// instance (`membership::may_go`).
pub(crate) fn refuse_if_busy(app: &App, connection: &Connection, org_id: Id) -> ApiResult<()> {
    for module in &app.modules {
        module.org_deletion_refused(app, connection, org_id)?;
    }

    exports::refuse_deletion_while_running(connection, org_id)?;

    membership::may_go(connection, org_id)
}

/// Freezes `org_id` at the request of its owner `user_id`, to be deleted `GRACE_DAYS` after `now`. The
/// caller has checked that it may go: an owner's own request (`request`), or the deletion of the account
/// of the only person in it (`account_deletion`), after which nobody is left to take it back.
pub(crate) fn set_off(tx: &Tx, org_id: Id, user_id: Id, now: DateTime<Utc>) -> ApiResult<()> {
    let name = orgs::organization(tx, org_id)?.name;
    let delete_after = stamp(now + Duration::days(GRACE_DAYS));
    tx.execute(
        "UPDATE organization SET deletion_requested_at = ?1, deletion_requested_by = ?2, delete_after = ?3, deleting_since = NULL WHERE id = ?4",
        (stamp(now), user_id, &delete_after, org_id),
    )?;
    tx.audit(org_id, AuditKind::OrgDeletionRequested, Target::new("organization", Some(org_id), name), json!({ "deleteAfter": delete_after }))?;
    tx.emit_in(org_id, CHANGED, None, json!({ "deleteAfter": delete_after }))?;
    tracing::info!("organization {org_id} is to be deleted after {delete_after}, at the request of user {user_id}");

    Ok(())
}

/// An owner takes the request to delete the caller's organization back, while the deletion has not
/// started: the organization can be changed again, as before.
pub fn cancel(tx: &Tx, caller: &AuthUser) -> ApiResult<()> {
    caller.require_owner()?;

    let found: Option<(Option<String>, String)> = query_one(
        tx,
        "SELECT deleting_since, name FROM organization WHERE id = ?1 AND delete_after IS NOT NULL",
        [caller.org],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let name = match found {
        None => return Err(ApiError::conflict("The organization is not to be deleted")),
        Some((Some(_), _)) => return Err(ApiError::conflict("The deletion has started and can no longer be taken back")),
        Some((None, name)) => name,
    };

    tx.execute(
        "UPDATE organization SET deletion_requested_at = NULL, deletion_requested_by = NULL, delete_after = NULL WHERE id = ?1 AND deleting_since IS NULL",
        [caller.org],
    )?;
    tx.audit(caller.org, AuditKind::OrgDeletionCancelled, Target::new("organization", Some(caller.org), name), json!({}))?;
    tx.emit_in(caller.org, CHANGED, None, json!({ "deleteAfter": null }))?;
    tracing::info!("the deletion of organization {} was taken back by user {}", caller.org, caller.id);

    Ok(())
}

/// The id the next organization gets: above every one there is, and every one deleted.
pub fn next_org_id(connection: &Connection) -> ApiResult<Id> {
    let highest: Id = connection.query_row("SELECT coalesce(max(id), 0) FROM organization", [], |row| row.get(0))?;
    let deleted: Id = get_setting(connection, LAST_DELETED)?.unwrap_or(0);

    Ok(highest.max(deleted) + 1)
}

/// Notes that the file or folder at `path` (relative to the data directory) is to be removed once
/// the transaction of `connection` has committed: in the transaction that deletes the rows naming
/// it. Removed by `remove_noted_files`, never outside the data directory.
pub fn remove_file_later(connection: &Connection, org_id: Id, path: &Path) -> ApiResult<()> {
    let path = path.to_str().ok_or_else(|| ApiError::internal("a file to remove has a name that is not text"))?;
    connection.execute("INSERT INTO org_deletion_file (deleted_org, path, noted_at) VALUES (?1, ?2, ?3)", (org_id, path, now_iso()))?;

    Ok(())
}

/// Removes the files and folders noted by `remove_file_later`, of every organization, and their
/// notes. A file already gone counts as removed; one that cannot be removed is logged and its note
/// goes all the same, so that it never holds a deletion up. Answers how many were removed.
pub fn remove_noted_files(app: &App) -> ApiResult<u64> {
    let mut removed = 0;

    loop {
        let noted: Vec<(Id, String)> = app.read(|connection| {
            query_all(connection, "SELECT id, path FROM org_deletion_file ORDER BY id LIMIT ?1", [BATCH as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        })?;

        if noted.is_empty() {
            return Ok(removed);
        }

        for (_, path) in &noted {
            match remove_inside(&app.config.data_dir, Path::new(path)) {
                Ok(true) => removed += 1,
                Ok(false) => {}
                Err(error) => tracing::warn!("could not remove {path} of a deleted organization: {error}"),
            }
        }

        let ids = serde_json::to_string(&noted.iter().map(|(id, _)| *id).collect::<Vec<_>>())?;
        app.db.write(|tx| Ok(tx.execute("DELETE FROM org_deletion_file WHERE id IN (SELECT value FROM json_each(?1))", [&ids])?))?;
    }
}

/// Removes `relative` inside `data_dir`, a folder with everything in it: only a plain relative path
/// (no `..`, nothing absolute), and only when what it leads to, links followed, is inside the data
/// directory and not the directory itself. `false` when there was nothing to remove or it was
/// refused.
fn remove_inside(data_dir: &Path, relative: &Path) -> std::io::Result<bool> {
    if relative.as_os_str().is_empty() || relative.components().any(|part| !matches!(part, Component::Normal(_))) {
        tracing::warn!("{} is not a path inside the data directory; it is left alone", relative.display());
        return Ok(false);
    }

    let path = data_dir.join(relative);
    let Ok(found) = std::fs::symlink_metadata(&path) else { return Ok(false) };
    let (data, real) = (data_dir.canonicalize()?, path.canonicalize()?);

    if !real.starts_with(&data) || real == data {
        tracing::warn!("{} leads outside the data directory; it is left alone", relative.display());
        return Ok(false);
    }

    if found.is_dir() {
        std::fs::remove_dir_all(&path)?;
    } else {
        std::fs::remove_file(&path)?;
    }

    Ok(true)
}

/// Runs `batch` in a transaction of its own, made by the deletion, again and again until it
/// deletes nothing, removing the files each one noted (`remove_file_later`) once it has committed.
/// `batch` deletes a few rows (`retention::BATCH` at most, say) and says how many. Answers the total.
pub fn in_batches(app: &App, mut batch: impl FnMut(&Tx) -> ApiResult<usize>) -> ApiResult<u64> {
    let mut total = 0;

    loop {
        let deleted = app.write(Actor::system(DELETION), |tx| batch(tx))?;
        remove_noted_files(app)?;

        if deleted == 0 {
            return Ok(total);
        }

        total += deleted as u64;
        // Whoever waits for the writing connection gets it before the next batch.
        std::thread::yield_now();
    }
}

/// Deletes every organization whose grace period was over by `now`, and carries on with any whose
/// deletion stopped half way. One that fails is logged and tried again in the next round. Then the
/// accounts without a password go that no organization has any more. Answers the organizations
/// deleted.
pub fn run_due(app: &App, now: DateTime<Utc>) -> ApiResult<Vec<Id>> {
    remove_noted_files(app)?;

    let due: Vec<Id> = app.read(|connection| {
        query_all(
            connection,
            "SELECT id FROM organization WHERE id != ?1 AND delete_after IS NOT NULL AND (deleting_since IS NOT NULL OR delete_after <= ?2) ORDER BY id",
            (FIRST_ORG, stamp(now)),
            |row| row.get(0),
        )
    })?;
    let mut deleted = Vec::new();

    for org_id in due {
        match purge(app, org_id, now) {
            Ok(true) => deleted.push(org_id),
            Ok(false) => {}
            Err(error) => tracing::warn!("the deletion of organization {org_id} stopped ({}); it carries on in the next round", error.message),
        }
    }

    // In every round, so that an account a link or a suspension kept goes once that is over.
    let accounts = in_batches(app, |tx| users::drop_all_unclaimed(tx, SMALL_BATCH))?;

    if accounts > 0 {
        tracing::info!("{accounts} accounts without a password, which no organization has any more, went");
    }

    Ok(deleted)
}

/// Deletes organization `org_id` with everything in it, when its grace period was over by `now` or
/// its deletion has started already; `false` when it is not due, or a module asks it to wait, or
/// it holds the last administrator of the instance now (`membership::may_go`).
pub fn purge(app: &App, org_id: Id, now: DateTime<Utc>) -> ApiResult<bool> {
    if org_id == FIRST_ORG {
        return Err(ApiError::internal("the first organization of the instance is never deleted"));
    }

    let found: Option<(Option<String>, String)> =
        app.read(|connection| query_one(connection, "SELECT deleting_since, name FROM organization WHERE id = ?1", [org_id], |row| Ok((row.get(0)?, row.get(1)?))))?;
    let Some((since, name)) = found else { return Ok(false) };

    if since.is_none() {
        for module in &app.modules {
            if let Err(refused) = app.read(|connection| module.org_deletion_refused(app, connection, org_id)) {
                tracing::info!("the deletion of organization {org_id} waits: {}", refused.message);
                return Ok(false);
            }
        }

        if let Err(refused) = app.read(|connection| membership::may_go(connection, org_id)) {
            tracing::warn!("the deletion of organization {org_id} waits: {}", refused.message);
            return Ok(false);
        }
    }

    if !app.write(Actor::system(DELETION), |tx| begin(tx, org_id, now))? {
        return Ok(false);
    }

    tracing::info!("deleting organization {org_id} ({name})");

    purge_exports(app, org_id)?;

    for module in &app.modules {
        for removed in module.org_deleting(app, org_id)? {
            if removed.rows > 0 || removed.files > 0 {
                tracing::info!("organization {org_id}: {} {} went ({} files)", removed.rows, removed.what, removed.files);
            }
        }
    }

    let projects: Vec<Id> = app.read(|connection| query_all(connection, "SELECT id FROM project WHERE org_id = ?1 ORDER BY id", [org_id], |row| row.get(0)))?;

    for project_id in projects {
        purge_project(app, org_id, project_id)?;
    }

    sweep(app, org_id)?;

    // Its folder of archives once more: an archive whose making was stopped may have made it again.
    app.db.write(|tx| remove_file_later(tx, org_id, &exports_folder(org_id)))?;
    remove_noted_files(app)?;

    app.db.write(|tx| {
        let last: Id = get_setting(tx, LAST_DELETED)?.unwrap_or(0);
        set_setting(tx, LAST_DELETED, &last.max(org_id))?;
        tx.execute("DELETE FROM organization WHERE id = ?1", [org_id])?;

        Ok(())
    })?;
    tracing::info!("organization {org_id} ({name}) was deleted with everything in it");

    Ok(true)
}

/// The first step, in one transaction: the deletion starts, after which it is not taken back, and
/// the organization's people go. Each of their sessions in it moves to another organization they are
/// active in; one of somebody who now belongs to none acts in none, as a new account's does
/// (`membership::NEWCOMER`); any other ends, and so does one its identity provider let in. The identities
/// people have there go with it. An account that had nothing else stays its owner's all the same
/// (`auth::NO_PASSWORD_FITS`): they set a password through a link to its address. Its API tokens, runners'
/// credentials, paired desktop apps, invitations and requests to join go too. `false` when it is not due after all (taken back meanwhile).
fn begin(tx: &Tx, org_id: Id, now: DateTime<Utc>) -> ApiResult<bool> {
    let started = tx.execute(
        "UPDATE organization SET deleting_since = coalesce(deleting_since, ?2)
         WHERE id = ?1 AND delete_after IS NOT NULL AND (deleting_since IS NOT NULL OR delete_after <= ?2)",
        (org_id, stamp(now)),
    )?;

    if started == 0 {
        return Ok(false);
    }

    let people: Vec<Id> = query_all(
        tx,
        "SELECT user_id FROM org_member WHERE org_id = ?1 UNION SELECT user_id FROM session WHERE org_id = ?1 ORDER BY 1",
        [org_id],
        |row| row.get(0),
    )?;

    // Unclaimed, the account would go to whoever is handed a link for its address, with the person's own
    // keys and linked GitHub account.
    tx.execute(
        "UPDATE user SET password_hash = ?2 WHERE password_hash IS NULL AND id IN (SELECT user_id FROM user_identity WHERE org_id = ?1)
           AND id NOT IN (SELECT user_id FROM user_identity WHERE org_id != ?1)",
        (org_id, auth::NO_PASSWORD_FITS),
    )?;
    tx.execute("DELETE FROM user_identity WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM session WHERE sso_org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM org_member WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM org_former_member WHERE org_id = ?1", [org_id])?;

    for user_id in people {
        let elsewhere: Option<Id> =
            query_one(tx, "SELECT org_id FROM org_member WHERE user_id = ?1 AND active = 1 ORDER BY org_id LIMIT 1", [user_id], |row| row.get(0))?;

        // A new CSRF token either way: a page still open on the organization must not send its
        // writes to another one.
        match elsewhere {
            Some(other) => tx.execute(
                "UPDATE session SET org_id = ?1, csrf = lower(hex(randomblob(32))) WHERE user_id = ?2 AND org_id = ?3",
                (other, user_id, org_id),
            )?,
            None if membership::is_newcomer(tx, user_id)? => tx.execute(
                "UPDATE session SET org_id = NULL, csrf = lower(hex(randomblob(32))) WHERE user_id = ?1 AND org_id = ?2",
                (user_id, org_id),
            )?,
            None => tx.execute("DELETE FROM session WHERE user_id = ?1 AND org_id = ?2", (user_id, org_id))?,
        };
    }

    tx.execute("DELETE FROM session WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM api_token WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM runner_credential WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM desktop_pairing WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM oauth_grant WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM oauth_request WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM invitation WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM org_join_request WHERE org_id = ?1", [org_id])?;

    Ok(true)
}

/// The organization's folder of archives, relative to the data directory.
fn exports_folder(org_id: Id) -> std::path::PathBuf {
    Path::new("exports").join(org_id.to_string())
}

/// Deletes the organization's archives (`services::exports`), a batch at a time, noting each one's
/// file and the unfinished file of one being made, then whatever else lies in its folder of
/// archives, the folder too. An archive still being made is stopped so: its thread finds no row to
/// finish and removes what it wrote.
fn purge_exports(app: &App, org_id: Id) -> ApiResult<()> {
    in_batches(app, |tx| {
        let files: Vec<String> = query_all(
            tx,
            "DELETE FROM org_export WHERE id IN (SELECT id FROM org_export WHERE org_id = ?1 ORDER BY id LIMIT ?2) RETURNING file",
            (org_id, BATCH as i64),
            |row| row.get(0),
        )?;

        for file in &files {
            let path = Path::new("exports").join(file);
            remove_file_later(tx, org_id, &path)?;
            remove_file_later(tx, org_id, &path.with_extension("zip.part"))?;
        }

        Ok(files.len())
    })?;

    app.db.write(|tx| remove_file_later(tx, org_id, &exports_folder(org_id)))?;
    remove_noted_files(app)?;

    Ok(())
}

/// Deletes one project of the organization: its issues a batch at a time, with their attachments'
/// files, their entries of the search index and the links that name them, then its events, then
/// the project with what is left in it (`projects::remove_project`, which each module hears of).
fn purge_project(app: &App, org_id: Id, project_id: Id) -> ApiResult<()> {
    in_batches(app, |tx| {
        let ids: Vec<Id> = query_all(tx, "SELECT id FROM issue WHERE project_id = ?1 ORDER BY id LIMIT ?2", (project_id, SMALL_BATCH as i64), |row| row.get(0))?;

        if ids.is_empty() {
            return Ok(0);
        }

        let ids_json = serde_json::to_string(&ids)?;
        let mine = "(SELECT value FROM json_each(?1))";
        let mine_as_text = "(SELECT CAST(value AS TEXT) FROM json_each(?1))";
        let files: Vec<String> = query_all(tx, &format!("SELECT path FROM attachment WHERE issue_id IN {mine}"), [&ids_json], |row| row.get(0))?;

        for file in files {
            remove_file_later(tx, org_id, &Path::new("attachments").join(file))?;
        }

        tx.execute(&format!("DELETE FROM link WHERE from_kind = 'issue' AND from_id IN {mine_as_text}"), [&ids_json])?;
        tx.execute(&format!("DELETE FROM link WHERE to_kind = 'issue' AND to_id IN {mine_as_text}"), [&ids_json])?;
        tx.execute(&format!("DELETE FROM issue_fts WHERE rowid IN {mine}"), [&ids_json])?;
        tx.execute(&format!("DELETE FROM event WHERE issue_id IN {mine}"), [&ids_json])?;
        tx.execute(&format!("DELETE FROM issue WHERE id IN {mine}"), [&ids_json])?;

        Ok(ids.len())
    })?;

    in_batches(app, |tx| {
        Ok(tx.execute("DELETE FROM event WHERE id IN (SELECT id FROM event WHERE project_id = ?1 ORDER BY id LIMIT ?2)", (project_id, BATCH as i64))?)
    })?;

    in_batches(app, |tx| {
        let there: Option<i64> = query_one(tx, "SELECT 1 FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;

        if there.is_none() {
            return Ok(0);
        }

        for file in projects::remove_project(app, tx, project_id)? {
            remove_file_later(tx, org_id, &Path::new("attachments").join(file))?;
        }

        Ok(1)
    })?;

    Ok(())
}

/// Every table, of the core or of any module, with an `org_id` column whose rows do not simply
/// lose it when their organization goes (`ON DELETE SET NULL`), and whether it has row ids.
fn org_tables(connection: &Connection) -> ApiResult<Vec<(String, bool)>> {
    query_all(
        connection,
        "SELECT m.name, m.sql NOT LIKE '%WITHOUT ROWID%' FROM sqlite_master m
         WHERE m.type = 'table' AND m.name != 'organization' AND m.name NOT LIKE 'sqlite_%'
           AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) c WHERE c.name = 'org_id')
           AND NOT EXISTS (SELECT 1 FROM pragma_foreign_key_list(m.name) f WHERE f.\"from\" = 'org_id' AND f.on_delete = 'SET NULL')
         ORDER BY m.name",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// Deletes, a batch at a time, every row of the organization left in a table with an `org_id`
/// column: whatever its people, projects and modules did not take with them, in tables of modules
/// that came later too. A table whose rows others still point to waits until those are gone.
fn sweep(app: &App, org_id: Id) -> ApiResult<u64> {
    let mut left = app.read(org_tables)?;
    let mut total = 0;

    while !left.is_empty() {
        let mut blocked = Vec::new();
        let mut last_error = None;

        for (table, has_rowid) in &left {
            let sql = if *has_rowid {
                format!("DELETE FROM \"{table}\" WHERE rowid IN (SELECT rowid FROM \"{table}\" WHERE org_id = ?1 LIMIT {BATCH})")
            } else {
                format!("DELETE FROM \"{table}\" WHERE org_id = ?1")
            };

            match in_batches(app, |tx| Ok(tx.execute(&sql, [org_id])?)) {
                Ok(deleted) => total += deleted,
                Err(error) => {
                    last_error = Some(format!("{table}: {}", error.message));
                    blocked.push((table.clone(), *has_rowid));
                }
            }
        }

        if blocked.len() == left.len() {
            return Err(ApiError::internal(format!("rows of organization {org_id} could not be deleted ({})", last_error.unwrap_or_default())));
        }

        left = blocked;
    }

    Ok(total)
}
