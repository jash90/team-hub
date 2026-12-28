//! The domains an organization proves to be its own (TEAM-220): it publishes a TXT record this server gives it,
//! and the resolver of the instance (`Config::dns_url`, DNS over HTTPS) is asked for it. A domain is proven for one
//! organization at a time, and for as long as that organization keeps it.

use std::time::Duration;

use hub_core::{AuditKind, Id, SsoDomain};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{count, may_set_up};
use crate::app::App;
use crate::auth::{random_token, AuthUser};
use crate::db::{now_iso, query_all, query_one};
use crate::error::{ApiError, ApiResult};
use crate::services::audit::{self, Target};

/// The most domains one organization enters.
const MAX_DOMAINS: i64 = 20;
/// The type of a TXT record.
const TXT: i64 = 16;

const NO_ANSWER: &str = "The DNS resolver of this server does not answer; try again later";

/// What the record of a domain says.
fn record(proof_token: &str) -> String {
    format!("team-hub-verification={proof_token}")
}

pub fn list(connection: &Connection, org_id: Id) -> ApiResult<Vec<SsoDomain>> {
    query_all(connection, "SELECT domain, proof_token, verified_at FROM org_domain WHERE org_id = ?1 ORDER BY domain", [org_id], |row| {
        Ok(SsoDomain { domain: row.get(0)?, record: record(&row.get::<_, String>(1)?), verified_at: row.get(2)? })
    })
}

/// Whether `org_id` has proven `domain`.
pub fn is_proven(connection: &Connection, org_id: Id, domain: Option<&str>) -> ApiResult<bool> {
    let found: Option<i64> = query_one(
        connection,
        "SELECT 1 FROM org_domain WHERE org_id = ?1 AND domain = lower(?2) AND verified_at IS NOT NULL",
        (org_id, domain),
        |row| row.get(0),
    )?;

    Ok(found.is_some())
}

/// The domain of an e-mail address, as [`clean`] has it; none for what is no address.
pub(super) fn of_address(email: &str) -> Option<String> {
    email.split_once('@').and_then(|(_, domain)| clean(domain).ok())
}

/// A domain's name as DNS has it: in lower case, in letters, digits and hyphens (`xn--…` for any other).
fn clean(text: &str) -> ApiResult<String> {
    let label = |label: &str| (1..=63).contains(&label.len()) && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');

    match url::Host::parse(text.trim().trim_end_matches('.')) {
        Ok(url::Host::Domain(name)) if name.len() <= 253 && name.contains('.') && name.split('.').all(label) => Ok(name),
        _ => Err(ApiError::bad_request("Enter a domain, such as example.com")),
    }
}

/// The domain is there with a record to publish, not proven yet. Entered again it keeps its record.
pub fn add(app: &App, user: &AuthUser, domain: &str) -> ApiResult<()> {
    may_set_up(user)?;
    let domain = clean(domain)?;
    let proof_token = random_token()?;

    app.db.write(|tx| {
        tx.execute("INSERT INTO org_domain (org_id, domain, proof_token) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING", (user.org, &domain, &proof_token))?;
        let entered: i64 = tx.query_row("SELECT count(*) FROM org_domain WHERE org_id = ?1", [user.org], |row| row.get(0))?;

        if entered > MAX_DOMAINS {
            return Err(ApiError::bad_request("An organization enters at most 20 domains"));
        }

        Ok(())
    })
}

/// Proves a domain by its record. The instance's administrator, as an owner of the organization, may vouch for it
/// instead: a network without a way out has no resolver to ask.
pub fn verify(app: &App, user: &AuthUser, domain: &str, vouch: bool) -> ApiResult<()> {
    may_set_up(user)?;

    if vouch {
        user.require_operator()?;
    }

    let domain = clean(domain)?;
    let found: Option<(String, Option<String>)> = app.read(|connection| {
        query_one(connection, "SELECT proof_token, verified_at FROM org_domain WHERE org_id = ?1 AND domain = ?2", (user.org, &domain), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    })?;
    let (proof_token, verified_at) = found.ok_or_else(|| ApiError::not_found("Domain"))?;

    if verified_at.is_some() {
        return Ok(());
    }

    if !vouch {
        count(&app.sso.lookups, user.org)?;

        if !published(app, &domain)?.contains(&record(&proof_token)) {
            return Err(ApiError::conflict("The TXT record is not there yet; DNS can take a while to show a new one, so try again later"));
        }
    }

    app.db.write(|tx| {
        // Said only to somebody who has just proven the domain. The index `org_domain_proven` stands behind it.
        let taken: Option<i64> =
            query_one(tx, "SELECT 1 FROM org_domain WHERE domain = ?1 AND org_id != ?2 AND verified_at IS NOT NULL", (&domain, user.org), |row| row.get(0))?;

        if taken.is_some() {
            return Err(ApiError::conflict("Another organization on this server has proven this domain; it has to remove it first"));
        }

        // The record that was found, and not one given since.
        let proven = tx.execute(
            "UPDATE org_domain SET verified_at = ?4 WHERE org_id = ?1 AND domain = ?2 AND proof_token = ?3",
            (user.org, &domain, &proof_token, now_iso()),
        )?;

        if proven == 0 {
            return Err(ApiError::not_found("Domain"));
        }

        audit::record(tx, &user.actor(), user.org, AuditKind::OrgDomainProven, Target::new("domain", None, &domain), json!({ "vouched": vouch }))
    })
}

/// Gives a domain up, proven or not; another organization may prove it from now on. An address there leads nobody to
/// the provider any more (`sign_in::start`). Whoever the provider is known to let in still gets in, whatever their
/// address: they start with one in another domain the organization has proven, and with none left only through
/// `required::start`. At Google the Workspace's own domain has to stay proven too (`is_foreign`).
pub fn remove(app: &App, user: &AuthUser, domain: &str) -> ApiResult<()> {
    may_set_up(user)?;
    let domain = clean(domain)?;

    app.db.write(|tx| {
        let proven: Option<bool> = query_one(
            tx,
            "DELETE FROM org_domain WHERE org_id = ?1 AND domain = ?2 RETURNING verified_at IS NOT NULL",
            (user.org, &domain),
            |row| row.get(0),
        )?;

        if proven.ok_or_else(|| ApiError::not_found("Domain"))? {
            audit::record(tx, &user.actor(), user.org, AuditKind::OrgDomainRemoved, Target::new("domain", None, &domain), json!({}))?;
        }

        Ok(())
    })
}

/// What the TXT records of `domain` say, asked of the resolver only the operator sets.
fn published(app: &App, domain: &str) -> ApiResult<Vec<String>> {
    let failed = |why: String| {
        tracing::warn!("the DNS resolver ({}) does not answer: {why}", app.config.dns_url);
        ApiError::upstream(NO_ANSWER)
    };
    let agent = app.config.outbound.unguarded_agent(
        ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).timeout_global(Some(Duration::from_secs(10))).user_agent("team-hub"),
    );
    let mut response = agent
        .get(&app.config.dns_url)
        .query("name", domain)
        .query("type", "TXT")
        .header("Accept", "application/dns-json")
        .call()
        .map_err(|error| failed(error.to_string()))?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(256 * 1024).read_to_vec().map_err(|error| failed(error.to_string()))?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

    // 0: found, or nothing of that type. 3: there is no such name.
    if !matches!(answer["Status"].as_i64(), Some(0 | 3)) {
        return Err(failed(format!("HTTP status {status}, DNS status {}", answer["Status"])));
    }

    // Of the name that was asked for: another one it is an alias of proves nothing about it.
    let its_own = |entry: &&Value| {
        entry["type"].as_i64() == Some(TXT) && entry["name"].as_str().is_some_and(|name| name.trim_end_matches('.').eq_ignore_ascii_case(domain))
    };

    Ok(answer["Answer"].as_array().into_iter().flatten().filter(its_own).filter_map(|entry| entry["data"].as_str()).map(text_of).collect())
}

/// A TXT record as text. A resolver gives it bare, or as the strings it is made of, each in quotes.
fn text_of(data: &str) -> String {
    if !data.starts_with('"') {
        return data.to_string();
    }

    let (mut text, mut inside, mut characters) = (String::new(), false, data.chars());

    while let Some(character) = characters.next() {
        match character {
            '"' => inside = !inside,
            '\\' if inside => text.extend(characters.next()),
            character if inside => text.push(character),
            _ => {}
        }
    }

    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_written_as_dns_has_it() {
        for (entered, name) in [(" Example.COM. ", "example.com"), ("bücher.example", "xn--bcher-kva.example"), ("a-1.b.example", "a-1.b.example")] {
            assert_eq!(clean(entered).ok().as_deref(), Some(name), "{entered}");
        }

        for entered in ["", ".", "localhost", "10.1.2.3", "[::1]", "ada@acme.example", "https://acme.example", "acme.example/x", "_dmarc.acme.example", "a..example", "acme example.com"] {
            assert!(clean(entered).is_err(), "{entered}");
        }
    }

    #[test]
    fn a_record_reads_the_same_however_a_resolver_gives_it() {
        for data in [r#"team-hub-verification=ab"c"#, r#""team-hub-verification=ab\"c""#, r#""team-hub-" "verification=ab\"c""#] {
            assert_eq!(text_of(data), r#"team-hub-verification=ab"c"#, "{data}");
        }
    }
}
