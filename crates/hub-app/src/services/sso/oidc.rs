//! OpenID Connect with an organization's identity provider: what the provider publishes about itself, the
//! person's way there, and what comes back with them.
//!
//! An owner enters the issuer and the provider names the rest, so every address here goes through
//! `Outbound::check_url` and `Outbound::agent`, follows no redirect and has to answer in full within
//! [`TIMEOUT`] and [`MAX_ANSWER`]. An ID token counts only as this module checks it ([`identify`]): signed
//! with RS256 or ES256 by a key the provider publishes, for this client, this trip and this moment.
//!
//! What goes wrong is a [`Problem`]: words for the owner and a code for the log. Nothing the provider said
//! is passed on, and neither the secret nor a code or a token appears anywhere.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::Utc;
use hub_core::Id;
use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve, Jwk, KeyAlgorithm, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Header, Validation};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::{form_urlencoded, Host, Url};

use crate::app::App;
use crate::auth::random_token;
use crate::client::Limiter;
use crate::error::{ApiError, ApiResult};
use crate::outbound::{self, INTERNAL_ADDRESS};

/// How long a provider has for one answer.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The most one answer may be: Entra's keys are some 20 KiB.
const MAX_ANSWER: u64 = 256 * 1024;
/// A provider's keys are asked for again after this long.
const KEYS_LIVE: Duration = Duration::from_secs(60 * 60);
/// How far the provider's clock may be from this server's, in seconds.
const LEEWAY: u64 = 60;
/// The issuer of every Google account, a company's and anybody's alike: `hd` tells them apart.
const GOOGLE: &str = "https://accounts.google.com";
/// The tenant of personal Microsoft accounts.
const MICROSOFT_PERSONAL: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// An organization's client at its provider. Not `Debug`: it holds the secret.
pub struct Provider {
    pub issuer: String,
    pub client_id: String,
    pub secret: String,
}

impl Provider {
    pub fn is_google(&self) -> bool {
        self.issuer == GOOGLE
    }
}

/// Why a sign-in at a provider did not work.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    Unreachable,
    Internal,
    Settings,
    Issuer,
    Algorithm,
    Declined,
    Refused,
    Credentials,
    Code,
    Keys,
    Clock,
    Token,
    NoEmail,
    UnverifiedEmail,
    GoogleDomain,
}

impl Problem {
    const ALL: [Self; 15] = [
        Self::Unreachable,
        Self::Internal,
        Self::Settings,
        Self::Issuer,
        Self::Algorithm,
        Self::Declined,
        Self::Refused,
        Self::Credentials,
        Self::Code,
        Self::Keys,
        Self::Clock,
        Self::Token,
        Self::NoEmail,
        Self::UnverifiedEmail,
        Self::GoogleDomain,
    ];

    /// How it is stored and logged.
    pub fn code(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Internal => "internal",
            Self::Settings => "settings",
            Self::Issuer => "issuer",
            Self::Algorithm => "algorithm",
            Self::Declined => "declined",
            Self::Refused => "refused",
            Self::Credentials => "credentials",
            Self::Code => "code",
            Self::Keys => "keys",
            Self::Clock => "clock",
            Self::Token => "token",
            Self::NoEmail => "no_email",
            Self::UnverifiedEmail => "unverified_email",
            Self::GoogleDomain => "google_domain",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|problem| problem.code() == code)
    }
}

/// What the owner can do about it. Not a method, so that `web/scripts/check-server-messages.mjs` finds the texts.
pub fn words(problem: Problem) -> &'static str {
    match problem {
        Problem::Unreachable => "The identity provider cannot be reached or does not answer in time; check the issuer, or try again later",
        Problem::Internal => INTERNAL_ADDRESS,
        Problem::Settings => "There is no OpenID Connect provider at this issuer: its settings (/.well-known/openid-configuration) cannot be read there",
        Problem::Issuer => "The identity provider goes by another issuer than the one entered; enter it exactly as the provider gives it, with or without a slash at the end",
        Problem::Algorithm => "The identity provider signs its ID tokens in a way TeamHub does not accept; choose RS256 or ES256 there",
        Problem::Declined => "The identity provider did not let you in: the sign-in was cancelled, or your account there may not use this application",
        Problem::Refused => "The identity provider refused the request; check that the application there is a web application with the authorization code flow, and that TeamHub's redirect address is entered there",
        Problem::Credentials => "The identity provider does not accept the client ID or the client secret; check both, and whether the secret has expired",
        Problem::Code => "The identity provider let you in, but gave no ID token for it; check the redirect address entered there, then try again",
        Problem::Keys => "The ID token is signed with a key the identity provider does not publish; try again in a minute",
        Problem::Clock => "The time in the ID token does not match this server's clock; one of the two clocks is wrong",
        Problem::Token => "The ID token was not issued by this provider for this application and this sign-in, so TeamHub does not accept it",
        Problem::NoEmail => "The identity provider gives no email address; add the email claim to the ID token there",
        Problem::UnverifiedEmail => "The identity provider says that your email address is not verified; verify it there",
        Problem::GoogleDomain => "Your Google account is not in a Google Workspace of a domain this organization has proven; prove the domain first",
    }
}

// ---- Addresses ----

/// An address of a provider: HTTPS, or plain HTTP to this machine, where someone tries it out.
fn address(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    let this_machine = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    let fits = (url.scheme() == "https" || url.scheme() == "http" && this_machine) && url.username().is_empty() && url.password().is_none();

    (fits && url.fragment().is_none()).then_some(url)
}

/// An issuer as an owner enters it, kept to the letter: the provider has to call itself by it.
pub fn clean_issuer(text: &str) -> ApiResult<String> {
    let issuer = text.trim();
    let written = issuer.len() <= 500 && !issuer.chars().any(|character| character.is_whitespace() || character.is_control());
    let url = address(issuer).filter(|url| written && url.query().is_none()).ok_or_else(|| {
        ApiError::bad_request("Enter the issuer as the identity provider gives it: an address that starts with https://, without a query")
    })?;
    let host = url.host_str().unwrap_or_default();
    let tenant = url.path_segments().and_then(|mut parts| parts.next()).unwrap_or_default().to_ascii_lowercase();

    if tenant == MICROSOFT_PERSONAL || (host.contains("microsoftonline") && matches!(tenant.as_str(), "common" | "organizations" | "consumers")) {
        return Err(ApiError::bad_request(
            "This Microsoft address lets in accounts of any company, or personal ones; enter the issuer of your own tenant, with its ID",
        ));
    }

    Ok(issuer.to_string())
}

/// Asks an address of a provider, and answers the status and the JSON that came back; `Null` for
/// anything else, or for more than [`MAX_ANSWER`].
fn ask(app: &App, url: &str, send: impl FnOnce(ureq::Agent, &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, Value), Problem> {
    let url = address(url).ok_or(Problem::Settings)?;
    app.config.outbound.check_url(url.as_str()).map_err(|_| Problem::Internal)?;
    let agent = app.config.outbound.agent(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(url.scheme() == "https")
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .user_agent("team-hub"),
    );
    let unanswered = |error: ureq::Error| {
        if outbound::refusal(&error).is_some() {
            return Problem::Internal;
        }

        tracing::warn!("an identity provider does not answer: {error}");
        Problem::Unreachable
    };
    let mut response = send(agent, url.as_str()).map_err(unanswered)?;
    let status = response.status().as_u16();

    match response.body_mut().with_config().limit(MAX_ANSWER).read_to_vec() {
        Ok(body) => Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null))),
        Err(ureq::Error::BodyExceedsLimit(_)) => Ok((status, Value::Null)),
        Err(error) => Err(unanswered(error)),
    }
}

fn read(app: &App, url: &str) -> Result<(u16, Value), Problem> {
    ask(app, url, |agent, url| agent.get(url).header("Accept", "application/json").call())
}

// ---- What a provider says about itself ----

/// The part of a provider's settings document this module goes by.
#[derive(Deserialize)]
pub struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    id_token_signing_alg_values_supported: Option<Vec<String>>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

/// Reads a provider's settings document. It has to name the issuer it was found at, letter by letter.
pub fn discover(app: &App, issuer: &str) -> Result<Metadata, Problem> {
    let (status, body) = read(app, &format!("{}/.well-known/openid-configuration", issuer.strip_suffix('/').unwrap_or(issuer)))?;

    if status >= 500 {
        return Err(Problem::Unreachable);
    }

    let metadata: Metadata = serde_json::from_value(body).ok().filter(|_| status == 200).ok_or(Problem::Settings)?;

    if metadata.issuer != issuer {
        return Err(Problem::Issuer);
    }

    if metadata.id_token_signing_alg_values_supported.as_ref().is_some_and(|offered| !offered.iter().any(|name| name == "RS256" || name == "ES256")) {
        return Err(Problem::Algorithm);
    }

    Ok(metadata)
}

/// What a trip to a provider is recognized by when the person comes back. Not `Debug`: they are secrets.
pub struct Trip {
    pub state: String,
    pub nonce: String,
    /// The PKCE verifier, whose digest alone goes there with the browser.
    pub verifier: String,
}

impl Trip {
    pub fn new() -> ApiResult<Self> {
        Ok(Self { state: random_token()?, nonce: random_token()?, verifier: random_token()? })
    }
}

/// Where the person's browser goes to sign in at the provider.
pub fn sign_in_url(metadata: &Metadata, provider: &Provider, callback: &str, trip: &Trip) -> Result<String, Problem> {
    let mut url = address(&metadata.authorization_endpoint).ok_or(Problem::Settings)?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &provider.client_id)
        .append_pair("redirect_uri", callback)
        .append_pair("scope", "openid email profile")
        .append_pair("state", &trip.state)
        .append_pair("nonce", &trip.nonce)
        .append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(&trip.verifier)))
        .append_pair("code_challenge_method", "S256");

    Ok(url.into())
}

// ---- What comes back ----

/// Who the provider says the person is, out of an ID token that passed every check.
pub struct Identity {
    /// The provider's own name for the account, which stays when the address changes.
    pub subject: String,
    pub name: Option<String>,
    pub email: Option<String>,
    /// False only when the provider says so: Entra, for one, does not say.
    pub email_verified: bool,
    /// The Google Workspace the account belongs to; none for a personal one.
    pub hosted_domain: Option<String>,
}

/// The person came back from the provider with `query`: trades the code it holds for an ID token and checks that.
pub fn identify(app: &App, org_id: Id, provider: &Provider, callback: &str, trip: &Trip, query: &HashMap<String, String>) -> Result<Identity, Problem> {
    let metadata = discover(app, &provider.issuer)?;

    // Whose answer it is (RFC 9207), of a provider that says it always tells or that did tell.
    if query.get("iss").map_or(metadata.authorization_response_iss_parameter_supported, |issuer| *issuer != provider.issuer) {
        return Err(Problem::Token);
    }

    if let Some(error) = query.get("error") {
        return Err(if error == "access_denied" { Problem::Declined } else { Problem::Refused });
    }

    let code = query.get("code").filter(|code| !code.is_empty()).ok_or(Problem::Refused)?;
    let token = trade(app, provider, &metadata, callback, &trip.verifier, code)?;

    check(app, org_id, provider, &metadata, &trip.nonce, &token)
}

/// The ID token for `code`.
fn trade(app: &App, provider: &Provider, metadata: &Metadata, callback: &str, verifier: &str, code: &str) -> Result<String, Problem> {
    let mut form = vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", callback), ("code_verifier", verifier)];
    // A client says who it is in the header unless the provider names only the form.
    let in_form = metadata.token_endpoint_auth_methods_supported.as_ref().is_some_and(|offered| {
        let offers = |method: &str| offered.iter().any(|name| name == method);

        offers("client_secret_post") && !offers("client_secret_basic")
    });

    if in_form {
        form.extend([("client_id", provider.client_id.as_str()), ("client_secret", provider.secret.as_str())]);
    }

    let (status, body) = ask(app, &metadata.token_endpoint, |agent, url| {
        let mut request = agent.post(url).header("Accept", "application/json");

        if !in_form {
            let encoded = |text: &str| form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
            let credentials = format!("{}:{}", encoded(&provider.client_id), encoded(&provider.secret));
            request = request.header("Authorization", format!("Basic {}", STANDARD.encode(credentials)));
        }

        request.send_form(form)
    })?;

    match (status, body["error"].as_str()) {
        (200, _) => body["id_token"].as_str().map(String::from).ok_or(Problem::Code),
        (401, _) | (_, Some("invalid_client" | "unauthorized_client")) => Err(Problem::Credentials),
        (_, Some("invalid_grant")) => Err(Problem::Code),
        (400..=499, _) => Err(Problem::Refused),
        _ => Err(Problem::Unreachable),
    }
}

/// The claims this module reads. What the specification asks for and is not there fails the token.
#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: Value,
    azp: Option<String>,
    sub: String,
    iat: f64,
    nonce: String,
    name: Option<Value>,
    email: Option<String>,
    email_verified: Option<Value>,
    hd: Option<String>,
}

/// Checks an ID token: its signature, with a published key and the algorithm of that key, and then who issued it,
/// for whom, when, and for which trip.
fn check(app: &App, org_id: Id, provider: &Provider, metadata: &Metadata, nonce: &str, token: &str) -> Result<Identity, Problem> {
    // An algorithm the library does not know, `none` among them, is no header at all to it.
    let header = jsonwebtoken::decode_header(token).map_err(|_| Problem::Algorithm)?;

    if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256) {
        return Err(Problem::Algorithm);
    }

    let key = signing_key(app, org_id, &metadata.jwks_uri, &header)?;
    let mut rules = Validation::new(key.algorithm);
    rules.leeway = LEEWAY;
    rules.validate_nbf = true;
    rules.set_audience(&[&provider.client_id]);
    rules.set_issuer(&[&provider.issuer]);
    rules.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let claims = jsonwebtoken::decode::<Claims>(token, &key.key, &rules)
        .map_err(|error| match error.kind() {
            ErrorKind::ExpiredSignature | ErrorKind::ImmatureSignature => Problem::Clock,
            _ => Problem::Token,
        })?
        .claims;

    if claims.iat > (Utc::now().timestamp() + LEEWAY as i64) as f64 {
        return Err(Problem::Clock);
    }

    // Made for several clients, it has to say that this one asked for it; if it says who did, it was this one.
    let several = claims.aud.as_array().is_some_and(|audiences| audiences.len() > 1);
    let for_us = claims.azp.map_or(!several, |client| client == provider.client_id);

    if claims.iss != provider.issuer || claims.nonce != nonce || !(1..=255).contains(&claims.sub.len()) || !for_us {
        return Err(Problem::Token);
    }

    Ok(Identity {
        subject: claims.sub,
        name: claims.name.as_ref().and_then(Value::as_str).map(String::from),
        email: claims.email.filter(|email| !email.trim().is_empty()),
        email_verified: claims.email_verified.is_none_or(|verified| verified == true || verified == "true"),
        hosted_domain: claims.hd,
    })
}

// ---- Keys ----

/// A key a provider publishes, with the one algorithm it is used with here.
#[derive(Clone)]
struct Key {
    id: Option<String>,
    algorithm: Algorithm,
    key: DecodingKey,
}

/// `published` as a key to check a signature with; none for one of another kind, or for encryption.
fn usable(published: &Value) -> Option<Key> {
    let jwk: Jwk = serde_json::from_value(published.clone()).ok()?;
    let (algorithm, named) = match &jwk.algorithm {
        AlgorithmParameters::RSA(_) => (Algorithm::RS256, KeyAlgorithm::RS256),
        AlgorithmParameters::EllipticCurve(parameters) if parameters.curve == EllipticCurve::P256 => (Algorithm::ES256, KeyAlgorithm::ES256),
        _ => return None,
    };
    let signs = !matches!(jwk.common.public_key_use, Some(PublicKeyUse::Encryption));

    if !signs || jwk.common.key_algorithm.is_some_and(|algorithm| algorithm != named) {
        return None;
    }

    Some(Key { id: jwk.common.key_id.clone(), algorithm, key: DecodingKey::from_jwk(&jwk).ok()? })
}

/// The key a token names, or the only one there is when it names none.
fn matching(keys: &[Key], header: &Header) -> Option<Key> {
    let found = match &header.kid {
        Some(id) => keys.iter().find(|key| key.id.as_ref() == Some(id) && key.algorithm == header.alg),
        None if keys.len() == 1 => keys.first().filter(|key| key.algorithm == header.alg),
        None => None,
    };

    found.cloned()
}

/// The keys of each organization's provider, kept for a while.
pub struct Keys {
    kept: Mutex<HashMap<Id, Kept>>,
    /// Asking again for a key that is not among the kept ones: once a minute for an organization, so that
    /// tokens naming made-up keys do not turn this server on the provider.
    again: Limiter,
}

struct Kept {
    url: String,
    since: Instant,
    keys: Vec<Key>,
}

impl Default for Keys {
    fn default() -> Self {
        Self { kept: Default::default(), again: Limiter::new(1, Duration::from_secs(60), 10_000) }
    }
}

fn signing_key(app: &App, org_id: Id, url: &str, header: &Header) -> Result<Key, Problem> {
    let store = &app.sso.keys;
    let known = {
        let kept = store.kept.lock().unwrap_or_else(PoisonError::into_inner);

        kept.get(&org_id).filter(|kept| kept.url == url && kept.since.elapsed() < KEYS_LIVE).map(|kept| matching(&kept.keys, header))
    };

    match known {
        Some(Some(key)) => return Ok(key),
        Some(None) if !store.again.hit(&org_id.to_string()) => return Err(Problem::Keys),
        _ => {}
    }

    let (status, body) = read(app, url)?;
    let keys: Vec<Key> = body["keys"].as_array().filter(|_| status == 200).ok_or(Problem::Keys)?.iter().filter_map(usable).collect();
    let found = matching(&keys, header);
    let mut kept = store.kept.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|_, kept| kept.since.elapsed() < KEYS_LIVE);
    kept.insert(org_id, Kept { url: url.to_string(), since: Instant::now(), keys });

    found.ok_or(Problem::Keys)
}
