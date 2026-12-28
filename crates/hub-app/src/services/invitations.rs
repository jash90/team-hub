//! Invitations and links to set a new password, both sent as a message with a link.
//!
//! An invitation belongs to one organization (TEAM-62): it lets somebody into that organization.
//! It goes to one of its people whose account cannot sign in yet (an owner added it, an import made
//! it), who sets a password through it and finds what they wrote and did on the account; or to an
//! address (`invite_address`), whether an account has it already or not. For an account that can
//! sign in, accepting takes its owner's session: it adds the membership and nothing else, so the
//! password, the name and what the account holds in its other organizations stay as they are.
//!
//! An organization learns nothing from an invitation by address (`POST /api/invitations`) about the
//! account the address may have: the answer is the same for a new address, a person of another
//! organization and somebody who left this one, and its owners see what they typed until the
//! person accepts. Adding a person with a typed password answers with the account it made for a
//! new address, so that one tells.
//!
//! When no letter carried an invitation by address, whoever sent it gets its link to hand over,
//! whichever account the address may have. They hold the link then, so it tells no more than the
//! answer did (`offer`), and everybody but the invited account is refused alike once the address
//! turns out to have an account that is not blank (`accept`): that one answers with its own session.
//! It is an owner's link, so it goes when they own the organization no longer (`forget_handed_over`).
//!
//! An invitation by address sent from a project (`invite_to_project`) gives a role there as well
//! (`invitation_project`), as soon as the person is one of the organization's people (`use_up`).
//!
//! Addresses are not verified when they are typed, so the link is what proves that the person
//! reads the mail of the address an invitation went to. Accepting without it, once signed in,
//! is for an account that has shown it already (`user.email_proven`), in its browser: an API
//! token does not answer invitations. A link the operator prints (`team-hub reset-password`)
//! proves the address too, since the operator vouches for whom they hand it to; a link an owner
//! hands over themselves proves nothing.
//!
//! A link to set a new password is about the account and belongs to no organization: it has a
//! table of its own (`password_link`), one link for each account. An owner sends it, the operator
//! prints it, and whoever forgot their password asks for one themselves (`forgotten_password`).
//!
//! Every message an owner sends from here, an invitation, one sent again or a link to set a new
//! password, is counted (`InvitationLimits`): the instance's mail quota is everybody's, and no
//! organization may use it up for the others.

use axum::http::StatusCode;
use chrono::{Duration, SecondsFormat, Utc};
use hub_core::{
    AuditKind, Id, Invitation, InvitationKind, InvitationOffer, InvitedProject, OrgRole, PendingInvitation, PersonAccess, ProjectRole, ReceivedInvitation, Role,
};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::access::{project_access, ProjectAccess};
use crate::app::{Actor, App, Tx};
use crate::auth::{self, Account, AuthUser, Session};
use crate::client::{ClientIp, Limiter};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};
use crate::services::mail::{self, escape, Message};
use crate::services::membership::{self, CAN_SIGN_IN, CLAIMED, NEWCOMER};
use crate::services::sso::required::{self, SSO_REQUIRED};
use crate::services::{accounts, joining, limits, oauth, orgs, outbox, projects, signup};
use crate::services::users::{self, clean_email, get_user};

const DAYS: i64 = 7;
/// How long a link somebody asked for themselves works: anybody who knows an address asks for one
/// (`forgotten_password`), and its reader has just been waiting for it.
const FORGOTTEN_DAYS: i64 = 1;
/// Such messages per day from one address that is the caller's own, whichever organizations
/// they are sent for.
const MESSAGES_PER_ADDRESS: u32 = 100;
/// Such messages per day from callers without an address of their own, together.
const MESSAGES_SHARED: u32 = 300;
const MESSAGE_WINDOW: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
const LIMITED_KEYS: usize = 10_000;

/// The messages owners send from here, counted per organization and per address, by each
/// application on its own. A window starts with its first message and lasts a day.
pub struct InvitationLimits {
    per_org: Limiter,
    per_address: Limiter,
    shared: Limiter,
}

impl Default for InvitationLimits {
    fn default() -> Self {
        Self {
            // Its limit is the instance's (`limits::invitations_per_day`), given with each count.
            per_org: Limiter::new(limits::DEFAULT_INVITATIONS_PER_DAY as u32, MESSAGE_WINDOW, LIMITED_KEYS),
            per_address: Limiter::new(MESSAGES_PER_ADDRESS, MESSAGE_WINDOW, LIMITED_KEYS),
            shared: Limiter::new(MESSAGES_SHARED, MESSAGE_WINDOW, 1),
        }
    }
}

impl InvitationLimits {
    /// Counts a message about to be sent for `org_id` from `client`; an error once the
    /// organization has sent `per_org` within the day (`limits::invitations_per_day`), or the
    /// address too many. A message the address's count refuses is not counted against the
    /// organization.
    pub fn count(&self, org_id: Id, client: &ClientIp, per_org: u32) -> ApiResult<()> {
        let key = org_id.to_string();

        if !self.per_org.hit_up_to(&key, per_org) {
            return Err(too_many_invitations());
        }

        let from_here = match client.own() {
            Some(address) => self.per_address.hit(&address.to_string()),
            None => self.shared.hit(""),
        };

        if !from_here {
            self.per_org.forgive(&key);

            return Err(too_many_invitations());
        }

        Ok(())
    }
}

fn too_many_invitations() -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_invitations", "Too many invitations were sent; try again tomorrow")
}

/// Nobody can read mail there (RFC 2606).
pub(crate) fn unreachable(email: &str) -> bool {
    let domain = email.rsplit('@').next().unwrap_or_default();
    let top = domain.rsplit('.').next().unwrap_or_default();

    matches!(top, "invalid" | "example" | "test" | "localhost") || matches!(domain, "example.com" | "example.net" | "example.org")
}

/// Whether `user_id` can sign in now (`membership::CAN_SIGN_IN`), a newcomer in no organization
/// yet (`membership::NEWCOMER`) included; `None` when there is no such account.
pub(crate) fn can_sign_in(connection: &Connection, user_id: Id) -> ApiResult<Option<bool>> {
    query_one(connection, &format!("SELECT ({CAN_SIGN_IN}) OR ({NEWCOMER}) FROM user u WHERE u.id = ?1"), [user_id], |row| row.get(0))
}

/// Whether `user_id` signs in to `org_id`: an active account somebody has claimed, active in it.
/// `None` when they are none of its people. Only what the organization knows decides: whether
/// the person can sign in to another one stays unknown to it.
fn signs_in_here(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<Option<bool>> {
    query_one(
        connection,
        &format!("SELECT u.active = 1 AND {CLAIMED} AND m.active = 1 FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1 WHERE u.id = ?2"),
        (org_id, user_id),
        |row| row.get(0),
    )
}

/// Who of the people of `org_id` may be invited into it: somebody who does not sign in to it,
/// because nobody has claimed their account yet or they are switched off in it. Not one the instance's administrator
/// suspended, whom no invitation lets in.
fn may_be_invited(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    accounts::refuse_if_suspended(connection, user_id)?;

    match signs_in_here(connection, org_id, user_id)? {
        None => Err(ApiError::not_found("User")),
        Some(true) => Err(ApiError::conflict("This person can sign in already")),
        Some(false) => Ok(()),
    }
}

/// Who of the people of `org_id` may get a link to set a new password from it: somebody who signs
/// in to it now.
fn may_reset(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<()> {
    accounts::refuse_if_suspended(connection, user_id)?;

    match signs_in_here(connection, org_id, user_id)? {
        None => Err(ApiError::not_found("User")),
        Some(false) => Err(ApiError::conflict("Only somebody who can sign in gets a link to set a new password; invite the others")),
        Some(true) => Ok(()),
    }
}

/// Who of the people of `org_id` has claimed their account (`has_password`: with a password, or an
/// identity at an organization's identity provider), and the invitation or the link to set a new password
/// it sent them, for its owners. What another organization sent stays its own.
pub fn list_access(connection: &Connection, org_id: Id) -> ApiResult<Vec<PersonAccess>> {
    query_all(
        connection,
        &format!(
            "SELECT u.id, {CLAIMED}, i.email, i.sent_at, i.expires_at, p.email, p.sent_at, p.expires_at, u.active = 0
             FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1
             LEFT JOIN invitation i ON i.user_id = u.id AND i.org_id = ?1
             LEFT JOIN password_link p ON p.user_id = u.id AND p.org_id = ?1
             ORDER BY u.id"
        ),
        [org_id],
        |row| {
            let invited: Option<String> = row.get(2)?;
            let reset: Option<String> = row.get(5)?;
            let invitation = match (invited, reset) {
                (Some(email), _) => Some(Invitation { kind: InvitationKind::Invite, email, sent_at: row.get(3)?, expires_at: row.get(4)? }),
                (None, Some(email)) => Some(Invitation { kind: InvitationKind::Password, email, sent_at: row.get(6)?, expires_at: row.get(7)? }),
                (None, None) => None,
            };

            Ok(PersonAccess { user_id: row.get(0)?, has_password: row.get(1)?, invitation, suspended: row.get(8)? })
        },
    )
}

/// The invitations of `org_id` sent to an address and not accepted yet: what its owners typed,
/// nothing of the account behind the address.
pub fn pending(connection: &Connection, org_id: Id) -> ApiResult<Vec<PendingInvitation>> {
    let invited: Vec<(Id, PendingInvitation)> = query_all(
        connection,
        "SELECT i.email, i.name, i.role, i.sent_at, i.expires_at, i.user_id FROM invitation i
         WHERE i.org_id = ?1 AND i.user_id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)
         ORDER BY i.sent_at DESC, i.email",
        [org_id],
        |row| {
            let role: String = row.get(2)?;
            let invitation = PendingInvitation {
                email: row.get(0)?,
                name: row.get(1)?,
                org_role: OrgRole::parse(&role).unwrap_or(OrgRole::Member),
                projects: Vec::new(),
                sent_at: row.get(3)?,
                expires_at: row.get(4)?,
            };

            Ok((row.get(5)?, invitation))
        },
    )?;

    invited.into_iter().map(|(user_id, invitation)| Ok(PendingInvitation { projects: projects_of(connection, org_id, user_id)?, ..invitation })).collect()
}

/// The projects the invitation of `org_id` to `user_id` gives a role in as well.
fn projects_of(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<Vec<InvitedProject>> {
    query_all(
        connection,
        "SELECT p.id, p.key, i.role FROM invitation_project i JOIN project p ON p.id = i.project_id
         WHERE i.org_id = ?1 AND i.user_id = ?2 ORDER BY p.key",
        (org_id, user_id),
        |row| {
            let role: String = row.get(2)?;

            Ok(InvitedProject { id: row.get(0)?, key: row.get(1)?, role: ProjectRole::parse(&role).unwrap_or(ProjectRole::Member) })
        },
    )
}

/// Somebody who has claimed an account (`membership::CLAIMED`) keeps its address: an invitation to another
/// one would let whoever reads that mailbox take the account over. Nor does an organization move
/// the address of an account that is another organization's person too (`org_id`, when it is
/// known): that one is the other organization's way in as well. Checked only when the link is
/// used, so that sending it tells the organization nothing about the others.
fn keeps_address(connection: &Connection, org_id: Option<Id>, user_id: Id, email: &str) -> ApiResult<()> {
    let stored: Option<(String, bool)> =
        query_one(connection, &format!("SELECT u.email, {CLAIMED} FROM user u WHERE u.id = ?1"), [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let refused = || ApiError::conflict("This person has signed in before, so the invitation can only go to the address of their account");

    match stored {
        Some((stored, _)) if stored.eq_ignore_ascii_case(email) => Ok(()),
        Some((_, true)) => Err(refused()),
        Some((_, false)) => match org_id {
            Some(org_id) if orgs::belongs_elsewhere(connection, org_id, user_id)? => Err(refused()),
            _ => Ok(()),
        },
        None => Ok(()),
    }
}

pub fn forget_password_link(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM password_link WHERE user_id = ?1", [user_id])?;

    Ok(())
}

/// Every link the account has, from every organization: after it became an administrator of the
/// instance, which none of them was sent to hand over, or its address changed.
pub fn forget_all(connection: &Connection, user_id: Id) -> ApiResult<()> {
    connection.execute("DELETE FROM invitation WHERE user_id = ?1", [user_id])?;
    forget_password_link(connection, user_id)
}

/// An owner of `org_id` withdraws what it sent `user_id`: its invitation, and a link to set a new
/// password one of its owners sent. Another organization's stay.
pub fn withdraw(connection: &Connection, actor: &Actor, org_id: Id, user_id: Id) -> ApiResult<()> {
    let sent = sent_to(connection, org_id, user_id)?;
    connection.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    let links = connection.execute("DELETE FROM password_link WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;

    if let Some((email, name)) = sent {
        // One of the organization's people: their name is no secret to it.
        let name = if name.is_empty() { get_user(connection, user_id)?.name } else { name };
        audit::record(connection, actor, org_id, AuditKind::InvitationWithdrawn, Target::invitation(&email, &name), json!({}))?;
    }

    if links > 0 {
        audit::record(connection, actor, org_id, AuditKind::MemberPasswordLinkWithdrawn, Target::user(connection, user_id)?, json!({}))?;
    }

    Ok(())
}

/// Who acts, in the audit log, when somebody turns an invitation down (`decline_received`).
pub const INVITED: &str = "invited";

/// The address and the name an invitation of `org_id` to `user_id` went out with, if one waits.
fn sent_to(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<Option<(String, String)>> {
    query_one(connection, "SELECT email, name FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| Ok((row.get(0)?, row.get(1)?)))
}

/// An owner of `org_id` withdraws the invitation it sent to an address. An account the
/// invitation made, which nobody has claimed and nothing else waits for, goes with it
/// (`users::drop_unclaimed`): it would keep the address from registering.
pub fn withdraw_pending(connection: &Connection, actor: &Actor, org_id: Id, email: &str) -> ApiResult<()> {
    let email = email.trim().to_lowercase();
    let invited: Vec<Id> = query_all(
        connection,
        "SELECT user_id FROM invitation WHERE org_id = ?1 AND email = ?2 AND user_id NOT IN (SELECT user_id FROM org_member WHERE org_id = ?1)",
        (org_id, &email),
        |row| row.get(0),
    )?;

    if invited.is_empty() {
        return Err(ApiError::not_found("Invitation"));
    }

    for user_id in invited {
        take_back(connection, actor, org_id, user_id)?;
    }

    Ok(())
}

/// Withdraws the invitation of `org_id` that waits for `user_id`, and drops the account it made when
/// nobody has claimed it (`withdraw_pending`).
fn take_back(connection: &Connection, actor: &Actor, org_id: Id, user_id: Id) -> ApiResult<()> {
    let sent = sent_to(connection, org_id, user_id)?;
    connection.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    users::drop_unclaimed(connection, user_id)?;

    if let Some((email, name)) = sent {
        audit::record(connection, actor, org_id, AuditKind::InvitationWithdrawn, Target::invitation(&email, &name), json!({}))?;
    }

    Ok(())
}

/// After `user_id` stopped being active in `org_id` (switched off, left, removed): its invitation
/// to come in goes, and so do those whose link they were handed there (`forget_handed_over`). A link
/// to set a new password stays while the person can still sign in to another organization, since it
/// is about the account; once they can sign in nowhere it goes too. Other organizations' invitations
/// stay theirs.
pub fn forget_on_departure(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    tx.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    forget_handed_over(tx, org_id, user_id)?;

    if can_sign_in(tx, user_id)? != Some(true) {
        forget_password_link(tx, user_id)?;
    }

    Ok(())
}

/// Withdraws the invitations into `org_id` that `sender` made and no letter carried, once they own it
/// no longer. They were handed the link of each, and one to an address without an account lets in
/// whoever holds it: they would come back through it, as an owner too. All of them go, whoever the
/// address belongs to, or what is left would tell; the audit log says so, and an owner who still wants
/// somebody in invites them again.
pub fn forget_handed_over(tx: &Tx, org_id: Id, sender: Id) -> ApiResult<()> {
    let handed: Vec<Id> =
        query_all(tx, "SELECT user_id FROM invitation WHERE org_id = ?1 AND invited_by = ?2 AND mailed = 0 ORDER BY email", (org_id, sender), |row| row.get(0))?;

    for user_id in handed {
        take_back(tx, &tx.actor, org_id, user_id)?;
    }

    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InvitationInput {
    pub email: String,
    /// The language the message is written in: "pl" or "en".
    pub language: String,
}

/// An invitation to an address: whom the owner means and what they become in the organization.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AddressInput {
    pub name: String,
    pub email: String,
    pub org_role: Option<OrgRole>,
    /// The language the message is written in: "pl" or "en".
    pub language: String,
}

/// Somebody to add to a project by their address (`invite_to_project`).
#[derive(Debug, Clone, Deserialize)]
pub struct ProjectInvitationInput {
    pub email: String,
    pub role: ProjectRole,
    /// The language of the message, should one go out.
    #[serde(default)]
    pub language: String,
}

fn organization_name(connection: &Connection, org_id: Id) -> ApiResult<String> {
    query_one(connection, "SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Organization"))
}

/// What the letter of an invitation says: set a password, or sign in and accept.
struct Letter<'a> {
    inviter: &'a str,
    organization: &'a str,
    name: &'a str,
    email: &'a str,
    has_work: bool,
    /// The account can sign in already: its owner signs in and accepts.
    joins: bool,
    polish: bool,
}

fn message(letter: &Letter, link: &str, expires: &str) -> Message {
    let Letter { inviter, organization, name, email, has_work, joins, polish } = *letter;

    if polish {
        let first = if joins {
            format!("{inviter} zaprasza Cię do organizacji „{organization}” w TeamHub. Zaloguj się na swoje konto z adresem {email} i przyjmij zaproszenie; hasło zostaje takie, jak było.")
        } else {
            format!("{inviter} zaprasza Cię do organizacji „{organization}” w TeamHub. Masz już tam konto: wystarczy ustawić hasło.")
        };
        let mut lines = vec![first];

        if has_work {
            lines.push("Zadania i komentarze przeniesione tam pod Twoim nazwiskiem już są na tym koncie.".to_string());
        }

        compose(
            email,
            format!("{inviter} zaprasza Cię do TeamHub"),
            if name.is_empty() { "Cześć!".to_string() } else { format!("Cześć, {name}!") },
            lines,
            if joins { "Przyjmij zaproszenie" } else { "Ustaw hasło i wejdź" },
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli nie wiesz, o co chodzi, nic nie musisz robić."),
            link,
        )
    } else {
        let first = if joins {
            format!("{inviter} invites you to the organization \u{201c}{organization}\u{201d} on TeamHub. Sign in to your account with {email} and accept; your password stays as it is.")
        } else {
            format!("{inviter} invites you to the organization \u{201c}{organization}\u{201d} on TeamHub. Your account is there already: all it needs is a password.")
        };
        let mut lines = vec![first];

        if has_work {
            lines.push("The issues and comments that were moved there under your name are already on it.".to_string());
        }

        compose(
            email,
            format!("{inviter} invites you to TeamHub"),
            if name.is_empty() { "Hello,".to_string() } else { format!("Hello {name},") },
            lines,
            if joins { "Accept the invitation" } else { "Set a password and come in" },
            format!("The link works until {expires} (UTC), and once. If you were not expecting this, there is nothing you need to do."),
            link,
        )
    }
}

/// An invitation with a link to the privacy policy of whoever runs the instance, when they brought one:
/// the address was typed by somebody else, not by the person who reads the letter.
fn with_policy(app: &App, mut message: Message, polish: bool) -> Message {
    if app.config.legal.privacy.is_some() {
        let (path, words) = if polish { ("/pl/privacy", "Polityka prywatności") } else { ("/privacy", "Privacy policy") };
        let link = format!("{}{path}", app.config.base_url.trim_end_matches('/'));

        message.text.push_str(&format!("\n{words}: {link}\n"));
        message.html.push_str(&format!("<p style=\"font-family:system-ui,sans-serif;font-size:13px\"><a href=\"{link}\" style=\"color:#667085\">{words}</a></p>"));
    }

    message
}

/// The letter with a link to set a new password: from the owner who sends it (`sender`), or, without
/// one, to whoever asked for it on the sign-in page. `inviter` is named to a newcomer (`invitation_line`).
fn password_message(sender: Option<&str>, name: &str, email: &str, inviter: Option<&str>, link: &str, expires: &str, polish: bool) -> Message {
    let invitation = inviter.map(|organization| invitation_line(organization, polish));

    if polish {
        let first = match sender {
            Some(sender) => format!("{sender} wysyła Ci link do ustawienia nowego hasła do TeamHub."),
            None => "Ktoś, zapewne Ty, poprosił o nowe hasło do konta w TeamHub z tym adresem.".to_string(),
        };

        compose(
            email,
            "Ustaw nowe hasło do TeamHub".to_string(),
            format!("Cześć, {name}!"),
            [
                first,
                "Po ustawieniu hasła wylogujesz się na wszystkich urządzeniach, a tokeny API przestaną działać: runnery i aplikację desktopową trzeba będzie połączyć na nowo.".to_string(),
            ]
            .into_iter()
            .chain(invitation)
            .collect(),
            "Ustaw nowe hasło",
            format!("Link działa do {expires} (UTC) i tylko raz. Jeśli nikt z Twojej strony nie prosił o nowe hasło, nic nie rób: dotychczasowe dalej działa."),
            link,
        )
    } else {
        let first = match sender {
            Some(sender) => format!("{sender} sends you a link to set a new password for TeamHub."),
            None => "Somebody, probably you, asked for a new password for the TeamHub account with this address.".to_string(),
        };

        compose(
            email,
            "Set a new password for TeamHub".to_string(),
            format!("Hello {name},"),
            [
                first,
                "Once it is set you are signed out everywhere and your API tokens stop working: runners and the desktop app will need connecting again.".to_string(),
            ]
            .into_iter()
            .chain(invitation)
            .collect(),
            "Set a new password",
            format!("The link works until {expires} (UTC), and once. If you did not ask for a new password, do nothing: the one you have keeps working."),
            link,
        )
    }
}

/// The line that names the organization whose invitation waits (`mailed_invitation`) in a letter with
/// a link to set a new password, which does not accept it for a newcomer (`accept`).
pub(crate) fn invitation_line(organization: &str, polish: bool) -> String {
    if polish {
        format!("Czeka na Ciebie zaproszenie do organizacji „{organization}”. Aby je przyjąć, po zalogowaniu otwórz link z wiadomości z zaproszeniem. Jeśli jej nie znajdujesz, poproś osobę, która Cię zaprosiła, o ponowne wysłanie zaproszenia.")
    } else {
        format!("An invitation to the organization \u{201c}{organization}\u{201d} is waiting for you. To accept it, open the link in the message with it once you are signed in. If you cannot find it, ask whoever invited you to send it again.")
    }
}

/// The letter to somebody who asked for a new password with an address nobody signs in with now: a
/// password would not let them in, and what would is in it. `inviter` is the organization whose
/// invitation waits at the address, if one does; `login` shows which TeamHub the letter is about.
fn no_password_message(email: &str, inviter: Option<&str>, login: &str, polish: bool) -> Message {
    if polish {
        let way_in = match inviter {
            Some(organization) => format!("Czeka natomiast na Ciebie zaproszenie do organizacji „{organization}”: otwórz link z wiadomości z zaproszeniem i ustaw tam hasło. Jeśli jej nie znajdujesz, poproś osobę, która Cię zaprosiła, o ponowne wysłanie zaproszenia."),
            None => "Aby uzyskać dostęp, poproś o zaproszenie właściciela swojej organizacji albo napisz do administratora tego TeamHub.".to_string(),
        };

        compose(
            email,
            "Twoje hasło do TeamHub".to_string(),
            "Cześć!".to_string(),
            vec!["Ktoś, zapewne Ty, poprosił o nowe hasło do TeamHub dla tego adresu. Na konto z tym adresem nie można się teraz zalogować, więc nowe hasło nic by nie dało.".to_string(), way_in],
            "Przejdź do TeamHub",
            "Jeśli to nie Ty, nic nie rób: nic się nie zmieniło.".to_string(),
            login,
        )
    } else {
        let way_in = match inviter {
            Some(organization) => format!("An invitation to the organization \u{201c}{organization}\u{201d} is waiting for you, though: open the link in the message with it and set a password there. If you cannot find it, ask whoever invited you to send it again."),
            None => "To get in, ask an owner of your organization for an invitation, or write to whoever runs this TeamHub.".to_string(),
        };

        compose(
            email,
            "Your TeamHub password".to_string(),
            "Hello,".to_string(),
            vec!["Somebody, probably you, asked for a new TeamHub password for this address. Nobody can sign in to an account with it now, so a new password would not help.".to_string(), way_in],
            "Go to TeamHub",
            "If it was not you, do nothing: nothing has changed.".to_string(),
            login,
        )
    }
}

/// The letter to somebody who asked for a new password for a suspended account: the mailbox alone
/// learns that it is, the page that asked does not, and why is not said. `login` shows which TeamHub
/// it is about, and whom to write to.
fn suspended_message(email: &str, login: &str, polish: bool) -> Message {
    if polish {
        compose(
            email,
            "Twoje konto w TeamHub".to_string(),
            "Cześć!".to_string(),
            vec![
                "Ktoś, zapewne Ty, poprosił o nowe hasło do TeamHub dla tego adresu. Administrator tego TeamHub zawiesił konto z tym adresem, więc nowe hasło nic by nie dało.".to_string(),
                "Jeśli chcesz wiedzieć dlaczego albo prosić o przywrócenie konta, napisz do administratora.".to_string(),
            ],
            "Przejdź do TeamHub",
            "Jeśli to nie Ty, nic nie rób: nic się nie zmieniło.".to_string(),
            login,
        )
    } else {
        compose(
            email,
            "Your TeamHub account".to_string(),
            "Hello,".to_string(),
            vec![
                "Somebody, probably you, asked for a new TeamHub password for this address. The administrator of this TeamHub suspended the account with it, so a new password would not help.".to_string(),
                "To ask why, or to have the account restored, write to the administrator.".to_string(),
            ],
            "Go to TeamHub",
            "If it was not you, do nothing: nothing has changed.".to_string(),
            login,
        )
    }
}

pub(crate) fn compose(email: &str, subject: String, hello: String, lines: Vec<String>, button: &str, ending: String, link: &str) -> Message {
    // Outlook on Windows ignores `white-space`, so what somebody typed has its line breaks as tags.
    let paragraphs: String = lines.iter().map(|line| format!("<p style=\"white-space:pre-wrap\">{}</p>", escape(line).replace('\n', "<br>"))).collect();

    Message {
        to: email.to_string(),
        subject,
        text: format!("{hello}\n\n{}\n\n{button}:\n{link}\n\n{ending}\n", lines.join("\n\n")),
        html: format!(
            "<div style=\"font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#1f2430;max-width:520px\">\
             <p>{}</p>{paragraphs}\
             <p><a href=\"{link}\" style=\"display:inline-block;padding:10px 18px;border-radius:6px;background:#4f46e5;color:#ffffff;text-decoration:none\">{button}</a></p>\
             <p style=\"font-size:13px;color:#667085\">{}</p>\
             <p style=\"font-size:13px;color:#667085;word-break:break-all\">{link}</p></div>",
            escape(&hello),
            escape(&ending),
        ),
        headers: Vec::new(),
    }
}

/// Whether issues or comments name `user_id`, for the letter to say so.
fn has_work(connection: &Connection, user_id: Id) -> ApiResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM issue WHERE assignee_id = ?1 OR reporter_id = ?1) OR EXISTS (SELECT 1 FROM comment WHERE author_id = ?1)",
        [user_id],
        |row| row.get(0),
    )?)
}

/// Sends one of the people of the caller's organization an invitation into it. One sent before
/// from it stops working once this one has gone out; another organization's stays.
pub fn invite(app: &App, caller: &AuthUser, user_id: Id, input: &InvitationInput, client: &ClientIp) -> ApiResult<Invitation> {
    let org_id = caller.org;

    app.read(|connection| {
        // A deactivated person is invited too, to come back.
        orgs::require_member(connection, org_id, user_id)?;

        // Whoever reads the mailbox the link goes to signs in as the account: one that
        // administers the instance is the instance administrator's to hand out.
        if get_user(connection, user_id)?.role == Role::Admin && !caller.is_operator() {
            return Err(ApiError::forbidden("Only the administrator of this instance can do that"));
        }

        Ok(())
    })?;
    let email = clean_email(&input.email)?;

    if unreachable(&email) {
        return Err(ApiError::bad_request("No message can reach that address; type the one this person reads"));
    }

    let (person, role, work, joins, organization) = app.read(|connection| {
        may_be_invited(connection, org_id, user_id)?;
        keeps_address(connection, None, user_id, &email)?;
        limits::refuse_if_people_full(connection, org_id, Some(user_id))?;
        let role: String = connection.query_row("SELECT role FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| row.get(0))?;

        Ok((
            get_user(connection, user_id)?,
            OrgRole::parse(&role).unwrap_or(OrgRole::Member),
            has_work(connection, user_id)?,
            can_sign_in(connection, user_id)? == Some(true),
            organization_name(connection, org_id)?,
        ))
    })?;
    let letter =
        Letter { inviter: &caller.name, organization: &organization, name: &person.name, email: &email, has_work: work, joins, polish: input.language == "pl" };
    let (token, link, invitation) = new_link(app, &email, InvitationKind::Invite, DAYS)?;

    app.invitation_limits.count(org_id, client, limits::invitations_per_day(app))?;
    mail::send(app, &with_policy(app, message(&letter, &link, &shown(&invitation)), letter.polish))?;

    app.db.write(|tx| {
        may_be_invited(tx, org_id, user_id)?;
        store_invitation(tx, org_id, user_id, &token, &invitation, "", role, Some(caller.id), true)?;
        audit::record(tx, &caller.actor(), org_id, AuditKind::InvitationSent, Target::invitation(&email, &person.name), json!({ "role": role }))
    })?;

    Ok(invitation)
}

/// How an invitation to an address reaches the person while the instance sends mail. Without mail
/// no message goes out either way, and the owner hands the link over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The message must go out: the request fails as it would for any address when it cannot.
    Mail,
    /// The message goes out when it can. Otherwise the owner hands the link over, and the person
    /// finds the invitation once signed in as well when their account has shown it reads the mail of
    /// its address (`received`).
    WhenPossible,
}

/// The caller invites whoever reads `input.email` into their organization, as `input.org_role`.
/// For an address no account has yet, an account is made with the name the owner typed, without a
/// password and in no organization until the invitation is accepted. An account the address has
/// already, in another organization, in none or of somebody who left this one, joins once its owner
/// accepts; its name, password and other organizations stay as they are.
///
/// The answer is made of what the owner typed and the times of the link, the same whoever the
/// address belongs to; only somebody who is already one of the organization's people is a conflict,
/// which tells it nothing it does not know. With the answer comes the link itself when no message
/// went out, for the owner to hand over. It comes whoever the address belongs to, and nobody looks
/// first at what the account has, which would take the longer the more there is; what the link says
/// when they open it does not tell either (`offer`). A message about to go out is counted
/// (`InvitationLimits`).
///
/// With `project`, its key and a role, the invitation gives that role there too, beside the projects one
/// sent before gives already (`invite_to_project`).
pub fn invite_address(
    app: &App,
    caller: &AuthUser,
    input: &AddressInput,
    project: Option<(&str, ProjectRole)>,
    delivery: Delivery,
    client: &ClientIp,
) -> ApiResult<(PendingInvitation, Option<String>)> {
    let org_id = caller.org;
    let name = users::clean_name(&input.name)?;
    let email = clean_email(&input.email)?;
    let role = input.org_role.unwrap_or(OrgRole::Member);
    let reachable = !unreachable(&email);
    let ready = app.read(mail::ready)?;

    if delivery == Delivery::Mail && ready && !reachable {
        return Err(ApiError::bad_request("No message can reach that address; type the one this person reads"));
    }

    let (existing, organization) = app.read(|connection| {
        let existing = account_of(connection, org_id, &email)?;
        // The same for every address that is not one of its people: it says nothing of an account.
        limits::refuse_if_people_full(connection, org_id, None)?;

        Ok((existing, organization_name(connection, org_id)?))
    })?;
    let (token, link, invitation) = new_link(app, &email, InvitationKind::Invite, DAYS)?;
    let mailed = ready && reachable && {
        // Only a letter says what the account has, to the person alone. Where none goes out nobody
        // looks: what somebody wrote takes long enough to look through to tell they are here.
        let (joins, work) = match existing {
            Some(user_id) => app.read(|connection| Ok((can_sign_in(connection, user_id)? == Some(true), has_work(connection, user_id)?)))?,
            None => (false, false),
        };
        // The person's own name is theirs to see in the letter, which goes to them alone.
        let greeting = if joins { String::new() } else { name.clone() };
        let letter = Letter { inviter: &caller.name, organization: &organization, name: &greeting, email: &email, has_work: work, joins, polish: input.language == "pl" };

        app.invitation_limits.count(org_id, client, limits::invitations_per_day(app))?;

        match mail::send(app, &with_policy(app, message(&letter, &link, &shown(&invitation)), letter.polish)) {
            Ok(()) => true,
            Err(error) if delivery == Delivery::Mail => return Err(error),
            Err(error) => {
                tracing::warn!("an invitation was kept without its message: {}", error.for_log());
                false
            }
        }
    };

    let projects = app.write(caller.actor(), |tx| {
        let user_id = match account_of(tx, org_id, &email)? {
            Some(user_id) => user_id,
            None => users::create_account(tx, &name, &email, if input.language == "pl" { "pl" } else { "en" })?,
        };
        let (mut target, mut detail) = (Target::invitation(&email, &name), json!({ "role": role }));

        store_invitation(tx, org_id, user_id, &token, &invitation, &name, role, Some(caller.id), mailed)?;

        if let Some((key, project_role)) = project {
            let access = project_access(tx, caller, key)?;
            access.require_admin()?;
            tx.execute(
                "INSERT INTO invitation_project (org_id, user_id, project_id, role) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (org_id, user_id, project_id) DO UPDATE SET role = ?4",
                (org_id, user_id, access.id, project_role.as_str()),
            )?;
            target.project = Some(access.key);
            detail["projectRole"] = json!(project_role);
        }

        audit::record(tx, &caller.actor(), org_id, AuditKind::InvitationSent, target, detail)?;
        projects_of(tx, org_id, user_id)
    })?;
    let pending = PendingInvitation { email, name, org_role: role, projects, sent_at: invitation.sent_at, expires_at: invitation.expires_at };

    Ok((pending, (!mailed).then_some(link)))
}

/// An administrator of the project `key` adds whoever has `input.email` to it as `input.role`. One of the
/// organization's people is in it at once, as when picked from the list (`projects::set_member`), and the
/// answer is None. Anybody else needs an invitation into the organization, which only its owner sends
/// (`invite_address`), so another administrator is refused, in the same words whoever the address belongs to.
///
/// An invitation the address has keeps its name and its role in the organization, also one that has expired:
/// it stays on the lists, and invited again it is the one it was. A new one is a member's, under what
/// stands before the @, which the person changes in their profile.
pub fn invite_to_project(
    app: &App,
    caller: &AuthUser,
    key: &str,
    input: &ProjectInvitationInput,
    client: &ClientIp,
) -> ApiResult<Option<(PendingInvitation, Option<String>)>> {
    let email = clean_email(&input.email)?;
    let (member, invited) = app.read(|connection| {
        project_access(connection, caller, key)?.require_admin()?;
        let member: Option<Id> = query_one(
            connection,
            "SELECT u.id FROM user u JOIN org_member m ON m.user_id = u.id AND m.org_id = ?1 WHERE u.email = ?2",
            (caller.org, &email),
            |row| row.get(0),
        )?;
        let invited: Option<(String, String)> = query_one(
            connection,
            "SELECT i.name, i.role FROM invitation i JOIN user u ON u.id = i.user_id WHERE i.org_id = ?1 AND u.email = ?2",
            (caller.org, &email),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        Ok((member, invited))
    })?;

    if let Some(user_id) = member {
        app.write(caller.actor(), |tx| projects::set_member(tx, &project_access(tx, caller, key)?, user_id, Some(input.role)))?;

        return Ok(None);
    }

    if !caller.is_owner() {
        return Err(ApiError::forbidden("Nobody in this organization has that address, and only its owners invite new people"));
    }

    let (name, org_role) = invited.map(|(name, role)| (name, OrgRole::parse(&role))).unwrap_or_default();
    // Empty in an invitation from before they kept a name.
    let name = if name.is_empty() { email.split('@').next().unwrap_or_default().chars().take(80).collect() } else { name };
    let address = AddressInput { name, email, org_role, language: input.language.clone() };

    invite_address(app, caller, &address, Some((key, input.role)), Delivery::Mail, client).map(Some)
}

/// Whether the link of an invitation of `org_id` that an owner handed over sets the password of its
/// account: only of one that is blank, neither suspended nor claimed by anybody, and of which nothing
/// is another organization's (no membership, former membership or link, and no invitation a letter
/// carried, whose reader sets the password by proving the address). Whoever sets its password through
/// the link then takes nothing from anybody, as with an account the owner makes with a typed password,
/// and proves no address (`accept`). An invitation another organization handed over too does not stand
/// in the way: the person sets the password through whichever link they open first and answers the
/// other signed in. Somebody who left this organization without ever signing in comes back this way.
/// Asked when the link is used, never told whoever made it: the account may also have been claimed
/// through another organization's link meanwhile.
fn is_blank(connection: &Connection, org_id: Id, user_id: Id) -> ApiResult<bool> {
    Ok(connection.query_row(
        &format!(
            "SELECT u.active = 1 AND NOT {CLAIMED} AND u.role = 'member'
               AND NOT EXISTS (SELECT 1 FROM org_member m WHERE m.user_id = u.id AND m.org_id != ?1)
               AND NOT EXISTS (SELECT 1 FROM org_former_member f WHERE f.user_id = u.id AND f.org_id != ?1)
               AND NOT EXISTS (SELECT 1 FROM invitation i WHERE i.user_id = u.id AND i.org_id != ?1 AND i.mailed = 1 AND i.expires_at > ?3)
               AND NOT EXISTS (SELECT 1 FROM password_link p WHERE p.user_id = u.id)
             FROM user u WHERE u.id = ?2"
        ),
        (org_id, user_id, now_iso()),
        |row| row.get(0),
    )?)
}

/// The account `email` belongs to, when it is none of the people of `org_id`; a conflict when it
/// is one of them.
fn account_of(connection: &Connection, org_id: Id, email: &str) -> ApiResult<Option<Id>> {
    let found: Option<(Id, bool)> = query_one(
        connection,
        "SELECT u.id, EXISTS (SELECT 1 FROM org_member m WHERE m.org_id = ?1 AND m.user_id = u.id) FROM user u WHERE u.email = ?2",
        (org_id, email),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    match found {
        Some((_, true)) => Err(ApiError::conflict("This person is already in this organization")),
        Some((user_id, false)) => Ok(Some(user_id)),
        None => Ok(None),
    }
}

/// Whether an account with this address exists and is none of the people of `org_id`: then adding
/// it is an invitation to it (`invite_address`). An account nobody has claimed, whose invitations
/// have all expired (`users::UNCLAIMED`), does not count: it gives the address up to the account
/// made now. An address kept from new accounts (`accounts::is_barred`) does, as if the account that had
/// it were still there.
pub fn belongs_to_a_stranger(app: &App, connection: &Connection, org_id: Id, email: &str) -> ApiResult<bool> {
    let sql = format!(
        "SELECT NOT EXISTS (SELECT 1 FROM org_member m WHERE m.org_id = ?1 AND m.user_id = u.id) FROM user u WHERE u.email = ?3 AND NOT ({})",
        users::UNCLAIMED
    );
    let email = email.trim().to_lowercase();
    let found: Option<bool> = query_one(connection, &sql, (org_id, now_iso(), &email), |row| row.get(0))?;

    match found {
        Some(stranger) => Ok(stranger),
        None => accounts::is_barred(app, connection, &email),
    }
}

/// Sends somebody who signs in to the caller's organization a link to set a new password: what an
/// owner does instead of typing one for them, so only whoever reads that person's mail can use it.
pub fn password_link(app: &App, caller: &AuthUser, user_id: Id, language: &str, client: &ClientIp) -> ApiResult<Invitation> {
    let org_id = caller.org;
    let person = app.read(|connection| {
        orgs::require_member(connection, org_id, user_id)?;
        may_reset(connection, org_id, user_id)?;
        get_user(connection, user_id)
    })?;

    if unreachable(&person.email) {
        return Err(ApiError::bad_request("No message can reach this person's address; they can change their password themselves"));
    }

    let (token, link, invitation) = new_link(app, &person.email, InvitationKind::Password, DAYS)?;

    app.invitation_limits.count(org_id, client, limits::invitations_per_day(app))?;
    mail::send(app, &password_message(Some(&caller.name), &person.name, &person.email, None, &link, &shown(&invitation), language == "pl"))?;

    app.db.write(|tx| {
        may_reset(tx, org_id, user_id)?;
        store_password_link(tx, user_id, &token, &invitation, Some(caller.id), Some(org_id))?;
        audit::record(tx, &caller.actor(), org_id, AuditKind::MemberPasswordLinkSent, Target::user(tx, user_id)?, json!({}))
    })?;

    Ok(invitation)
}

/// A link to set a new password for the account with this address, made without sending any
/// mail: for whoever runs the server, when it cannot send mail or nobody can sign in. None for a
/// suspended account, which it would not let in (`find`).
pub fn password_link_for_operator(app: &App, email: &str) -> ApiResult<String> {
    let (user_id, stored, active): (Id, String, bool) = app
        .read(|connection| {
            query_one(connection, "SELECT id, email, active FROM user WHERE email = ?1 AND deleted_at IS NULL", [email.trim()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
        })?
        .ok_or_else(|| ApiError::not_found("User"))?;

    if !active {
        return Err(ApiError::conflict("This account is suspended: an administrator restores it in Settings → Organizations first"));
    }

    let (token, link, invitation) = new_link(app, &stored, InvitationKind::Password, DAYS)?;

    app.db.write(|tx| store_password_link(tx, user_id, &token, &invitation, None, None))?;

    Ok(link)
}

/// A link to set a new password for `user_id`, a newcomer in no organization at `email`, their
/// address, which registering with it again mails them (`signup::register`): no owner can send
/// them one. With when it stops working, as the mail shows it.
pub(crate) fn newcomer_password_link(app: &App, tx: &Connection, user_id: Id, email: &str) -> ApiResult<(String, String)> {
    let (token, link, invitation) = new_link(app, email, InvitationKind::Password, DAYS)?;
    store_password_link(tx, user_id, &token, &invitation, None, None)?;

    Ok((link, shown(&invitation)))
}

/// The organization whose invitation went out by mail to `email` and waits there, the last one sent,
/// for a letter to that address to name. It is looked for by the address, since an import's account
/// may still have another one; once an account has the address (`user_id`), only its own invitations
/// can be answered there.
pub(crate) fn mailed_invitation(connection: &Connection, email: &str, user_id: Option<Id>) -> ApiResult<Option<String>> {
    query_one(
        connection,
        "SELECT o.name FROM invitation i JOIN organization o ON o.id = i.org_id
         WHERE i.email = ?1 AND i.mailed = 1 AND i.expires_at > ?2 AND (?3 IS NULL OR i.user_id = ?3) ORDER BY i.sent_at DESC LIMIT 1",
        (email, now_iso(), user_id),
        |row| row.get(0),
    )
}

/// Mails whoever reads `email` a way back in, after somebody asked for a new password with it on the
/// sign-in page (TEAM-171). Whoever asked hears nothing of what happens here, nor how long it takes:
/// the answer has gone out before (`POST /api/password-reset`), and the mailbox alone learns whether
/// the address has an account.
///
/// - Somebody who can sign in, a newcomer in no organization included, gets a link to set a new
///   password, in place of any link the account had. A newcomer reads which organization's
///   invitation waits for them, when one was mailed; a member finds it in their profile.
/// - An account nobody signs in to gets no link: it would let its mailbox into an organization that
///   has not asked it in (somebody an import or an owner made an account for), or into none (somebody
///   who left their only one). The letter says so, and names the organization whose invitation waits
///   at the address, when one was mailed there: its own link sets the password.
/// - A suspended account (`accounts`) gets no link either, and its letter says that it is suspended and
///   who lifts it. No invitation is named: none lets the person in meanwhile.
/// - An address nothing is known about gets nothing: anybody could have mail sent to it otherwise.
pub fn forgotten_password(app: &App, email: &str, language: &str) -> ApiResult<()> {
    // Counted before the address is looked up, so that over the limit the last link that went out
    // keeps working instead of being replaced by one that never does.
    if unreachable(email) || !app.signup_limits.may_mail_password_reset(email) {
        return Ok(());
    }

    let polish = language == "pl";
    let (account, inviter) = app.read(|connection| {
        let sql = format!("SELECT u.id, u.email, u.name, {NEWCOMER}, ({CAN_SIGN_IN}) OR ({NEWCOMER}) FROM user u WHERE u.email = ?1");
        let account: Option<(Id, String, String, bool, bool)> =
            query_one(connection, &sql, [email], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?;
        let inviter = mailed_invitation(connection, email, account.as_ref().map(|account| account.0))?;

        Ok((account, inviter))
    })?;

    if let Some((user_id, stored, name, newcomer, true)) = account {
        let inviter = inviter.as_deref().filter(|_| newcomer);
        let (token, link, invitation) = new_link(app, &stored, InvitationKind::Password, FORGOTTEN_DAYS)?;
        // Kept once it has gone out: a mail that fails leaves the link sent before.
        mail::send(app, &password_message(None, &name, &stored, inviter, &link, &shown(&invitation), polish))?;

        return app.db.write(|tx| {
            // They may have been switched off or removed while the mail was on its way.
            if can_sign_in(tx, user_id)? == Some(true) {
                store_password_link(tx, user_id, &token, &invitation, None, None)?;
            }

            Ok(())
        });
    }

    if account.is_some() || inviter.is_some() {
        let login = format!("{}/login", app.config.base_url.trim_end_matches('/'));
        let suspended = match &account {
            Some((user_id, ..)) => app.read(|connection| accounts::is_suspended(connection, *user_id))?,
            None => false,
        };
        let message = if suspended { suspended_message(email, &login, polish) } else { no_password_message(email, inviter.as_deref(), &login, polish) };
        mail::send(app, &message)?;
    }

    Ok(())
}

/// A link that works for `days` from now, with its token.
fn new_link(app: &App, email: &str, kind: InvitationKind, days: i64) -> ApiResult<(String, String, Invitation)> {
    let token = auth::random_token()?;
    let now = Utc::now();
    let expires = now + Duration::days(days);
    // After the `#` it stays in the browser: no server and no proxy writes it to a log.
    let link = format!("{}/invite#{token}", app.config.base_url.trim_end_matches('/'));
    let invitation = Invitation {
        kind,
        email: email.to_string(),
        sent_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        expires_at: expires.to_rfc3339_opts(SecondsFormat::Millis, true),
    };

    Ok((token, link, invitation))
}

/// When the link stops working, as the letter shows it.
fn shown(invitation: &Invitation) -> String {
    invitation.expires_at.get(..16).unwrap_or(&invitation.expires_at).replace('T', " ")
}

#[allow(clippy::too_many_arguments)]
fn store_invitation(
    tx: &Connection,
    org_id: Id,
    user_id: Id,
    token: &str,
    invitation: &Invitation,
    name: &str,
    role: OrgRole,
    sender: Option<Id>,
    mailed: bool,
) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO invitation (org_id, user_id, token_hash, email, name, role, invited_by, sent_at, expires_at, mailed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (org_id, user_id) DO UPDATE SET token_hash = ?3, email = ?4, name = ?5, role = ?6, invited_by = ?7, sent_at = ?8, expires_at = ?9, mailed = ?10",
        (org_id, user_id, auth::digest(token), &invitation.email, name, role.as_str(), sender, &invitation.sent_at, &invitation.expires_at, mailed),
    )?;

    Ok(())
}

fn store_password_link(tx: &Connection, user_id: Id, token: &str, invitation: &Invitation, sender: Option<Id>, org_id: Option<Id>) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO password_link (user_id, token_hash, email, sent_by, org_id, sent_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (user_id) DO UPDATE SET token_hash = ?2, email = ?3, sent_by = ?4, org_id = ?5, sent_at = ?6, expires_at = ?7",
        (user_id, auth::digest(token), &invitation.email, sender, org_id, &invitation.sent_at, &invitation.expires_at),
    )?;

    Ok(())
}

/// Whether the invitation `i` lets anybody in as far as its sender goes. One a letter carried does. One
/// whose link the sender was handed does not while the sender is suspended: they would come back through it
/// under another account.
const SENDER_ACTS: &str = "(i.mailed OR NOT EXISTS (SELECT 1 FROM user h WHERE h.id = i.invited_by AND h.active = 0))";

/// What a link is, found by its token.
enum Link {
    Password { user_id: Id, email: String, name: String },
    Invitation {
        org_id: Id,
        user_id: Id,
        email: String,
        name: String,
        role: OrgRole,
        organization: String,
        /// The address is the account's own now.
        to_account: bool,
        /// Whoever sent it administers the instance.
        by_operator: bool,
        /// It went out by mail, so answering it proves the address; an owner handed it over
        /// otherwise, and `name` is then the one they typed.
        mailed: bool,
    },
}

/// The link with this token. One mailed to a suspended account (`accounts`) is not found, as one that
/// has expired is not: it lets nobody in, and whoever holds it is not told why. One an owner handed
/// over is found, since they would learn from it that the address has an account, and lets nobody in
/// either (`accept`). While whoever was handed the link is suspended themselves, it is not found
/// (`SENDER_ACTS`). An invitation works again once the account is restored.
fn find(connection: &Connection, token: &str) -> ApiResult<Link> {
    let digest = auth::digest(token.trim());
    let now = now_iso();
    let reset = query_one(
        connection,
        "SELECT p.user_id, p.email, u.name FROM password_link p JOIN user u ON u.id = p.user_id AND u.active = 1 WHERE p.token_hash = ?1 AND p.expires_at > ?2",
        (&digest, &now),
        |row| Ok(Link::Password { user_id: row.get(0)?, email: row.get(1)?, name: row.get(2)? }),
    )?;

    if let Some(link) = reset {
        return Ok(link);
    }

    let sql = format!(
        "SELECT i.org_id, i.user_id, i.email, CASE WHEN i.mailed THEN u.name ELSE i.name END, i.role, o.name, i.email = u.email COLLATE NOCASE,
                COALESCE(s.role = 'admin', 0), i.mailed
         FROM invitation i JOIN user u ON u.id = i.user_id AND (u.active = 1 OR NOT i.mailed) JOIN organization o ON o.id = i.org_id
         LEFT JOIN user s ON s.id = i.invited_by
         WHERE i.token_hash = ?1 AND i.expires_at > ?2 AND {SENDER_ACTS}"
    );

    query_one(connection, &sql, (&digest, &now), |row| {
        let role: String = row.get(4)?;

        Ok(Link::Invitation {
            org_id: row.get(0)?,
            user_id: row.get(1)?,
            email: row.get(2)?,
            name: row.get(3)?,
            role: OrgRole::parse(&role).unwrap_or(OrgRole::Member),
            organization: row.get(5)?,
            to_account: row.get(6)?,
            by_operator: row.get(7)?,
            mailed: row.get(8)?,
        })
    })?
    .ok_or_else(no_invitation)
}

fn no_invitation() -> ApiError {
    ApiError::new(axum::http::StatusCode::NOT_FOUND, "no_invitation", "This invitation does not work any more; ask for a new one")
}

fn sign_in_to_accept() -> ApiError {
    ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "sign_in_to_accept", "Sign in with the invited account to accept this invitation")
}

/// To whoever tries to set a password through a link an owner handed over, for an account that is not
/// blank (`is_blank`). It does not say why, so it names both ways in: the account's session, and the
/// link the operator prints (`password_link_for_operator`) for one that has no password yet, or signs
/// in to no organization.
fn sign_in_or_ask() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::UNAUTHORIZED,
        "sign_in_to_accept",
        "Sign in with the invited account to accept this invitation; if you cannot, ask whoever runs the server for a link to set a password",
    )
}

/// Whom a link is for, for whoever opened it (`caller`, the account signed in, a newcomer's too):
/// the account's name is shown to the reader of its mailbox, the organization that invites them,
/// and whether answering sets a password or takes the account's own session. A link an owner handed
/// over may be opened by that owner: it says none of this to anybody but the invited account.
pub fn offer(connection: &Connection, token: &str, caller: Option<Id>) -> ApiResult<InvitationOffer> {
    match find(connection, token)? {
        Link::Password { user_id, email, name } => Ok(InvitationOffer {
            kind: InvitationKind::Password,
            name,
            email,
            organization: None,
            needs_password: true,
            yours: false,
            handed_over: false,
            asks_terms: signup::accepted_unproven(connection, user_id)?,
        }),
        Link::Invitation { user_id, email, name, organization, mailed: false, .. } if caller != Some(user_id) => Ok(InvitationOffer {
            kind: InvitationKind::Invite,
            name,
            email,
            organization: Some(organization),
            needs_password: true,
            yours: false,
            handed_over: true,
            asks_terms: true,
        }),
        Link::Invitation { user_id, email, name, organization, to_account, .. } => {
            let needs_password = can_sign_in(connection, user_id)? != Some(true);

            if !needs_password && !to_account {
                return Err(no_invitation());
            }

            Ok(InvitationOffer {
                kind: InvitationKind::Invite,
                name,
                email,
                organization: Some(organization),
                needs_password,
                yours: !needs_password && caller == Some(user_id),
                handed_over: false,
                asks_terms: needs_password,
            })
        }
    }
}

/// What answering a link did.
pub enum Accepted {
    /// A password was set: the account is signed in with a new session.
    SignedIn(Id, Session),
    /// The signed-in owner of the account joined the organization; the session that accepted now
    /// acts in it, under a new CSRF token when it is a browser's.
    Joined { user_id: Id, csrf: Option<String> },
    /// All of it is done, but a password opens no session where they are now: the answer that says so
    /// (`required::refusal`), for once what was done is kept.
    Company(ApiError),
}

/// Answers a link. A link to set a new password, or an invitation for an account that cannot sign
/// in, sets the password and signs the account in; what the account held before does not come back
/// with it. An invitation for an account that can sign in, a newcomer's in no organization yet
/// included, takes the session of that account (`caller`, with the token of its browser session):
/// it adds the membership in the organization that invited them and nothing else.
///
/// An invitation that sets a password gives somebody an account to sign in to, so it takes
/// accepting the terms of whoever runs the instance (`accepts_terms`), as registering does. So does a
/// link to set a new password where a stranger may have accepted them (`signup::accepted_unproven`).
///
/// An organization that lets its members in only through its identity provider (`sso::required`) takes the person in all
/// the same; they come into it by signing in there next ([`Accepted::Company`]).
///
/// A link an owner handed over sets the password of a blank account alone (`is_blank`). Its holder
/// learns that the address has another one only from trying what would have made the account theirs:
/// whatever else stands in the way is said first, and every other account is refused with the same
/// words.
pub fn accept(
    tx: &Tx,
    token: &str,
    password: &str,
    accepts_terms: bool,
    caller: Option<&Account>,
    session_token: Option<&str>,
) -> ApiResult<Accepted> {
    match find(tx, token)? {
        Link::Password { user_id, email, .. } => {
            // While mail goes out, a newcomer says yes to an invitation with the link in its letter,
            // and a new password alone does not say it for them; of one that went out by no letter
            // they may have no link. Asked before the password is set: an account that has none yet is
            // no newcomer's.
            let answers_letters = membership::is_newcomer(tx, user_id)? && mail::ready(tx)?;
            let asks_terms = signup::accepted_unproven(tx, user_id)?;

            if asks_terms {
                signup::check_terms(tx.app(), accepts_terms)?;
            }

            set_password(tx, None, user_id, &email, password, true)?;

            if asks_terms {
                signup::record_terms(tx.app(), tx, user_id)?;
            }

            // Somebody active in no organization (they left their only one) signs in nowhere, so
            // they come back through the oldest invitation waiting at this address, from whichever
            // organization, which the link has just proven they read: without mail, the operator's
            // link is how they answer it. The others then wait in their profile.
            if orgs::home_org(tx, user_id)?.is_none() {
                if let Some((org_id, role)) = waiting(tx, user_id, None, answers_letters)? {
                    // A newcomer signs in without it, so a full organization does not cost them the new
                    // password: its invitation waits.
                    if limits::people_full(tx, org_id, Some(user_id))?.is_none() || !membership::is_newcomer(tx, user_id)? {
                        join(tx, org_id, user_id, role, AuditKind::InvitationAccepted)?;

                        return come_in(tx, user_id, org_id);
                    }
                }
            }

            match auth::create_session(tx.app(), tx, user_id) {
                // The new password stays set.
                Err(refusal) if refusal.code == SSO_REQUIRED => Ok(Accepted::Company(refusal)),
                session => Ok(Accepted::SignedIn(user_id, session?)),
            }
        }
        Link::Invitation { org_id, user_id, email, role, to_account, by_operator, mailed, .. } => {
            if !mailed && caller.map(Account::id) != Some(user_id) {
                signup::check_terms(tx.app(), accepts_terms)?;
                auth::check_password(password)?;
                super::org_deletion::refuse_if_frozen(tx, org_id)?;
                // Before the account is looked at, so that the refusal says nothing of it.
                limits::refuse_if_people_full(tx, org_id, Some(user_id))?;

                if !is_blank(tx, org_id, user_id)? {
                    return Err(sign_in_or_ask());
                }
            }

            if can_sign_in(tx, user_id)? == Some(true) {
                // An invitation follows the address it went to: once the account has another,
                // whoever reads the new one does not answer what was sent to the old.
                if !to_account {
                    return Err(no_invitation());
                }

                match caller {
                    Some(caller) if caller.id() == user_id => {
                        in_person(caller.via_token())?;

                        if caller.org() != Some(org_id) {
                            caller.refuse_confined()?;
                        }
                    }
                    Some(_) => return Err(ApiError::forbidden("This invitation is for another account")),
                    None => return Err(sign_in_to_accept()),
                }

                join(tx, org_id, user_id, role, AuditKind::InvitationAccepted)?;

                if mailed {
                    // The link went to the account's own address.
                    tx.execute("UPDATE user SET email_proven = 1 WHERE id = ?1", [user_id])?;
                }

                let confined = caller.is_some_and(|caller| caller.refuse_confined().is_err());

                return Ok(match move_in(tx, user_id, org_id, confined, session_token)? {
                    Ok(csrf) => Accepted::Joined { user_id, csrf },
                    Err(refusal) => Accepted::Company(refusal),
                });
            }

            // Whoever reads the mailbox the link went to gets the account: one that administers the
            // instance is the instance administrator's to hand out, as switching one on is. Checked
            // here rather than when the invitation went out, which tells the owner nothing.
            let operator = get_user(tx, user_id)?.role == Role::Admin;

            if operator && !by_operator {
                return Err(no_invitation());
            }

            signup::check_terms(tx.app(), accepts_terms)?;
            set_password(tx, Some(org_id), user_id, &email, password, mailed)?;
            signup::record_terms(tx.app(), tx, user_id)?;
            join(tx, org_id, user_id, role, AuditKind::InvitationAccepted)?;

            come_in(tx, user_id, org_id)
        }
    }
}

/// Signs `user_id`, who has just set their password, in to `org_id`, which they have just joined.
fn come_in(tx: &Tx, user_id: Id, org_id: Id) -> ApiResult<Accepted> {
    Ok(match required::refusal(tx.app(), tx, user_id, Some(org_id))? {
        Some(refusal) => Accepted::Company(refusal),
        None => Accepted::SignedIn(user_id, auth::create_session_in(tx.app(), tx, user_id, org_id)?),
    })
}

/// Sets the account's address and password through a link to `email`, which proves the address
/// when the link was sent there (`proves`) rather than handed over by an owner. What the account
/// had before does not come back, nor does what a session somebody else held could still collect:
/// an app it said yes to, or the code of an organization to ask to join once the address was
/// confirmed (`signup::ask_pending`). Nor does the record of terms a stranger may have accepted: the
/// caller asks for them anew. Every link the account has goes with it.
fn set_password(tx: &Tx, org_id: Option<Id>, user_id: Id, email: &str, password: &str, proves: bool) -> ApiResult<()> {
    let hash = auth::hash_password(password)?;
    users::refuse_taken(tx, email, user_id)?;
    // Checked again here, not only when the link was sent: the address may have changed while it
    // was on its way, and a link made before the rule existed must not get round it.
    keeps_address(tx, org_id, user_id, email).map_err(|_| no_invitation())?;

    if proves && signup::accepted_unproven(tx, user_id)? {
        tx.execute("DELETE FROM terms_acceptance WHERE user_id = ?1", [user_id])?;
    }

    tx.execute("UPDATE user SET email = ?1, password_hash = ?2, email_proven = ?4 WHERE id = ?3", (email, hash, user_id, proves))?;
    tx.execute("DELETE FROM session WHERE user_id = ?1", [user_id])?;
    // Each organization a token acted in reads that it went, as when it is revoked by hand.
    let tokens = query_all(tx, "SELECT id, org_id, name FROM api_token WHERE user_id = ?1 ORDER BY id", [user_id], |row| {
        Ok((row.get::<_, Id>(0)?, row.get::<_, Id>(1)?, row.get::<_, String>(2)?))
    })?;
    tx.execute("DELETE FROM api_token WHERE user_id = ?1", [user_id])?;

    for (token_id, token_org, name) in tokens {
        let target = Target::new("token", Some(token_id), name);
        audit::record(tx, &Actor::user(user_id), token_org, AuditKind::ApiTokenRevoked, target, json!({ "reason": "password_set" }))?;
    }

    // So does each organization they made a credential for a runner in.
    let runners = query_all(tx, "DELETE FROM runner_credential WHERE user_id = ?1 RETURNING id, org_id, name", [user_id], |row| {
        Ok((row.get::<_, Id>(0)?, row.get::<_, Id>(1)?, row.get::<_, String>(2)?))
    })?;

    for (credential_id, credential_org, name) in runners {
        let target = Target::new("runner_credential", Some(credential_id), name);
        audit::record(tx, &Actor::user(user_id), credential_org, AuditKind::RunnerCredentialRevoked, target, json!({ "reason": "password_set" }))?;
    }

    tx.execute("DELETE FROM desktop_pairing WHERE user_id = ?1", [user_id])?;
    oauth::forget(tx, user_id, None)?;
    forget_password_link(tx, user_id)?;
    signup::forget_join_code(tx, user_id)
}

/// Makes `user_id` an active member of `org_id`: with `role` when they were none of its people,
/// switched on again with the role they had when they were. A newcomer's sessions in no
/// organization act in it from now on. Each active owner of the organization, the person
/// themselves excepted, is mailed who joined and with what role: the owner who sent the invitation
/// among them while they still own it. `how` is the history's word for the way they came in: an
/// invitation, or the organization's identity provider (`sso::sign_in`).
pub(crate) fn join(tx: &Tx, org_id: Id, user_id: Id, role: OrgRole, how: AuditKind) -> ApiResult<()> {
    // An organization that is to be deleted takes nobody in (TEAM-63).
    super::org_deletion::refuse_if_frozen(tx, org_id)?;
    orgs::add_member(tx, org_id, user_id, role)?;
    tx.execute("UPDATE org_member SET active = 1 WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;
    // The role they have now, which is the invitation's only when they were none of its people.
    let role: String = tx.query_row("SELECT role FROM org_member WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id), |row| row.get(0))?;

    use_up(tx, org_id, user_id)?;
    orgs::adopt_newcomer_sessions(tx, user_id, org_id)?;
    joining::joined_otherwise(tx, org_id, user_id)?;
    // Whoever answers without a session is the person the link was for.
    audit::record(tx, &Actor::user(user_id), org_id, how, Target::user(tx, user_id)?, json!({ "role": role }))?;

    // Whoever the provider let in is always a member.
    let topic = if how == AuditKind::MemberJoinedSso { outbox::THROUGH_PROVIDER } else { role.as_str() };
    let owners: Vec<Id> =
        query_all(tx, "SELECT user_id FROM org_member WHERE org_id = ?1 AND role = 'owner' AND active = 1 ORDER BY user_id", [org_id], |row| row.get(0))?;

    for owner in owners {
        outbox::queue_about_arrival(tx, owner, org_id, user_id, topic)?;
    }

    Ok(())
}

/// `user_id` is one of `org_id`'s people now, whichever way they came in, so their invitation gives them
/// the roles it has in projects and goes. One that has expired gives nothing.
pub fn use_up(tx: &Tx, org_id: Id, user_id: Id) -> ApiResult<()> {
    tx.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2 AND expires_at <= ?3", (org_id, user_id, now_iso()))?;

    for InvitedProject { id, key, role } in projects_of(tx, org_id, user_id)? {
        // An administrator of the project chose the role when they sent the invitation.
        projects::set_member(tx, &ProjectAccess { id, key, role: ProjectRole::Admin }, user_id, Some(role))?;
    }

    tx.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, user_id))?;

    Ok(())
}

/// The browser session that accepted acts in the organization it joined from now on, under a new
/// CSRF token (`orgs::move_session`). Their other sessions and their API tokens stay where they were. So does this one
/// when a password is not enough there (`required::refusal`, the answer to give then), unless the organization's
/// provider let it in (`confined`).
fn move_in(tx: &Tx, user_id: Id, org_id: Id, confined: bool, session_token: Option<&str>) -> ApiResult<Result<Option<String>, ApiError>> {
    if !confined {
        if let Some(refusal) = required::refusal(tx.app(), tx, user_id, Some(org_id))? {
            return Ok(Err(refusal));
        }
    }

    orgs::move_session(tx.app(), tx, user_id, org_id, session_token).map(Ok)
}

/// Which invitations an account answers without their link: those sent to the address it has
/// now, once it has shown it reads that address's mail. An address typed for it proves nothing. What
/// `SENDER_ACTS` asks holds here too.
const ANSWERABLE: &str = "i.expires_at > ?2 AND i.email = u.email COLLATE NOCASE AND u.email_proven = 1";

/// The invitations `user_id` has into organizations they are not active in, for them to answer
/// once signed in (`ANSWERABLE`).
pub fn received(connection: &Connection, user_id: Id) -> ApiResult<Vec<ReceivedInvitation>> {
    let sql = format!(
        "SELECT i.org_id, o.name, s.name, i.sent_at, i.expires_at FROM invitation i JOIN organization o ON o.id = i.org_id
         LEFT JOIN user s ON s.id = i.invited_by JOIN user u ON u.id = i.user_id
         WHERE i.user_id = ?1 AND {ANSWERABLE} AND {SENDER_ACTS}
           AND NOT EXISTS (SELECT 1 FROM org_member m WHERE m.org_id = i.org_id AND m.user_id = i.user_id AND m.active = 1)
         ORDER BY i.sent_at"
    );

    query_all(
        connection,
        &sql,
        (user_id, now_iso()),
        |row| Ok(ReceivedInvitation { org_id: row.get(0)?, organization: row.get(1)?, invited_by: row.get(2)?, sent_at: row.get(3)?, expires_at: row.get(4)? }),
    )
}

/// The oldest invitation `user_id` answers without its link (`ANSWERABLE`), into `org_id` when it
/// is given, and only among those no letter carried when `unmailed` is: the organization and the
/// role they join as.
pub(crate) fn waiting(connection: &Connection, user_id: Id, org_id: Option<Id>, unmailed: bool) -> ApiResult<Option<(Id, OrgRole)>> {
    let sql = format!(
        "SELECT i.org_id, i.role FROM invitation i JOIN user u ON u.id = i.user_id
         WHERE i.user_id = ?1 AND {ANSWERABLE} AND {SENDER_ACTS} AND (?3 IS NULL OR i.org_id = ?3) AND (NOT ?4 OR i.mailed = 0) ORDER BY i.sent_at LIMIT 1"
    );

    query_one(connection, &sql, (user_id, now_iso(), org_id, unmailed), |row| {
        let role: String = row.get(1)?;

        Ok((row.get(0)?, OrgRole::parse(&role).unwrap_or(OrgRole::Member)))
    })
}

/// Invitations are answered by the person in their browser: a token that leaked must not take
/// its account into another organization, nor turn an invitation down.
fn in_person(via_token: bool) -> ApiResult<()> {
    if via_token {
        return Err(ApiError::forbidden("Invitations are answered in the browser, signed in, not with an API token"));
    }

    Ok(())
}

/// Refuses a `caller` who does not answer an invitation into `org_id` in person, or is confined to
/// another organization (`AuthUser::confined`), and a newcomer, who answers with the link.
fn may_answer(connection: &Connection, caller: &Account, org_id: Id) -> ApiResult<()> {
    in_person(caller.via_token())?;
    membership::refuse_newcomer(connection, caller)?;

    if Some(org_id) != caller.org() {
        caller.refuse_confined()?;
    }

    Ok(())
}

/// The signed-in `caller` accepts their invitation into `org_id` without its link, which only an
/// account that has proven its address does (`ANSWERABLE`); see `accept`. The answer inside is for once
/// the membership is kept.
pub fn accept_received(tx: &Tx, caller: &Account, org_id: Id, session_token: Option<&str>) -> ApiResult<Result<Option<String>, ApiError>> {
    may_answer(tx, caller, org_id)?;
    let (org_id, role) = waiting(tx, caller.id(), Some(org_id), false)?.ok_or_else(no_invitation)?;

    join(tx, org_id, caller.id(), role, AuditKind::InvitationAccepted)?;

    move_in(tx, caller.id(), org_id, caller.refuse_confined().is_err(), session_token)
}

/// The signed-in `caller` turns their invitation into `org_id` down: only one they could accept
/// (`ANSWERABLE`), or whoever made an account for somebody else's address would kill the link
/// that went to its real owner.
pub fn decline_received(connection: &Connection, caller: &Account, org_id: Id) -> ApiResult<()> {
    may_answer(connection, caller, org_id)?;
    let (org_id, _) = waiting(connection, caller.id(), Some(org_id), false)?.ok_or_else(no_invitation)?;
    let sent = sent_to(connection, org_id, caller.id())?;
    connection.execute("DELETE FROM invitation WHERE org_id = ?1 AND user_id = ?2", (org_id, caller.id()))?;

    // Named as the organization invited them, and by nobody's account: who the account is stays
    // the person's own, as the invitation never told the organization.
    if let Some((email, name)) = sent {
        audit::record(connection, &Actor::system(INVITED), org_id, AuditKind::InvitationDeclined, Target::invitation(&email, &name), json!({}))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    const MESSAGES_PER_ORG: u32 = limits::DEFAULT_INVITATIONS_PER_DAY as u32;

    fn from(ip: &str) -> ClientIp {
        ClientIp { ip: Some(ip.parse::<IpAddr>().unwrap()), trusted: true }
    }

    #[test]
    fn an_organization_sends_fifty_a_day_and_another_is_counted_on_its_own() {
        let limits = InvitationLimits::default();

        assert!((0..MESSAGES_PER_ORG).all(|n| limits.count(1, &from(&format!("203.0.113.{n}")), MESSAGES_PER_ORG).is_ok()));
        assert_eq!(limits.count(1, &from("198.51.100.1"), MESSAGES_PER_ORG).unwrap_err().code, "too_many_invitations");
        assert!(limits.count(2, &from("198.51.100.1"), MESSAGES_PER_ORG).is_ok());
    }

    #[test]
    fn the_instances_administrator_changes_how_many_an_organization_sends_without_a_restart() {
        let limits = InvitationLimits::default();

        assert!((0..3).all(|n| limits.count(1, &from(&format!("203.0.113.{n}")), 3).is_ok()));
        assert!(limits.count(1, &from("198.51.100.1"), 3).is_err(), "three a day once the administrator says three");
        assert!(limits.count(1, &from("198.51.100.1"), 10).is_ok(), "and more at once when they raise it");
    }

    #[test]
    fn one_address_sends_a_hundred_a_day_whichever_organizations_and_a_refusal_costs_none_of_them() {
        let limits = InvitationLimits::default();
        let address = from("203.0.113.9");

        assert!((0..MESSAGES_PER_ADDRESS).all(|n| limits.count(Id::from(n % 4), &address, MESSAGES_PER_ORG).is_ok()));
        assert_eq!(limits.count(9, &address, MESSAGES_PER_ORG).unwrap_err().code, "too_many_invitations");
        // Organization 9 has sent nothing, so another address still sends its whole share for it.
        assert!((0..MESSAGES_PER_ORG).all(|_| limits.count(9, &from("198.51.100.9"), MESSAGES_PER_ORG).is_ok()));

        let shared = ClientIp::default();
        assert!((0..MESSAGES_SHARED).all(|n| limits.count(Id::from(100 + n / 50), &shared, MESSAGES_PER_ORG).is_ok()));
        assert!(limits.count(200, &shared, MESSAGES_PER_ORG).is_err(), "callers without an address of their own share one count");
        assert!(limits.count(200, &from("198.51.100.10"), MESSAGES_PER_ORG).is_ok());
    }
}
