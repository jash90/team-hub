use hub_core::text::{fold, handle_of};
use hub_core::{ApiToken, AuditKind, Id, OrgRole, Role, User};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::app::{Actor, App, Tx};
use crate::auth::{self, AuthUser, Session};
use crate::client::ClientIp;
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, change, Target};
use crate::services::invitations;
use crate::services::{account_deletion, accounts, joining, membership, orgs, signup};

const COLUMNS: &str = "id, name, email, role, active, color, github_login";
/// The same, of a member of an organization, with their role in it; active means active in it too.
const MEMBER_COLUMNS: &str = "u.id, u.name, u.email, u.role, u.active AND m.active, u.color, u.github_login, m.role";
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
        org_role: None,
        former: None,
        deleted: None,
    })
}

fn map_member(row: &rusqlite::Row) -> rusqlite::Result<User> {
    let org_role: String = row.get(7)?;

    Ok(User { org_role: Some(OrgRole::parse(&org_role).unwrap_or(OrgRole::Member)), ..map_user(row)? })
}

/// The people of `org_id`, active in it or not, with their roles in it; those of other
/// organizations stay unknown.
pub fn list_users(connection: &Connection, org_id: Id) -> ApiResult<Vec<User>> {
    let sql = format!("SELECT {MEMBER_COLUMNS} FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1 ORDER BY u.name COLLATE NOCASE");

    query_all(connection, &sql, [org_id], map_member)
}

/// Everybody who has left `org_id` or was removed from it, whether its work still names them or
/// not: what the pages show of them wherever it does, their name and colour, and nothing the
/// organization no longer has a reason to know (their address). Somebody who has come back is a
/// member again, not a former one. One whose account was deleted (`account_deletion`) says so.
pub fn former_members(connection: &Connection, org_id: Id) -> ApiResult<Vec<User>> {
    query_all(
        connection,
        "SELECT u.id, u.name, u.color, u.deleted_at IS NOT NULL FROM org_former_member f JOIN user u ON u.id = f.user_id
         WHERE f.org_id = ?1 AND u.id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)
         ORDER BY u.name COLLATE NOCASE",
        [org_id],
        |row| {
            Ok(User {
                id: row.get(0)?,
                name: row.get(1)?,
                email: String::new(),
                role: Role::Member,
                active: false,
                color: row.get(2)?,
                github_login: None,
                org_role: None,
                former: Some(true),
                deleted: row.get::<_, bool>(3)?.then_some(true),
            })
        },
    )
}

/// A person of `org_id`, active in it or not, with their role in it.
pub fn get_member(connection: &Connection, org_id: Id, id: Id) -> ApiResult<User> {
    let sql = format!("SELECT {MEMBER_COLUMNS} FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1 WHERE u.id = ?2");

    query_one(connection, &sql, (org_id, id), map_member)?.ok_or_else(|| ApiError::not_found("User"))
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

/// An address as accounts keep it, in lower case; an error for text that is no address, and for one
/// that only a deleted account has (`account_deletion::DELETED_DOMAIN`).
pub fn clean_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && domain != account_deletion::DELETED_DOMAIN && !email.contains(char::is_whitespace)
    });

    if valid {
        Ok(email)
    } else {
        Err(ApiError::bad_request("That does not look like an e-mail address"))
    }
}

pub(crate) fn clean_name(name: &str) -> ApiResult<String> {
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
}

/// Creates an account and makes it a member of `org_id` with `org_role`. `new.role` is its role on
/// the instance: whoever calls this decides whether the caller may give that one.
pub fn create_user(tx: &Tx, org_id: Id, org_role: OrgRole, new: &NewUser) -> ApiResult<User> {
    let name = clean_name(&new.name)?;
    let email = clean_email(&new.email)?;
    let hash = new.password.as_deref().map(auth::hash_password).transpose()?;
    let id = insert_account(tx, &name, &email, hash, new.role.unwrap_or(Role::Member))?;
    orgs::add_member(tx, org_id, id, org_role)?;

    get_member(tx, org_id, id)
}

/// The account an import makes for somebody known only where it reads from: no password, and switched
/// off in `org_id` from the start, so it takes no place there (`limits::people_full`).
pub fn create_switched_off(connection: &Connection, org_id: Id, name: &str, email: &str) -> ApiResult<User> {
    let id = insert_account(connection, &clean_name(name)?, &clean_email(email)?, None, Role::Member)?;
    connection.execute(
        "INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (?1, ?2, ?3, 0, ?4)",
        (org_id, id, OrgRole::Member.as_str(), now_iso()),
    )?;

    get_member(connection, org_id, id)
}

/// An account somebody registers for themselves (TEAM-64): a member of the instance, in no
/// organization until it founds one or an owner lets it in (`membership::NEWCOMER`).
pub(crate) fn create_newcomer(connection: &Connection, name: &str, email: &str, password: &str) -> ApiResult<User> {
    let name = clean_name(name)?;
    let email = clean_email(email)?;
    let hash = auth::hash_password(password)?;
    let id = insert_account(connection, &name, &email, Some(hash), Role::Member)?;

    get_user(connection, id)
}

/// Whether an account has `email` already, which a new account would not take
/// (`insert_account`): one nobody has claimed gives its address up (`UNCLAIMED`).
pub(crate) fn address_taken(connection: &Connection, email: &str) -> ApiResult<bool> {
    let sql = format!("SELECT 1 FROM user u WHERE u.email = ?1 AND NOT ({UNCLAIMED})");
    let found: Option<i64> = query_one(connection, &sql, (email, now_iso()), |row| row.get(0))?;

    Ok(found.is_some())
}

pub(crate) fn address_in_use() -> ApiError {
    ApiError::conflict("Somebody already uses that e-mail address")
}

/// Refuses `email` as the address of `user_id` when another account has it, or when it is kept from
/// new accounts (`accounts::is_barred`), which is answered the same.
pub(crate) fn refuse_taken(tx: &Tx, email: &str, user_id: Id) -> ApiResult<()> {
    let other: Option<Id> = query_one(tx, "SELECT id FROM user WHERE email = ?1 AND id != ?2", (email, user_id), |row| row.get(0))?;

    if other.is_some() || accounts::is_barred(tx.app(), tx, email)? {
        return Err(address_in_use());
    }

    Ok(())
}

/// An account for an address an organization invites (`invitations::invite_address`): the name
/// the owner typed, no password and no organization, so nobody signs in with it until the
/// invitation is accepted. An address kept from new accounts gets one that is suspended from the
/// start and a mail about it in `language` (`accounts::pass_bar_on`): the owner reads what they would
/// for any address.
pub(crate) fn create_account(tx: &Tx, name: &str, email: &str, language: &str) -> ApiResult<Id> {
    let user_id = insert_account(tx, name, email, None, Role::Member)?;
    accounts::pass_bar_on(tx, email, user_id, language)?;

    Ok(user_id)
}

/// An account without a password for somebody an organization's identity provider let in (`sso::sign_in`), who gets
/// their identity there in the same transaction: until then nobody has claimed it.
pub(crate) fn create_let_in(tx: &Tx, name: &str, email: &str) -> ApiResult<Id> {
    insert_account(tx, name, email, None, Role::Member)
}

/// Confirms that whoever holds the session of `user_id` knows the account's password, for what a session left open
/// somewhere must not be enough for. Counted like signing in with it.
pub(crate) fn confirm_password(app: &App, user_id: Id, password: &str, client: &ClientIp) -> ApiResult<()> {
    let (email, hash): (String, Option<String>) = app.read(|connection| {
        Ok(connection.query_row("SELECT email, password_hash FROM user WHERE id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?)
    })?;

    auth::count_login_attempt(&app.sign_in_limits, &email, client)?;

    if !hash.is_some_and(|hash| auth::verify_password(password, &hash)) {
        return Err(ApiError::forbidden("The current password is not right"));
    }

    auth::forget_login_attempts(&app.sign_in_limits, &email, client);

    Ok(())
}

/// An account nobody has claimed: one an invitation made for an address (`create_account`) that
/// never got a password nor an identity (`membership::CLAIMED`), is in no organization and never was, has
/// no work and no link still working, and that no invitation still waiting is for (`?2`, now). The invitation that made it is the only reason
/// it exists; once that is withdrawn or has expired, the account would only keep the address from
/// registering or being added afresh. A suspended one (`accounts`) keeps it: the suspension would go
/// with the account, and the address come back without it. The row of a deleted one
/// (`account_deletion`) is never deleted.
pub(crate) const UNCLAIMED: &str = concat!("NOT ", membership::claimed!(), " AND u.role = 'member' AND u.active = 1 AND u.deleted_at IS NULL
    AND NOT EXISTS (SELECT 1 FROM org_member m WHERE m.user_id = u.id)
    AND NOT EXISTS (SELECT 1 FROM org_former_member f WHERE f.user_id = u.id)
    AND NOT EXISTS (SELECT 1 FROM password_link p WHERE p.user_id = u.id AND p.expires_at > ?2)
    AND NOT EXISTS (SELECT 1 FROM invitation i WHERE i.user_id = u.id AND i.expires_at > ?2)
    AND NOT EXISTS (SELECT 1 FROM issue w WHERE w.assignee_id = u.id OR w.reporter_id = u.id)
    AND NOT EXISTS (SELECT 1 FROM comment c WHERE c.author_id = u.id)");

/// Deletes `user_id` when nobody has claimed it (`UNCLAIMED`), after its last invitation went.
pub(crate) fn drop_unclaimed(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute(&format!("DELETE FROM user WHERE id IN (SELECT u.id FROM user u WHERE u.id = ?1 AND {UNCLAIMED})"), (user_id, now_iso()))?;

    Ok(())
}

/// Deletes up to `limit` accounts nobody has claimed (`UNCLAIMED`), whoever they were for, and says
/// how many went: a deleted organization leaves the people who were only its own (TEAM-201). An
/// invitation keeps its account even once expired: its owner may still send it again, and it would
/// go with the account.
pub(crate) fn drop_all_unclaimed(connection: &Connection, limit: usize) -> ApiResult<usize> {
    let sql = format!(
        "DELETE FROM user WHERE id IN (
             SELECT u.id FROM user u WHERE {UNCLAIMED} AND NOT EXISTS (SELECT 1 FROM invitation i WHERE i.user_id = u.id) LIMIT ?1)"
    );

    Ok(connection.execute(&sql, (limit as i64, now_iso()))?)
}

fn insert_account(connection: &Connection, name: &str, email: &str, hash: Option<String>, role: Role) -> ApiResult<Id> {
    // An account an invitation made, whose invitations have all expired, gives the address up.
    connection.execute(&format!("DELETE FROM user WHERE id IN (SELECT u.id FROM user u WHERE u.email = ?1 AND {UNCLAIMED})"), (email, now_iso()))?;
    let taken: Option<Id> = query_one(connection, "SELECT id FROM user WHERE email = ?1", [email], |row| row.get(0))?;

    if taken.is_some() {
        return Err(address_in_use());
    }

    let count: i64 = connection.query_row("SELECT count(*) FROM user", [], |row| row.get(0))?;
    let color = COLORS[count as usize % COLORS.len()];

    connection.execute(
        "INSERT INTO user (email, name, password_hash, role, color, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (email, name, hash, role.as_str(), color, now_iso()),
    )?;

    Ok(connection.last_insert_rowid())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UserPatch {
    pub name: Option<String>,
    pub email: Option<String>,
    /// The role on the instance, which only its administrator gives or takes.
    pub role: Option<Role>,
    /// The role in the caller's organization, which its owners give or take.
    pub org_role: Option<OrgRole>,
    /// Whether the person is active in the caller's organization, which its owners decide.
    pub active: Option<bool>,
    pub password: Option<String>,
    /// Required when people change their own password.
    pub current_password: Option<String>,
}

/// Whether `typed` is `name` as `clean_name` keeps it: the form sends what it shows.
fn same_name(typed: &str, name: &str) -> bool {
    typed.split_whitespace().collect::<Vec<_>>().join(" ") == name
}

/// Changes a user. People change their own name, e-mail and password: these are the account's,
/// the same in every organization the person is in, so nobody else changes them. An owner sends
/// a link to set a password instead. The role in the organization, and whether the person is
/// active in it, are its owners' (TEAM-62): they write the membership alone, and an organization
/// keeps an active owner who can sign in. The role on the instance is its administrator's, who
/// cannot leave it without one who can sign in; they give and take it in an organization they do
/// not own as well, since an owner may make them a member of it.
/// A confined caller (`AuthUser::confined`) changes neither their address nor their password, nor
/// their name while they are in another organization too.
/// The GitHub login is not changed here: it is the account a person linked through the GitHub
/// App, and only linking sets it.
pub fn update_user(tx: &Tx, caller: &AuthUser, id: Id, patch: &UserPatch) -> ApiResult<User> {
    let own = caller.id == id;

    if !own {
        // A deactivated person is still one of the organization's, to be reactivated.
        orgs::require_member(tx, caller.org, id)?;
    }

    let current = get_member(tx, caller.org, id)?;

    let changes_role = patch.role.is_some_and(|role| role != current.role);
    // The instance's administrator gives and takes its role in an organization they act in
    // without owning it; the rest stays the owners'.
    let operates = !own && caller.is_operator() && patch.name.is_none() && patch.org_role.is_none() && patch.active.is_none();

    if !own && !caller.is_owner() && !operates {
        return Err(ApiError::forbidden("You can only change your own account"));
    }

    // The form sends what it shows; only a different value is a change.
    let new_email = patch.email.as_deref().map(clean_email).transpose()?.filter(|email| !email.eq_ignore_ascii_case(&current.email));
    let renames = !own && patch.name.as_deref().is_some_and(|name| !same_name(name, &current.name));

    if renames {
        return Err(ApiError::forbidden("Only the person changes their own name"));
    }

    if !own && (new_email.is_some() || patch.password.is_some()) {
        return Err(ApiError::forbidden("Only its owner can change an account's e-mail address or password; send a link to set a password instead"));
    }

    if (patch.org_role.is_some() || patch.active.is_some()) && !caller.is_owner() {
        return Err(ApiError::forbidden("Only an owner of the organization can change roles"));
    }

    if changes_role && !caller.is_operator() {
        return Err(ApiError::forbidden("Only the administrator of this instance can do that"));
    }

    // Switched on again, an administrator of the instance has its powers back, with any API token
    // they kept: theirs to give back is the instance administrator's, as an invitation is (`invite`).
    if patch.active == Some(true) && !current.active && current.role == Role::Admin && !caller.is_operator() {
        return Err(ApiError::forbidden("Only the administrator of this instance can do that"));
    }

    // Only the instance's administrator lifts a suspension, and a suspended account is not made an
    // administrator of the instance either: none of those is suspended.
    if patch.active == Some(true) || (changes_role && patch.role == Some(Role::Admin)) {
        accounts::refuse_if_suspended(tx, id)?;
    }

    let demoted = patch.org_role.is_some_and(|role| role != OrgRole::Owner);

    if demoted && current.org_role == Some(OrgRole::Owner) && current.active && orgs::other_owners(tx, caller.org, id)? == 0 {
        return Err(ApiError::conflict("This is the last owner of the organization"));
    }

    if changes_role && current.role == Role::Admin && membership::other_operators(tx, id)? == 0 {
        return Err(ApiError::conflict("This is the last administrator of this instance"));
    }

    if own {
        if new_email.is_some() || patch.password.is_some() {
            caller.refuse_confined()?;
        }

        // Their other organizations show the name too. A password changes it, also one that opens none of them.
        if patch.name.as_deref().is_some_and(|name| !same_name(name, &current.name)) && orgs::belongs_elsewhere(tx, caller.org, id)? {
            caller.refuse_confined()?;
        }

        change_own(tx, id, &current.email, patch)?;
    }

    if let Some(role) = patch.role {
        tx.execute("UPDATE user SET role = ?1 WHERE id = ?2", (role.as_str(), id))?;

        // A link an owner sent before would hand whoever reads it an account that administers the
        // instance, which it was not sent for. One sent to an administrator who becomes a member
        // stays: it hands over less than it was sent for, and an owner who only acts in the
        // organization must not withdraw it by taking the role away and giving it back.
        if changes_role && role == Role::Admin {
            invitations::forget_all(tx, id)?;
        }
    }

    if let Some(role) = patch.org_role {
        tx.execute("UPDATE org_member SET role = ?1 WHERE org_id = ?2 AND user_id = ?3", (role.as_str(), caller.org, id))?;

        if demoted {
            invitations::forget_handed_over(tx, caller.org, id)?;
        }
    }

    // In this organization alone: the person stays active in their others, and so do their
    // sessions there.
    if let Some(active) = patch.active {
        membership::set_active(tx, caller.org, id, active)?;
    }

    get_member(tx, caller.org, id)
}

/// What a person changes of their own account, whose address is `current_email`: the name, and
/// the address and password once they give the current password. The rest of `patch` is not
/// theirs to change here. A newcomer in no organization changes the same (`change_newcomer`).
fn change_own(tx: &Tx, id: Id, current_email: &str, patch: &UserPatch) -> ApiResult<()> {
    // The form sends what it shows; only a different value is a change.
    let new_email = patch.email.as_deref().map(clean_email).transpose()?.filter(|email| !email.eq_ignore_ascii_case(current_email));

    if let Some(name) = &patch.name {
        tx.execute("UPDATE user SET name = ?1 WHERE id = ?2", (clean_name(name)?, id))?;
    }

    if new_email.is_some() || patch.password.is_some() {
        let stored: Option<String> = tx.query_row("SELECT password_hash FROM user WHERE id = ?1", [id], |row| row.get(0))?;
        // An account without a password gets one through a link to its address alone: a session does
        // not show that whoever holds it owns the account.
        let confirmed = match (&stored, &patch.current_password) {
            (Some(hash), Some(current)) => auth::verify_password(current, hash),
            _ => false,
        };

        if !confirmed {
            return Err(ApiError::forbidden("The current password is not right"));
        }
    }

    if let Some(email) = new_email {
        refuse_taken(tx, &email, id)?;
        // A typed address proves nothing until a link sent there is used (`invitations::ANSWERABLE`).
        tx.execute("UPDATE user SET email = ?1, email_proven = 0 WHERE id = ?2", (email, id))?;
        // What was sent to the old address goes, from every organization: changed back, the
        // address must not make an invitation answerable again, nor confirm it.
        invitations::forget_all(tx, id)?;
        signup::forget_address_link(tx, id)?;
        // Owners were asked in the name of the old address.
        joining::withdraw_all(tx, id)?;
    }

    if let Some(password) = &patch.password {
        tx.execute("UPDATE user SET password_hash = ?1 WHERE id = ?2", (auth::hash_password(password)?, id))?;
        invitations::forget_password_link(tx, id)?;
    }

    Ok(())
}

/// Whether `patch` changes the address of an account whose address is `current`, as `change_own`
/// counts a change: the form sends what it shows.
pub fn changes_email(current: &str, patch: &UserPatch) -> bool {
    patch.email.as_deref().is_some_and(|email| !email.trim().eq_ignore_ascii_case(current))
}

/// Somebody whose session acts in no organization changes their own account (`change_own`): roles and being
/// active are an organization's.
pub fn change_newcomer(tx: &Tx, id: Id, patch: &UserPatch) -> ApiResult<User> {
    if patch.role.is_some() || patch.org_role.is_some() || patch.active.is_some() {
        return Err(auth::no_organization());
    }

    // Deleted since the request came in, the account is not given a name again.
    accounts::refuse_work(tx, id)?;
    let current = get_user(tx, id)?;
    change_own(tx, id, &current.email, patch)?;

    get_user(tx, id)
}

/// The audit log's entries for what an owner, or the instance's administrator, changed of a
/// person in the caller's organization, `before` and `after` being the person as `get_member`
/// reads them: their role in it, whether they are active in it, their role on the instance. Only
/// what differs: the form sends what it shows. Written by the two routes that call `update_user`, with
/// what they read before it.
pub fn audit_changes(tx: &Tx, caller: &AuthUser, before: &User, after: &User) -> ApiResult<()> {
    let target = || Target::new("user", Some(after.id), after.name.clone());

    if before.org_role != after.org_role {
        let role = change(before.org_role.map(OrgRole::as_str), after.org_role.map(OrgRole::as_str));
        tx.audit(caller.org, AuditKind::MemberRoleChanged, target(), json!({ "role": role }))?;
    }

    if before.active != after.active {
        tx.audit(caller.org, if after.active { AuditKind::MemberActivated } else { AuditKind::MemberDeactivated }, target(), json!({}))?;
    }

    // The role on the instance is the account's, whichever organization it was changed from: the
    // log of every organization the person is one of the people of says so, as a module switched
    // for all of them does. One the administrator is none of the people of reads that the
    // administrator of the instance did it, not which account.
    if before.role != after.role {
        let detail = json!({ "role": change(before.role.as_str(), after.role.as_str()) });
        let orgs: Vec<Id> = query_all(tx, "SELECT org_id FROM org_member WHERE user_id = ?1 ORDER BY org_id", [after.id], |row| row.get(0))?;

        for org_id in orgs {
            let shown = audit::as_operator(tx, &tx.actor, org_id)?;
            audit::record(tx, &shown, org_id, AuditKind::MemberInstanceRoleChanged, target(), detail.clone())?;
        }
    }

    Ok(())
}

/// Signs a person out everywhere but in the browser that asks: after their password or address
/// has changed, a session somebody else may hold ends with it. API tokens stay, so runners and
/// the desktop app keep working; their owner can revoke them.
pub fn end_other_sessions(tx: &Tx, user_id: Id, keep_token: Option<&str>) -> ApiResult<()> {
    let keep = keep_token.map(auth::digest).unwrap_or_default();
    tx.execute("DELETE FROM session WHERE user_id = ?1 AND id != ?2", (user_id, keep))?;

    Ok(())
}

/// Signs in with a password, in the first organization it lets the person into (`auth::create_session`). Where it opens
/// none, it opens their own account alone if they asked for that (`own_account`, `auth::create_account_session`).
pub fn login(app: &App, email: &str, password: &str, own_account: bool, client: &ClientIp) -> ApiResult<(User, Session)> {
    let (id, _) = verified(app, email, password, client)?;
    let create = if own_account { auth::create_account_session } else { auth::create_session };

    app.db.write(|tx| Ok((get_user(tx, id)?, create(app, tx, id)?)))
}

/// Whose `email` and `password` these are, with the password as it is stored. Each try counts, and every wrong one
/// gets the same answer.
pub(crate) fn verified(app: &App, email: &str, password: &str, client: &ClientIp) -> ApiResult<(Id, String)> {
    // Addresses are stored in lower case, so `Anna@Example.com` finds the account too.
    let email = email.trim().to_lowercase();
    auth::count_login_attempt(&app.sign_in_limits, &email, client)?;

    // Somebody active in no organization is refused like a wrong password, before the password
    // is checked: the answer would otherwise tell a right guess from a wrong one. A newcomer, who
    // has never been in one, signs in to a session in none (`auth::create_session`).
    let found: Option<(Id, Option<String>)> = app.read(|connection| {
        let sql = format!("SELECT u.id, u.password_hash FROM user u WHERE u.email = ?1 AND (({}) OR ({}))", membership::CAN_SIGN_IN, membership::NEWCOMER);

        query_one(connection, &sql, [&email], |row| Ok((row.get(0)?, row.get(1)?)))
    })?;
    let verified = found.and_then(|(id, hash)| hash.filter(|hash| auth::verify_password(password, hash)).map(|hash| (id, hash)));
    let Some(verified) = verified else { return Err(ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "bad_credentials", "Wrong e-mail or password")) };

    auth::forget_login_attempts(&app.sign_in_limits, &email, client);

    Ok(verified)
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

/// The caller's API tokens, of every organization they act in; of the one a confined caller is in alone.
pub fn list_tokens(connection: &Connection, caller: &AuthUser) -> ApiResult<Vec<ApiToken>> {
    query_all(
        connection,
        "SELECT id, name, hint, created_at, last_used_at FROM api_token WHERE user_id = ?1 AND (?2 IS NULL OR org_id = ?2) ORDER BY id DESC",
        (caller.id, caller.only_org()),
        |row| Ok(ApiToken { id: row.get(0)?, name: row.get(1)?, hint: row.get(2)?, created_at: row.get(3)?, last_used_at: row.get(4)? }),
    )
}

/// Creates an API token for `user_id` in `org_id` and returns it in the clear, once; only its
/// hash is stored.
pub fn create_token(connection: &Connection, user_id: Id, org_id: Id, name: &str) -> ApiResult<String> {
    create_token_let_in(connection, user_id, org_id, name, false)
}

/// [`create_token`], confined to what whoever makes it reaches (`AuthUser::confined`).
pub fn create_token_let_in(connection: &Connection, user_id: Id, org_id: Id, name: &str, confined: bool) -> ApiResult<String> {
    let name = name.trim();

    if name.is_empty() {
        return Err(ApiError::bad_request("Give the token a name"));
    }

    let token = format!("{}{}", auth::TOKEN_PREFIX, auth::random_token()?);
    let hint = format!("…{}", &token[token.len() - 4..]);

    connection.execute(
        "INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id, confined) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (user_id, name, auth::digest(&token), hint, now_iso(), org_id, confined),
    )?;
    let token_id = connection.last_insert_rowid();
    // The organization's owners see who can act in it with a token: its name, never the token.
    audit::record(connection, &Actor::user(user_id), org_id, AuditKind::ApiTokenCreated, Target::new("token", Some(token_id), name), json!({}))?;

    Ok(token)
}

/// Revokes one of the caller's tokens (`list_tokens`).
pub fn delete_token(connection: &Connection, caller: &AuthUser, token_id: Id) -> ApiResult<()> {
    let found: Option<(Id, String)> = query_one(
        connection,
        "SELECT org_id, name FROM api_token WHERE id = ?1 AND user_id = ?2 AND (?3 IS NULL OR org_id = ?3)",
        (token_id, caller.id, caller.only_org()),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((org_id, name)) = found else { return Err(ApiError::not_found("Token")) };

    connection.execute("DELETE FROM api_token WHERE id = ?1", [token_id])?;
    // In the organization the token acted in, which need not be the one the request acts in.
    audit::record(connection, &caller.actor(), org_id, AuditKind::ApiTokenRevoked, Target::new("token", Some(token_id), name), json!({}))?;

    Ok(())
}
