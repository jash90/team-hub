//! Keys people store for themselves (`docs/runners.md` → Shared runners), such as their own
//! model key. Modules say which exist; the values are kept here, encrypted
//! with the instance key like every other secret, and no route gives one back.

use hub_core::runners::{PersonalKey, PersonalKeyState};
use hub_core::Id;
use rusqlite::Connection;

use crate::app::{App, Tx};
use crate::auth::AuthUser;
use crate::db::query_one;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{clear_secret, get_secret, set_secret};
use crate::services::{accounts, notifications, orgs};

const MAX_LENGTH: usize = 2000;
/// What `notification.kind` calls the news that joining an organization removed keys, and its text.
const REMOVED: &str = "personal_key";
const REMOVED_TEXT: &str = "The keys you saved while signed in through another organization were removed when you joined this one; save them again in Settings → My keys";

/// The keys the switched-on modules name, each once, in the modules' order.
pub fn known(app: &App) -> Vec<PersonalKey> {
    let mut keys: Vec<PersonalKey> = Vec::new();

    for key in app.enabled_modules().flat_map(|module| module.personal_keys()) {
        let valid = !key.name.is_empty() && key.name.chars().all(|character| character.is_ascii_lowercase() || character == '_');

        if valid && !keys.iter().any(|known| known.name == key.name) {
            keys.push(key);
        }
    }

    keys
}

/// Where a person's key is kept among the instance's secrets.
fn stored_as(user_id: Id, name: &str) -> String {
    format!("user:{user_id}:{name}")
}

fn spec(app: &App, name: &str) -> ApiResult<PersonalKey> {
    known(app).into_iter().find(|key| key.name == name).ok_or_else(|| ApiError::not_found("Key"))
}

/// The caller's keys: which are set, never what they hold.
pub fn list(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<Vec<PersonalKeyState>> {
    known(app)
        .into_iter()
        .map(|key| {
            let stored: Option<(String, String)> =
                query_one(connection, "SELECT hint, updated_at FROM secret WHERE name = ?1", [stored_as(user.id, &key.name)], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let (tail, updated_at) = stored.unzip();

            Ok(PersonalKeyState { name: key.name, label: key.label, hint: key.hint, set: tail.is_some(), tail, updated_at })
        })
        .collect()
}

/// A person changes their keys where they signed in themselves: a token that leaked should
/// not be enough to swap the key their work is billed to. Nor is a session confined to one
/// organization while the keys serve the person in another too (`orgs::refuse_shared`).
fn in_person(app: &App, connection: &Connection, user: &AuthUser) -> ApiResult<()> {
    if user.via_token {
        return Err(ApiError::forbidden("Your keys are changed in the browser, signed in, not with an API token"));
    }

    orgs::refuse_shared(app, connection, user)
}

pub fn set(app: &App, connection: &Connection, user: &AuthUser, name: &str, value: &str) -> ApiResult<()> {
    in_person(app, connection, user)?;
    let key = spec(app, name)?;
    let value = value.trim();

    if value.is_empty() || value.len() > MAX_LENGTH || value.chars().any(|character| character.is_control() || character.is_whitespace()) {
        return Err(ApiError::bad_request("A key is one line without spaces"));
    }

    // Deleted since the request came in, the account would leave the key behind.
    accounts::refuse_work(connection, user.id)?;

    let name = stored_as(user.id, &key.name);
    set_secret(connection, &app.config.secret_key, &name, value)?;
    // Written each time: saved again after signing in with a password, the key is the person's own.
    connection.execute("UPDATE secret SET confined_to = ?2 WHERE name = ?1", (&name, user.only_org()))?;

    Ok(())
}

/// Removes the keys of `user_id` that a session confined to another organization saved
/// (`secret.confined_to`), now that they are in `org_id` as well, and tells them there: whoever runs
/// the identity provider of that other one may have chosen the keys.
pub fn member_joined(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    // With the colon after the number: `user:1` begins the keys of user 12 as well.
    let removed = tx.execute("DELETE FROM secret WHERE name GLOB ?1 AND confined_to != ?2", (stored_as(user_id, "*"), org_id))?;

    if removed > 0 {
        notifications::notify_in_org(tx, user_id, org_id, REMOVED, REMOVED_TEXT)?;
    }

    Ok(())
}

pub fn clear(app: &App, connection: &Connection, user: &AuthUser, name: &str) -> ApiResult<()> {
    in_person(app, connection, user)?;
    let key = spec(app, name)?;

    clear_secret(connection, &stored_as(user.id, &key.name))
}

/// Whether that person has stored the key. For modules: to say early that work cannot start.
pub fn has(connection: &Connection, user_id: Id, name: &str) -> ApiResult<bool> {
    Ok(query_one(connection, "SELECT 1 FROM secret WHERE name = ?1", [stored_as(user_id, name)], |_| Ok(()))?.is_some())
}

/// A condition that holds when the person in `user_column` has stored the key whose name the
/// SQL expression `name_sql` gives, for a module's own statement (`'anthropic_api_key'`, or a
/// `CASE` that picks one per row). `name_sql` is built from the module's constants, never from
/// anything a caller sent.
pub fn stored_condition(user_column: &str, name_sql: &str) -> String {
    format!("EXISTS (SELECT 1 FROM secret WHERE secret.name = 'user:' || {user_column} || ':' || {name_sql})")
}

/// The value itself. For modules: to hand to a shared runner that has claimed that person's
/// work, or to send to the service the key is for on that person's behalf. It must not be
/// logged or stored anywhere else.
pub fn reveal(app: &App, connection: &Connection, user_id: Id, name: &str) -> ApiResult<Option<String>> {
    get_secret(connection, &app.config.secret_key, &stored_as(user_id, name))
}
