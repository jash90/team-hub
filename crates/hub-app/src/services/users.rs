use hub_core::text::{fold, handle_of};
use hub_core::{ApiToken, Id, Role, User};
use rusqlite::Connection;
use serde::Deserialize;

use crate::app::{App, Tx};
use crate::auth::{self, AuthUser, Session};
use crate::client::ClientIp;
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::invitations;
use crate::services::orgs::{self, OrgRole};

const COLUMNS: &str = "id, name, email, role, active, color, github_login";
const COLORS: [&str; 10] = ["#2563eb", "#db2777", "#059669", "#d97706", "#7c3aed", "#0891b2", "#dc2626", "#4d7c0f", "#c026d3", "#475569"];

fn map_user(row: &rusqlite::Row) -> rusqlite::Result<User> {
    let role: String = row.get(3)?;

    Ok(User {
        id: row.get(0)?,
        name: row.get(1)?,
        email: row.get(2)?,
        role: Role::parse(&role).unwrap_or(Role::Member),
        active: row.get(4)?,
        color: row.get(5)?,
        github_login: row.get(6)?,
    })
}

/// The people of `org_id`, active in it or not; those of other organizations stay unknown.
pub fn list_users(connection: &Connection, org_id: Id) -> ApiResult<Vec<User>> {
    let sql = format!("SELECT {COLUMNS} FROM user WHERE id IN (SELECT user_id FROM org_member WHERE org_id = ?1) ORDER BY name COLLATE NOCASE");

    query_all(connection, &sql, [org_id], map_user)
}

pub fn get_user(connection: &Connection, id: Id) -> ApiResult<User> {
    query_one(connection, &format!("SELECT {COLUMNS} FROM user WHERE id = ?1"), [id], map_user)?.ok_or_else(|| ApiError::not_found("User"))
}

pub fn user_name(connection: &Connection, id: Option<Id>) -> ApiResult<Option<String>> {
    match id {
        Some(id) => query_one(connection, "SELECT name FROM user WHERE id = ?1", [id], |row| row.get(0)),
        None => Ok(None),
    }
}

pub fn setup_required(connection: &Connection) -> ApiResult<bool> {
    let count: i64 = connection.query_row("SELECT count(*) FROM user", [], |row| row.get(0))?;

    Ok(count == 0)
}

pub(crate) fn clean_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid =
        email.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.') && !email.contains(char::is_whitespace));

    if valid {
        Ok(email)
    } else {
        Err(ApiError::bad_request("That does not look like an e-mail address"))
    }
}

fn clean_name(name: &str) -> ApiResult<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");

    if name.is_empty() || name.chars().count() > 80 {
        return Err(ApiError::bad_request("A name of 1 to 80 characters is required"));
    }

    Ok(name)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewUser {
    pub name: String,
    pub email: String,
    pub password: Option<String>,
    pub role: Option<Role>,
    pub github_login: Option<String>,
}

/// Creates an account and makes it a member of `org_id`.
pub fn create_user(connection: &Connection, org_id: Id, new: &NewUser) -> ApiResult<User> {
    let name = clean_name(&new.name)?;
    let email = clean_email(&new.email)?;
    let hash = new.password.as_deref().map(auth::hash_password).transpose()?;
    let taken: Option<Id> = query_one(connection, "SELECT id FROM user WHERE email = ?1", [&email], |row| row.get(0))?;

    if taken.is_some() {
        return Err(ApiError::conflict("Somebody already uses that e-mail address"));
    }

    let count: i64 = connection.query_row("SELECT count(*) FROM user", [], |row| row.get(0))?;
    let color = COLORS[count as usize % COLORS.len()];
    let github_login = new.github_login.as_deref().map(str::trim).filter(|login| !login.is_empty());

    let role = new.role.unwrap_or(Role::Member);

    connection.execute(
        "INSERT INTO user (email, name, password_hash, role, color, github_login, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (&email, &name, hash, role.as_str(), color, github_login, now_iso()),
    )?;
    let id = connection.last_insert_rowid();
    orgs::add_member(connection, org_id, id, OrgRole::for_role(role))?;

    get_user(connection, id)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UserPatch {
    pub name: Option<String>,
    pub email: Option<String>,
    pub role: Option<Role>,
    pub active: Option<bool>,
    pub password: Option<String>,
    /// Required when people change their own password.
    pub current_password: Option<String>,
    pub github_login: Option<String>,
}

/// Changes a user. People may change their own name, e-mail, password and GitHub login; role
/// and activity are for administrators, who cannot remove the last active administrator.
/// The e-mail address and the password belong to the account's owner alone: whoever could change
/// them for somebody else could sign in as that person. An administrator sends a link instead.
pub fn update_user(tx: &Tx, caller: &AuthUser, id: Id, patch: &UserPatch) -> ApiResult<User> {
    let own = caller.id == id;

    if !own {
        orgs::require_member(tx, caller.org, id)?;
    }

    let current = get_user(tx, id)?;

    if !own && !caller.is_admin() {
        return Err(ApiError::forbidden("You can only change your own account"));
    }

    // The form sends the address it shows; only a different one is a change.
    let new_email = patch.email.as_deref().map(clean_email).transpose()?.filter(|email| !email.eq_ignore_ascii_case(&current.email));

    if !own && (new_email.is_some() || patch.password.is_some()) {
        return Err(ApiError::forbidden("Only its owner can change an account's e-mail address or password; send a link to set a password instead"));
    }

    if (patch.role.is_some() || patch.active.is_some()) && !caller.is_admin() {
        return Err(ApiError::forbidden("Only an administrator can change roles"));
    }

    // The role and the activity are kept on the account, and so are the name and the GitHub login
    // another person would set, so they would change in every organization the person is in.
    // Until each organization keeps its own (TEAM-62), only one that has the person to itself
    // changes them.
    let renames = !own
        && (patch.name.as_deref().is_some_and(|name| name.trim() != current.name)
            || patch.github_login.as_deref().is_some_and(|login| Some(login.trim()).filter(|login| !login.is_empty()) != current.github_login.as_deref()));
    let account_wide =
        renames || patch.role.is_some_and(|role| role != current.role) || patch.active.is_some_and(|active| active != current.active);

    if account_wide && orgs::belongs_elsewhere(tx, caller.org, id)? {
        return Err(ApiError::conflict("This person belongs to another organization too, so their account cannot be changed here"));
    }

    let demotes = patch.role.is_some_and(|role| role != Role::Admin) || patch.active == Some(false);

    if demotes && current.role == Role::Admin && current.active {
        let sql = format!("SELECT count(*) FROM user WHERE role = 'admin' AND active = 1 AND {}", orgs::members_of("id"));
        let admins: i64 = tx.query_row(&sql, [caller.org], |row| row.get(0))?;

        if admins <= 1 {
            return Err(ApiError::conflict("This is the last administrator"));
        }
    }

    if let Some(name) = &patch.name {
        tx.execute("UPDATE user SET name = ?1 WHERE id = ?2", (clean_name(name)?, id))?;
    }

    if new_email.is_some() || patch.password.is_some() {
        let stored: Option<String> = tx.query_row("SELECT password_hash FROM user WHERE id = ?1", [id], |row| row.get(0))?;
        let confirmed = match (&stored, &patch.current_password) {
            (Some(hash), Some(current)) => auth::verify_password(current, hash),
            (None, _) => true,
            _ => false,
        };

        if !confirmed {
            return Err(ApiError::forbidden("The current password is not right"));
        }
    }

    if let Some(email) = new_email {
        let taken: Option<Id> = query_one(tx, "SELECT id FROM user WHERE email = ?1 AND id != ?2", (&email, id), |row| row.get(0))?;

        if taken.is_some() {
            return Err(ApiError::conflict("Somebody already uses that e-mail address"));
        }

        tx.execute("UPDATE user SET email = ?1 WHERE id = ?2", (email, id))?;
        invitations::forget(tx, id)?;
    }

    if let Some(role) = patch.role {
        tx.execute("UPDATE user SET role = ?1 WHERE id = ?2", (role.as_str(), id))?;
    }

    if let Some(active) = patch.active {
        tx.execute("UPDATE user SET active = ?1 WHERE id = ?2", (active, id))?;

        if !active {
            tx.execute("DELETE FROM session WHERE user_id = ?1", [id])?;
            invitations::forget(tx, id)?;
        }
    }

    if let Some(password) = &patch.password {
        tx.execute("UPDATE user SET password_hash = ?1 WHERE id = ?2", (auth::hash_password(password)?, id))?;
        invitations::forget(tx, id)?;
    }

    if let Some(login) = &patch.github_login {
        let login = Some(login.trim()).filter(|login| !login.is_empty());
        tx.execute("UPDATE user SET github_login = ?1 WHERE id = ?2", (login, id))?;
    }

    get_user(tx, id)
}

/// Signs a person out everywhere but in the browser that asks: after their password or address
/// has changed, a session somebody else may hold ends with it. API tokens stay, so runners and
/// the desktop app keep working; their owner can revoke them.
pub fn end_other_sessions(tx: &Tx, user_id: Id, keep_token: Option<&str>) -> ApiResult<()> {
    let keep = keep_token.map(auth::digest).unwrap_or_default();
    tx.execute("DELETE FROM session WHERE user_id = ?1 AND id != ?2", (user_id, keep))?;

    Ok(())
}

pub fn login(app: &App, email: &str, password: &str, client: &ClientIp) -> ApiResult<(User, Session)> {
    // Addresses are stored in lower case, so `Anna@Example.com` finds the account too.
    let email = email.trim().to_lowercase();
    auth::count_login_attempt(&email, client)?;

    let found: Option<(Id, Option<String>)> = app.read(|connection| {
        query_one(connection, "SELECT id, password_hash FROM user WHERE email = ?1 AND active = 1", [&email], |row| Ok((row.get(0)?, row.get(1)?)))
    })?;
    let verified = found.and_then(|(id, hash)| hash.filter(|hash| auth::verify_password(password, hash)).map(|_| id));
    let Some(id) = verified else { return Err(ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "bad_credentials", "Wrong e-mail or password")) };

    auth::forget_login_attempts(&email, client);

    app.db.write(|tx| Ok((get_user(tx, id)?, auth::create_session(tx, id)?)))
}

/// The member of `org_id` a piece of text names: an e-mail, a full name, or a mention handle
/// (`anna.nowak`). People of other organizations are not found.
pub fn resolve_user(connection: &Connection, org_id: Id, text: &str) -> ApiResult<Option<Id>> {
    let wanted = fold(text.trim().trim_start_matches('@'));
    let sql = format!("SELECT id, name, email FROM user WHERE {}", orgs::members_of("id"));
    let users = query_all(connection, &sql, [org_id], |row| Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;

    Ok(users
        .into_iter()
        .find(|(_, name, email)| {
            fold(email) == wanted || fold(name) == wanted || handle_of(name) == wanted || fold(email.split('@').next().unwrap_or("")) == wanted
        })
        .map(|(id, _, _)| id))
}

pub fn list_tokens(connection: &Connection, user_id: Id) -> ApiResult<Vec<ApiToken>> {
    query_all(connection, "SELECT id, name, hint, created_at, last_used_at FROM api_token WHERE user_id = ?1 ORDER BY id DESC", [user_id], |row| {
        Ok(ApiToken { id: row.get(0)?, name: row.get(1)?, hint: row.get(2)?, created_at: row.get(3)?, last_used_at: row.get(4)? })
    })
}

/// Creates an API token for `user_id` in `org_id` and returns it in the clear, once; only its
/// hash is stored.
pub fn create_token(connection: &Connection, user_id: Id, org_id: Id, name: &str) -> ApiResult<String> {
    let name = name.trim();

    if name.is_empty() {
        return Err(ApiError::bad_request("Give the token a name"));
    }

    let token = format!("{}{}", auth::TOKEN_PREFIX, auth::random_token()?);
    let hint = format!("…{}", &token[token.len() - 4..]);

    connection.execute(
        "INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (user_id, name, auth::digest(&token), hint, now_iso(), org_id),
    )?;

    Ok(token)
}

pub fn delete_token(connection: &Connection, user_id: Id, token_id: Id) -> ApiResult<()> {
    let deleted = connection.execute("DELETE FROM api_token WHERE id = ?1 AND user_id = ?2", (token_id, user_id))?;

    if deleted == 0 {
        return Err(ApiError::not_found("Token"));
    }

    Ok(())
}
