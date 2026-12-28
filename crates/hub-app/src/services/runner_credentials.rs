//! What a shared runner signs in with (TEAM-221, `docs/runners.md`): a credential for one organization,
//! which acts as one runner and as no person. An owner of the organization makes it, and it can do no more
//! than they can: once they own the organization no longer, or are suspended, nothing signs in with it.
//! It reaches only the routes a runner needs (`auth::RunnerOrMember`), and there only the work it holds.

use hub_core::{AuditKind, Id, Role, RunnerCredential};
use rusqlite::Connection;
use serde_json::json;

use crate::app::{App, Tx};
use crate::auth::{self, AuthUser, SignedRunner};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::Target;
use crate::services::orgs::OrgRole;

/// What a runner's credential starts with. An API token starts with `auth::TOKEN_PREFIX`, which this does not.
pub const PREFIX: &str = "thr_";

const LONGEST_NAME: usize = 80;

/// Whether credential `c` lets anybody in now, asked at each request: whoever made it (`u`, `m`) owns the
/// organization still. One made in a session that was confined (`AuthUser::confined`) does not serve the
/// instance's administrator, nor anybody while the instance has single sign-on off (`?2`, `Config::sso`),
/// as an API token made in one does not.
const WORKS: &str = "(u.active = 1 AND coalesce(m.active = 1 AND m.role = 'owner', 0) AND (c.confined = 0 OR (?2 AND u.role != 'admin')))";

/// Whether credential `c` may take agent runs now: whoever let it (`agent_runs_by`) runs the instance
/// still, as a shared runner that works with an API token takes them only while its person does.
const AGENT_RUNS: &str = "EXISTS (SELECT 1 FROM user a WHERE a.id = c.agent_runs_by AND a.role = 'admin' AND a.active = 1)";

const JOINED: &str = "runner_credential c JOIN user u ON u.id = c.user_id LEFT JOIN org_member m ON m.org_id = c.org_id AND m.user_id = c.user_id";

/// Whether the runner of row `n` in a module's table of runners (`org_id`, `id`, `user_id`) is gone for good
/// (TEAM-230): it signed in with a credential of its own, as only such a runner is nobody's, and that was
/// revoked or went with whoever made it. A new credential makes a new runner, so nobody takes what was
/// left for this one. A credential that lets nobody in for now ([`WORKS`]) is still there.
pub const GONE: &str = "(n.user_id IS NULL AND NOT EXISTS (SELECT 1 FROM runner_credential c WHERE c.org_id = n.org_id AND c.runner_id = n.id))";

/// The credentials of the caller's organization, for its owners, and for the instance's administrator
/// acting in it, who decides which take agent runs. `sso`: whether the instance has single sign-on on.
pub fn list(connection: &Connection, caller: &AuthUser, sso: bool) -> ApiResult<Vec<RunnerCredential>> {
    if !caller.is_operator() {
        caller.require_owner()?;
    }

    query_all(
        connection,
        &format!("SELECT c.id, c.name, c.hint, {AGENT_RUNS}, c.user_id, {WORKS}, c.created_at, c.last_used_at FROM {JOINED} WHERE c.org_id = ?1 ORDER BY c.id DESC"),
        (caller.org, sso),
        |row| {
            Ok(RunnerCredential {
                id: row.get(0)?,
                name: row.get(1)?,
                hint: row.get(2)?,
                agent_runs: row.get(3)?,
                user_id: row.get(4)?,
                works: row.get(5)?,
                created_at: row.get(6)?,
                last_used_at: row.get(7)?,
            })
        },
    )
}

/// Makes a credential of the caller's organization and returns it in the clear, once; only its hash is
/// stored. The runner it signs in is given its id here, so that no other runner can take it.
pub fn create(tx: &Tx, caller: &AuthUser, name: &str, agent_runs: bool) -> ApiResult<String> {
    in_person(caller)?;
    caller.require_owner()?;

    if agent_runs {
        may_let_agent_runs(caller)?;
    }

    let name = name.trim();

    if name.is_empty() || name.chars().count() > LONGEST_NAME || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!("Give the runner's credential a name of at most {LONGEST_NAME} characters")));
    }

    let token = format!("{PREFIX}{}", auth::random_token()?);
    let hint = format!("…{}", &token[token.len() - 4..]);
    let runner_id = format!("runner-{}", &auth::random_token()?[..16]);
    tx.execute(
        "INSERT INTO runner_credential (org_id, user_id, name, runner_id, token_hash, hint, agent_runs_by, confined, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (caller.org, caller.id, name, runner_id, auth::digest(&token), hint, agent_runs.then_some(caller.id), caller.confined, &tx.now),
    )?;
    let target = Target::new("runner_credential", Some(tx.last_insert_rowid()), name);
    tx.audit(caller.org, AuditKind::RunnerCredentialCreated, target, json!({ "agentRuns": agent_runs }))?;

    Ok(token)
}

/// Lets a credential of the caller's organization take agent runs, or takes that back: the instance's
/// administrator alone, because the model keys of the organization's people then reach its runner.
pub fn set_agent_runs(tx: &Tx, caller: &AuthUser, id: Id, allowed: bool) -> ApiResult<()> {
    in_person(caller)?;
    may_let_agent_runs(caller)?;
    let found: Option<(String, bool)> =
        query_one(tx, &format!("SELECT c.name, {AGENT_RUNS} FROM runner_credential c WHERE c.id = ?1 AND c.org_id = ?2"), (id, caller.org), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let (name, before) = found.ok_or_else(not_found)?;
    tx.execute("UPDATE runner_credential SET agent_runs_by = ?1 WHERE id = ?2", (allowed.then_some(caller.id), id))?;

    if before != allowed {
        let target = Target::new("runner_credential", Some(id), name);
        tx.audit(caller.org, AuditKind::RunnerCredentialChanged, target, json!({ "agentRuns": { "from": before, "to": allowed } }))?;
    }

    Ok(())
}

/// Revokes a credential of the caller's organization: its runner is refused from its next request on, and
/// the modules end or give back what it was to do ([`GONE`]).
pub fn revoke(tx: &Tx, caller: &AuthUser, id: Id) -> ApiResult<()> {
    in_person(caller)?;
    caller.require_owner()?;
    let name: Option<String> =
        query_one(tx, "DELETE FROM runner_credential WHERE id = ?1 AND org_id = ?2 RETURNING name", (id, caller.org), |row| row.get(0))?;
    let name = name.ok_or_else(not_found)?;

    tx.audit(caller.org, AuditKind::RunnerCredentialRevoked, Target::new("runner_credential", Some(id), name), json!({}))
}

/// The runner that signs in with `token`, as a caller; `None` when the token is unknown, was revoked, or
/// belongs to somebody who no longer owns the organization ([`WORKS`]).
///
/// The caller is nobody: its id is no account's, so that nothing which compares the caller with the
/// person who asked for a run or a job, or whose runner carries it out, takes the runner for whoever made
/// the credential. It has an owner's sight of the organization's projects, and no person's own things.
pub fn caller_for(app: &App, token: &str) -> ApiResult<Option<AuthUser>> {
    let hash = auth::digest(token);
    let found = app.read(|connection| {
        query_one(
            connection,
            &format!("SELECT c.org_id, c.name, c.runner_id, {AGENT_RUNS}, c.confined, c.id, c.last_used_at FROM {JOINED} WHERE c.token_hash = ?1 AND {WORKS}"),
            (&hash, app.config.sso),
            |row| {
                let runner = SignedRunner { id: row.get(2)?, name: row.get(1)?, agent_runs: row.get(3)? };
                let user = AuthUser {
                    id: NOBODY,
                    name: format!("Runner {}", runner.name),
                    email: String::new(),
                    role: Role::Member,
                    org: row.get(0)?,
                    org_role: OrgRole::Owner,
                    via_token: true,
                    confined: row.get(4)?,
                    runner: Some(runner),
                    through: Vec::new(),
                };

                Ok((user, row.get::<_, Id>(5)?, row.get::<_, Option<String>>(6)?))
            },
        )
    })?;
    let Some((user, id, last_used)) = found else { return Ok(None) };
    let now = now_iso();

    // Once a day, as for an API token: a runner asks every few seconds.
    if last_used.is_none_or(|at| !at.starts_with(&now[..10])) {
        app.db.write(|tx| Ok(tx.execute("UPDATE runner_credential SET last_used_at = ?1 WHERE id = ?2", (&now, id))?))?;
    }

    Ok(Some(user))
}

/// The number of no account: they start at 1.
const NOBODY: Id = 0;

/// Refuses the name a runner gives itself (`runner_id`, stable for the runner) when it is another's: a
/// runner with a credential is the one its credential names, and nobody else is.
pub fn check_runner_id(connection: &Connection, caller: &AuthUser, runner_id: &str) -> ApiResult<()> {
    let theirs = match &caller.runner {
        Some(runner) => runner.id == runner_id,
        None => query_one(connection, "SELECT 1 FROM runner_credential WHERE org_id = ?1 AND runner_id = ?2", (caller.org, runner_id), |_| Ok(()))?.is_none(),
    };

    if theirs {
        Ok(())
    } else {
        Err(ApiError::conflict("That runner id belongs to somebody else's runner"))
    }
}

/// A credential outlives the session it is made in, and hands the organization's work to a machine: a
/// token that leaked, or a runner's, makes none and takes none away.
fn in_person(caller: &AuthUser) -> ApiResult<()> {
    if caller.via_token {
        return Err(ApiError::forbidden("Runner credentials are managed in the browser, signed in, not with an API token"));
    }

    Ok(())
}

fn may_let_agent_runs(caller: &AuthUser) -> ApiResult<()> {
    if caller.is_operator() {
        Ok(())
    } else {
        Err(ApiError::forbidden("Only the administrator of this instance decides whether a runner's credential takes agent runs: people's own model keys reach that runner"))
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("Runner credential")
}
