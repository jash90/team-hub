//! A stand-in for an organization's OpenID Connect provider (TEAM-220): its settings document, its keys,
//! the person's consent and the token endpoint; and, on the same address, for the DNS-over-HTTPS
//! resolver that is asked for the records of a domain. Its tokens are signed with `ring`, not with the
//! library that checks them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use ring::rand::SystemRandom;
use ring::rsa::PublicKeyComponents;
use ring::signature::{EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const CLIENT_ID: &str = "team-hub at acme";
/// With what a form and a header have to escape.
pub const CLIENT_SECRET: &str = "sso-client:secret%4711+";
/// Where it expects people to be sent back to.
pub const CALLBACK: &str = "https://hub.example/api/sso/callback";
/// The access token it hands out beside the ID token, which nobody asked for.
pub const ACCESS_TOKEN: &str = "sso-access-token-4711";
/// The person who signs in there.
pub const SUBJECT: &str = "subject-4711";
pub const EMAIL: &str = "ada@acme.example";

/// How an ID token is signed.
#[derive(Clone, Copy, PartialEq)]
pub enum Signed {
    Rs256,
    Es256,
    /// With another key than the one published under the same name.
    Forged,
    /// HS256 with the published RSA key as the shared secret.
    PublicKeyAsSecret,
    /// `alg: none`, with no signature.
    Not,
}

/// What a person was sent to it with, until the code is traded.
#[derive(Clone)]
struct Consent {
    nonce: String,
    challenge: String,
}

pub struct ProviderState {
    /// Entries of its settings document in place of its own; `null` leaves one out.
    pub metadata: Value,
    /// Claims of the ID tokens in place of the usual ones; `null` leaves one out.
    pub claims: Value,
    pub signed: Signed,
    /// The name of the key in the token, none for a token that names none.
    pub kid: Option<&'static str>,
    /// The keys it publishes.
    pub keys: Vec<Value>,
    /// Answers with this in place of the page of the same path: status, content and `Location`.
    pub instead: HashMap<&'static str, (StatusCode, String, &'static str)>,
    /// Every path it was asked for.
    pub asked: Vec<String>,
    /// What it handed out and got that must never be seen again: codes, verifiers, tokens.
    pub secrets: Vec<String>,
    consents: HashMap<String, Consent>,
    /// The TXT records of a name, as the resolver sends them.
    pub records: HashMap<&'static str, Vec<Value>>,
}

#[derive(Clone)]
pub struct FakeProvider {
    pub url: String,
    state: Arc<Mutex<ProviderState>>,
    ec: Arc<Vec<u8>>,
    another_ec: Arc<Vec<u8>>,
}

fn rsa() -> RsaKeyPair {
    let body: String = super::github::PEM.lines().filter(|line| !line.starts_with("-----")).collect();

    RsaKeyPair::from_der(&STANDARD.decode(body).unwrap()).unwrap()
}

fn ec(pkcs8: &[u8]) -> EcdsaKeyPair {
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &SystemRandom::new()).unwrap()
}

fn new_ec() -> Arc<Vec<u8>> {
    Arc::new(EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap().as_ref().to_vec())
}

/// The RSA key as a provider publishes it, under the name `kid`.
pub fn rsa_jwk(kid: &str) -> Value {
    let public = PublicKeyComponents::<Vec<u8>>::from(rsa().public());

    json!({
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": kid,
        "n": URL_SAFE_NO_PAD.encode(public.n),
        "e": URL_SAFE_NO_PAD.encode(public.e),
    })
}

/// `base` with the entries of `over` in their place, without those that are `null` there.
fn over(mut base: Value, over: &Value) -> Value {
    for (name, value) in over.as_object().into_iter().flatten() {
        if value.is_null() {
            base.as_object_mut().unwrap().remove(name);
        } else {
            base[name.as_str()] = value.clone();
        }
    }

    base
}

/// The parameters of an address or a form.
pub fn parameters(text: &str) -> HashMap<String, String> {
    let query = text.split_once('?').map_or(text, |(_, query)| query);

    query.split('&').filter_map(|pair| pair.split_once('=')).map(|(name, value)| (decoded(name), decoded(value))).collect()
}

fn decoded(text: &str) -> String {
    let (mut bytes, mut out) = (text.bytes(), Vec::new());

    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'+' => b' ',
            b'%' => u8::from_str_radix(&String::from_utf8(vec![bytes.next().unwrap(), bytes.next().unwrap()]).unwrap(), 16).unwrap(),
            byte => byte,
        });
    }

    String::from_utf8(out).unwrap()
}

impl FakeProvider {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = ProviderState {
            metadata: json!({}),
            claims: json!({}),
            signed: Signed::Rs256,
            kid: Some("rsa-1"),
            keys: Vec::new(),
            instead: HashMap::new(),
            asked: Vec::new(),
            secrets: Vec::new(),
            consents: HashMap::new(),
            records: HashMap::new(),
        };
        let fake = Self {
            url: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::new(Mutex::new(state)),
            ec: new_ec(),
            another_ec: new_ec(),
        };
        fake.state().keys = vec![rsa_jwk("rsa-1"), fake.ec_jwk("ec-1")];
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(metadata))
            .route("/keys", get(keys))
            .route("/token", post(token))
            .route("/dns", get(dns))
            .layer(middleware::from_fn_with_state(fake.clone(), answered_instead))
            .with_state(fake.clone());

        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        fake
    }

    /// Hold it only for a statement: the provider cannot answer while it is held.
    pub fn state(&self) -> MutexGuard<'_, ProviderState> {
        self.state.lock().unwrap()
    }

    pub fn dns_url(&self) -> String {
        format!("{}/dns", self.url)
    }

    pub fn ec_jwk(&self, kid: &str) -> Value {
        let key = ec(&self.ec);
        let point = key.public_key().as_ref();

        json!({ "kty": "EC", "crv": "P-256", "kid": kid, "x": URL_SAFE_NO_PAD.encode(&point[1..33]), "y": URL_SAFE_NO_PAD.encode(&point[33..]) })
    }

    /// How often it was asked for `path`.
    pub fn asked(&self, path: &str) -> usize {
        self.state().asked.iter().filter(|asked| *asked == path).count()
    }

    /// The person says yes at the address they were sent to; answers where they are sent back to.
    pub fn consent(&self, url: &str) -> String {
        let sent = parameters(url);
        assert!(url.starts_with(&format!("{}/authorize?", self.url)), "{url}");
        assert_eq!(
            [&sent["response_type"], &sent["client_id"], &sent["redirect_uri"], &sent["scope"], &sent["code_challenge_method"]],
            ["code", CLIENT_ID, CALLBACK, "openid email profile", "S256"],
        );
        let mut state = self.state();
        let code = format!("sso-code-{}-4711", state.consents.len() + state.secrets.len());
        state.consents.insert(code.clone(), Consent { nonce: sent["nonce"].clone(), challenge: sent["code_challenge"].clone() });
        state.secrets.extend([code.clone(), sent["nonce"].clone(), sent["state"].clone()]);

        format!("/api/sso/callback?code={code}&state={}", sent["state"])
    }

    /// A TXT record of `name` as the resolver has it.
    pub fn publish(&self, name: &'static str, text: &str) {
        self.state().records.entry(name).or_default().push(json!({ "name": format!("{name}."), "type": 16, "TTL": 300, "data": format!("\"{text}\"") }));
    }

    fn sign(&self, claims: &Value) -> String {
        let signed = self.state().signed;
        let kid = self.state().kid;
        let algorithm = match signed {
            Signed::Rs256 => "RS256",
            Signed::Es256 | Signed::Forged => "ES256",
            Signed::PublicKeyAsSecret => "HS256",
            Signed::Not => "none",
        };
        let head = over(json!({ "alg": algorithm, "typ": "JWT" }), &json!({ "kid": kid }));
        let message = format!("{}.{}", URL_SAFE_NO_PAD.encode(head.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
        let with_ec = |pkcs8: &[u8]| ec(pkcs8).sign(&SystemRandom::new(), message.as_bytes()).unwrap().as_ref().to_vec();
        let signature = match signed {
            Signed::Rs256 => {
                let key = rsa();
                let mut signature = vec![0; key.public().modulus_len()];
                key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message.as_bytes(), &mut signature).unwrap();
                signature
            }
            Signed::Es256 => with_ec(&self.ec),
            Signed::Forged => with_ec(&self.another_ec),
            Signed::PublicKeyAsSecret => {
                let mut mac = Hmac::<Sha256>::new_from_slice(rsa().public_key().as_ref()).unwrap();
                mac.update(message.as_bytes());
                mac.finalize().into_bytes().to_vec()
            }
            Signed::Not => Vec::new(),
        };

        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

async fn answered_instead(State(fake): State<FakeProvider>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let instead = {
        let mut state = fake.state();
        state.asked.push(path.clone());
        state.instead.get(path.as_str()).cloned()
    };

    match instead {
        Some((status, body, location)) => (status, [(header::LOCATION, location)], body).into_response(),
        None => next.run(request).await,
    }
}

async fn metadata(State(fake): State<FakeProvider>) -> Json<Value> {
    let own = json!({
        "issuer": fake.url,
        "authorization_endpoint": format!("{}/authorize", fake.url),
        "token_endpoint": format!("{}/token", fake.url),
        "jwks_uri": format!("{}/keys", fake.url),
        "response_types_supported": ["code"],
        "id_token_signing_alg_values_supported": ["RS256", "ES256"],
    });

    Json(over(own, &fake.state().metadata))
}

async fn keys(State(fake): State<FakeProvider>) -> Json<Value> {
    Json(json!({ "keys": fake.state().keys }))
}

/// Who asks: in the header as OpenID Connect has it by default, or in the form where the settings
/// document says that alone.
fn client_of(fake: &FakeProvider, headers: &HeaderMap, form: &HashMap<String, String>) -> Option<(String, String)> {
    if fake.state().metadata["token_endpoint_auth_methods_supported"] == json!(["client_secret_post"]) {
        return Some((form.get("client_id")?.clone(), form.get("client_secret")?.clone()));
    }

    let basic = headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Basic ")?;
    let text = String::from_utf8(STANDARD.decode(basic).ok()?).ok()?;
    let (id, secret) = text.split_once(':')?;

    Some((decoded(id), decoded(secret)))
}

async fn token(State(fake): State<FakeProvider>, headers: HeaderMap, body: String) -> Response {
    let form = parameters(&body);
    let refused = |status: StatusCode, code: &str| (status, Json(json!({ "error": code, "error_description": "sso-description-4711" }))).into_response();

    if client_of(&fake, &headers, &form) != Some((CLIENT_ID.to_string(), CLIENT_SECRET.to_string())) {
        return refused(StatusCode::UNAUTHORIZED, "invalid_client");
    }

    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let consent = form.get("code").and_then(|code| fake.state().consents.remove(code));
    let Some(consent) = consent.filter(|consent| {
        form["grant_type"] == "authorization_code" && form["redirect_uri"] == CALLBACK && consent.challenge == URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier))
    }) else {
        return refused(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let now = chrono::Utc::now().timestamp();
    let own = json!({
        "iss": fake.url, "sub": SUBJECT, "aud": CLIENT_ID, "exp": now + 300, "iat": now, "nonce": consent.nonce,
        "email": EMAIL, "email_verified": true, "name": "Ada Acme",
    });
    let claims = over(own, &fake.state().claims);
    let token = fake.sign(&claims);
    fake.state().secrets.extend([verifier, token.clone(), ACCESS_TOKEN.to_string()]);

    Json(json!({ "access_token": ACCESS_TOKEN, "token_type": "Bearer", "expires_in": 300, "id_token": token })).into_response()
}

async fn dns(State(fake): State<FakeProvider>, Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(query["type"], "TXT");
    fake.state().asked.push(format!("dns {}", query["name"]));

    match fake.state().records.get(query["name"].as_str()) {
        Some(records) => Json(json!({ "Status": 0, "Answer": records })),
        None => Json(json!({ "Status": 3, "Question": [{ "name": query["name"], "type": 16 }] })),
    }
}
