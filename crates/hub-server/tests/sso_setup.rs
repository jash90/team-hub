//! An owner sets up single sign-on (TEAM-220): the organization's identity provider, a trip to it that tries it
//! out, and the domains the organization proves. Who may do that, what a wrong answer of the provider comes to,
//! what ends with the provider, and that nothing of it is there while the instance has it off.

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::http::{Method, StatusCode};
use axum::Router;
use common::identity::{identify, let_in, only_identified};
use common::oidc::{rsa_jwk, FakeProvider, Signed, CALLBACK, CLIENT_ID, CLIENT_SECRET};
use common::{act_in, join_org, other_org, Client};
use hub_app::auth::digest;
use hub_app::outbound::{Outbound, INTERNAL_ADDRESS};
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);
const SSO: &str = "/api/org/sso";
const TEST: &str = "/api/org/sso/test";
const DOMAINS: &str = "/api/org/sso/domains";
const VERIFY: &str = "/api/org/sso/domains/verify";
const NOT_HERE: &str = "/settings/sso?error=state";

fn directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-sso-setup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);

    directory
}

struct Hub {
    app: App,
    router: Router,
    /// Organization 1's owner and the instance's administrator.
    admin: Client,
    provider: FakeProvider,
}

impl Hub {
    /// An instance with single sign-on on, where nothing is set up.
    async fn bare(outbound: Outbound) -> Self {
        let provider = FakeProvider::start().await;
        let config = Config { sso: true, dns_url: provider.dns_url(), base_url: "https://hub.example/".to_string(), outbound, ..Config::for_tests(directory()) };
        let app = App::new(config, modules()).unwrap();
        let router = build_router(app.clone());
        let mut admin = Client::new(router.clone());
        admin.setup(false).await;

        Self { app, router, admin, provider }
    }

    /// And one whose first organization entered the stand-in as its provider.
    async fn start() -> Self {
        let mut hub = Self::bare(Outbound::for_tests()).await;
        let entered = hub.entered();
        hub.admin.put(SSO, entered).await;

        hub
    }

    fn entered(&self) -> Value {
        json!({ "issuer": self.provider.url, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET })
    }

    /// Organization 2 with an owner of its own.
    async fn olga(&mut self) -> Client {
        other_org(&self.app, &mut self.admin, "Olga Other", "olga@other.example").await.0
    }

    /// The administrator goes to the provider, says yes and comes back; answers where they land.
    async fn trip(&mut self) -> String {
        let url = self.admin.post(TEST, json!({})).await["url"].as_str().expect("an address").to_string();

        landing(&mut self.admin, &self.provider.consent(&url)).await
    }

    /// What the trip found wrong; it has to find something.
    async fn problem(&mut self) -> String {
        assert_eq!(self.trip().await, "/settings/sso?sso=problem");

        self.admin.get(SSO).await["problem"].as_str().expect("a problem").to_string()
    }

    fn count(&self, sql: &str) -> i64 {
        self.app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
    }

    fn exec(&self, sql: &str) {
        self.app.db.write(|tx| Ok(tx.execute_batch(sql)?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message));
    }

    /// The kinds of the organization's audit entries about single sign-on, oldest first.
    async fn logged(&mut self) -> Vec<String> {
        let page = self.admin.get("/api/org/audit").await;
        let mut kinds: Vec<String> = page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| ["provider", "domain"].contains(&entry["targetType"].as_str().unwrap()) || entry["targetLabel"] == "sso.client_secret")
            .map(|entry| format!("{} {}", entry["kind"].as_str().unwrap(), entry["targetLabel"].as_str().unwrap()))
            .collect();
        kinds.reverse();

        kinds
    }
}

/// Where a browser that opens `path` is sent on to.
async fn landing(client: &mut Client, path: &str) -> String {
    let (status, location) = client.visit(path).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{path}");

    location.expect("a redirect")
}

/// `client` is refused with `status` and a message that begins with `words`.
async fn refused(client: &mut Client, method: Method, path: &str, body: Value, status: StatusCode, words: &str) {
    let (got, answer) = client.send(method.clone(), path, Some(body)).await;
    let message = answer["error"]["message"].as_str().unwrap_or("");

    assert!(got == status && message.starts_with(words), "{method} {path}: {got} {answer}");
}

// ---- The provider ----

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_enters_the_provider_and_tries_it_out() {
    let mut hub = Hub::bare(Outbound::for_tests()).await;
    let empty = json!({ "callbackUrl": CALLBACK, "issuer": null, "clientId": null, "clientSecretHint": null, "testedAt": null, "problem": null, "enabled": false, "jit": false, "required": false, "domains": [] });
    assert_eq!(hub.admin.get(SSO).await, empty);
    refused(&mut hub.admin, Method::POST, TEST, json!({}), StatusCode::CONFLICT, "Enter the identity provider first").await;

    let entered = hub.entered();
    let saved = hub.admin.put(SSO, entered.clone()).await;
    assert_eq!([&saved["issuer"], &saved["clientId"], &saved["testedAt"]], [&entered["issuer"], &json!(CLIENT_ID), &Value::Null]);
    assert!(saved["clientSecretHint"].is_string() && !saved.to_string().contains(CLIENT_SECRET), "{saved}");
    assert_eq!(hub.provider.state().asked.len(), 0, "saving asks nobody");

    let people = "SELECT (SELECT count(*) FROM user) * 100 + (SELECT count(*) FROM session) * 10 + (SELECT count(*) FROM user_identity)";
    let before = hub.count(people);

    // Signed either way, with the client's secret in the header or in the form, and saying whose answer it is.
    for (signed, kid) in [(Signed::Rs256, Some("rsa-1")), (Signed::Es256, Some("ec-1"))] {
        for methods in [Value::Null, json!(["client_secret_post"]), json!(["private_key_jwt", "client_secret_basic", "client_secret_post"])] {
            {
                let mut state = hub.provider.state();
                (state.signed, state.kid) = (signed, kid);
                state.metadata = json!({ "token_endpoint_auth_methods_supported": methods });
            }

            assert_eq!(hub.trip().await, "/settings/sso?sso=tested", "{kid:?} {methods}");
        }
    }

    let tested = hub.admin.get(SSO).await;
    assert!(tested["testedAt"].is_string() && tested["problem"].is_null(), "{tested}");
    assert_eq!(hub.count(people), before, "a test makes no account, no session and no identity");
    assert_eq!(hub.count("SELECT count(*) FROM sso_state"), 0);
    let issuer = hub.provider.url.clone();
    let mut entries = vec![format!("org.sso_changed {issuer}"), "secret.set sso.client_secret".to_string()];
    entries.extend((0..6).map(|_| format!("org.sso_tested {issuer}")));
    assert_eq!(hub.logged().await, entries);

    // A failed test after a good one says what is wrong now; the next good one clears it.
    hub.provider.state().claims = json!({ "email": null });
    assert!(hub.problem().await.starts_with("The identity provider gives no email address"));
    hub.provider.state().claims = json!({});
    hub.trip().await;
    assert!(hub.admin.get(SSO).await["problem"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_id_token_counts_only_with_every_check_passed() {
    let mut hub = Hub::start().await;
    let now = chrono::Utc::now().timestamp();
    let url = hub.provider.url.clone();
    let token = "The ID token was not issued by this provider for this application and this sign-in";
    let clock = "The time in the ID token does not match";
    let algorithm = "The identity provider signs its ID tokens in a way TeamHub does not accept";
    let keys = "The ID token is signed with a key the identity provider does not publish";

    for (claims, words) in [
        (json!({ "iss": format!("{url}/") }), token),
        (json!({ "iss": [url] }), token),
        (json!({ "aud": "another client" }), token),
        (json!({ "aud": ["another client"] }), token),
        (json!({ "aud": [] }), token),
        // Made for several clients: it has to say that this one asked.
        (json!({ "aud": [CLIENT_ID, "another client"] }), token),
        (json!({ "azp": "another client" }), token),
        (json!({ "aud": [CLIENT_ID, "another client"], "azp": "another client" }), token),
        (json!({ "nonce": "another" }), token),
        (json!({ "nonce": null }), token),
        (json!({ "sub": null }), token),
        (json!({ "sub": "" }), token),
        (json!({ "exp": null }), token),
        (json!({ "iat": null }), token),
        (json!({ "exp": now - 120 }), clock),
        (json!({ "iat": now + 600 }), clock),
        (json!({ "nbf": now + 600 }), clock),
        (json!({ "email": "" }), "The identity provider gives no email address"),
        (json!({ "email_verified": false }), "The identity provider says that your email address is not verified"),
        (json!({ "email_verified": "false" }), "The identity provider says that your email address is not verified"),
    ] {
        hub.provider.state().claims = claims.clone();
        let problem = hub.problem().await;
        assert!(problem.starts_with(words), "{claims}: {problem}");
    }

    // One organization makes no more trips than those in a while.
    refused(&mut hub.admin, Method::POST, TEST, json!({}), StatusCode::TOO_MANY_REQUESTS, "Too many attempts").await;
    let mut hub = Hub::start().await;

    for claims in [
        json!({ "aud": [CLIENT_ID] }),
        json!({ "aud": [CLIENT_ID, "another client"], "azp": CLIENT_ID }),
        // Entra does not say whether an address is verified.
        json!({ "email_verified": null }),
        json!({ "email_verified": "true" }),
    ] {
        hub.provider.state().claims = claims.clone();
        assert_eq!(hub.trip().await, "/settings/sso?sso=tested", "{claims}");
    }

    hub.provider.state().claims = json!({});

    for (signed, kid, words) in [
        (Signed::Not, None, algorithm),
        (Signed::Not, Some("rsa-1"), algorithm),
        (Signed::PublicKeyAsSecret, Some("rsa-1"), algorithm),
        (Signed::Forged, Some("ec-1"), token),
        // The name of another key, whose algorithm is not the token's; no name, where there are two keys.
        (Signed::Es256, Some("rsa-1"), keys),
        (Signed::Es256, None, keys),
    ] {
        hub.provider.state().signed = signed;
        hub.provider.state().kid = kid;
        let problem = hub.problem().await;
        assert!(problem.starts_with(words), "{kid:?}: {problem}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trip_counts_once_and_only_for_the_session_that_started_it() {
    let mut hub = Hub::start().await;
    let start = |answer: Value| answer["url"].as_str().unwrap().to_string();

    // Without one, and with a value nobody gave out.
    for path in ["/api/sso/callback", "/api/sso/callback?state=&code=x", "/api/sso/callback?state=made-up&code=x"] {
        assert_eq!(landing(&mut hub.admin, path).await, NOT_HERE, "{path}");
    }

    // Another browser of the same owner, another owner, and nobody: the trip stays the first one's.
    let mut again = Client::new(hub.router.clone());
    again.post("/api/login", json!({ "email": "admin@example.com", "password": "correct horse" })).await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@one.example").await;
    hub.exec(&format!("UPDATE org_member SET role = 'owner' WHERE user_id = {mia_id}"));
    let url = start(hub.admin.post(TEST, json!({})).await);
    let back = hub.provider.consent(&url);
    assert_eq!(landing(&mut again, &back).await, NOT_HERE);
    assert_eq!(landing(&mut mia, &back).await, NOT_HERE);
    assert_eq!(landing(&mut Client::new(hub.router.clone()), &back).await, "/settings/sso?error=signed-out");
    assert_eq!(landing(&mut hub.admin, &back).await, "/settings/sso?sso=tested");
    assert_eq!(landing(&mut hub.admin, &back).await, NOT_HERE, "it is used up");

    // One that took too long.
    let back = hub.provider.consent(&start(hub.admin.post(TEST, json!({})).await));
    hub.exec("UPDATE sso_state SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-11 minutes')");
    assert_eq!(landing(&mut hub.admin, &back).await, NOT_HERE);

    // One to a provider that was changed since.
    let back = hub.provider.consent(&start(hub.admin.post(TEST, json!({})).await));
    hub.admin.put(SSO, json!({ "issuer": hub.provider.url, "clientId": "another", "clientSecret": CLIENT_SECRET })).await;
    assert_eq!(landing(&mut hub.admin, &back).await, NOT_HERE);
    let entered = hub.entered();
    hub.admin.put(SSO, entered).await;

    // The session moved to another organization, whose provider this is not.
    hub.olga().await;
    join_org(&hub.app, 2, 1);
    hub.exec("UPDATE org_member SET role = 'owner' WHERE org_id = 2 AND user_id = 1");
    let back = hub.provider.consent(&start(again.post(TEST, json!({})).await));
    act_in(&hub.app, 1, 2);
    let trades = hub.provider.asked("/token");
    assert_eq!(landing(&mut again, &back).await, "/settings/sso?error=organization");
    assert_eq!(hub.provider.asked("/token"), trades, "its code is not traded");

    // Its owner is none any more.
    let back = hub.provider.consent(&start(mia.post(TEST, json!({})).await));
    hub.exec(&format!("UPDATE org_member SET role = 'member' WHERE user_id = {mia_id}"));
    assert_eq!(landing(&mut mia, &back).await, "/settings/sso?error=failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_are_kept_and_asked_for_again_once_a_minute() {
    let mut hub = Hub::start().await;
    hub.trip().await;
    hub.trip().await;
    assert_eq!(hub.provider.asked("/keys"), 1, "kept from the first trip");

    // The provider signs with a new key.
    hub.provider.state().keys = vec![rsa_jwk("rsa-2")];
    hub.provider.state().kid = Some("rsa-2");
    assert_eq!(hub.trip().await, "/settings/sso?sso=tested");
    assert_eq!(hub.provider.asked("/keys"), 2);
    // With one key there is no doubt which one a token without a name is signed with.
    hub.provider.state().kid = None;
    assert_eq!(hub.trip().await, "/settings/sso?sso=tested");

    // A key it does not publish, twice within the minute, is asked for no more.
    hub.provider.state().kid = Some("rsa-3");
    assert!(hub.problem().await.starts_with("The ID token is signed with a key the identity provider does not publish"));
    assert_eq!(hub.provider.asked("/keys"), 2);

    // Keys that are of no use here: for encryption, for another algorithm, of another kind, no key at all.
    let mut hub = Hub::start().await;
    let with = |name: &str, value: &str| {
        let mut key = rsa_jwk("rsa-1");
        key[name] = json!(value);
        key
    };
    hub.provider.state().keys = vec![with("use", "enc"), with("alg", "RS512"), json!({ "kty": "oct", "kid": "rsa-1", "k": "c2VjcmV0" }), json!("no key")];
    assert!(hub.problem().await.starts_with("The ID token is signed with a key the identity provider does not publish"));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_provider_does_wrong_is_said_in_words() {
    let mut hub = Hub::start().await;
    let settings = "/.well-known/openid-configuration";
    let nothing = "There is no OpenID Connect provider at this issuer";
    let unreachable = "The identity provider cannot be reached";
    // More than one answer may be, though nothing else is wrong with it.
    let padding = "x".repeat(300 * 1024);

    // Its settings are read before the browser goes there, so the page says at once what is wrong.
    for (metadata, words) in [
        (json!({ "issuer": format!("{}/", hub.provider.url) }), "The identity provider goes by another issuer"),
        (json!({ "issuer": "https://login.example" }), "The identity provider goes by another issuer"),
        (json!({ "issuer": null }), nothing),
        (json!({ "token_endpoint": null }), nothing),
        (json!({ "padding": padding }), nothing),
        (json!({ "authorization_endpoint": "javascript:alert(1)" }), nothing),
        (json!({ "authorization_endpoint": "http://login.example/authorize" }), nothing),
        (json!({ "id_token_signing_alg_values_supported": ["HS256", "PS256"] }), "The identity provider signs its ID tokens in a way TeamHub does not accept"),
    ] {
        hub.provider.state().metadata = metadata.clone();
        refused(&mut hub.admin, Method::POST, TEST, json!({}), StatusCode::CONFLICT, words).await;
    }

    hub.provider.state().metadata = json!({});

    for (status, body, words) in [
        (StatusCode::NOT_FOUND, "{}", nothing),
        (StatusCode::OK, "<html>Sign in</html>", nothing),
        // Followed, it would lead anywhere.
        (StatusCode::FOUND, "{}", nothing),
        (StatusCode::BAD_GATEWAY, "{}", unreachable),
    ] {
        hub.provider.state().instead.insert(settings, (status, body.to_string(), "/keys"));
        refused(&mut hub.admin, Method::POST, TEST, json!({}), StatusCode::CONFLICT, words).await;
    }

    hub.provider.state().instead.clear();
    assert_eq!(hub.provider.asked("/keys"), 0, "no redirect was followed");
    assert_eq!(hub.count("SELECT count(*) FROM sso_state"), 0, "no trip began");

    // What comes back with the browser instead of a code.
    let mut hub = Hub::start().await;

    for (answer, words) in [
        ("error=access_denied&error_description=sso-description-4711", "The identity provider did not let you in"),
        ("error=unauthorized_client", "The identity provider refused the request"),
        ("code=", "The identity provider refused the request"),
        ("code=x&iss=https%3A%2F%2Flogin.example", "The ID token was not issued by this provider"),
    ] {
        let url = hub.admin.post(TEST, json!({})).await["url"].as_str().unwrap().to_string();
        let state = common::oidc::parameters(&url)["state"].clone();
        assert_eq!(landing(&mut hub.admin, &format!("/api/sso/callback?{answer}&state={state}")).await, "/settings/sso?sso=problem");
        let problem = hub.admin.get(SSO).await["problem"].as_str().unwrap().to_string();
        assert!(problem.starts_with(words), "{answer}: {problem}");
    }

    assert_eq!(hub.provider.asked("/token"), 0);
    // A provider that says it always tells whose answer it is has to.
    hub.provider.state().metadata = json!({ "authorization_response_iss_parameter_supported": true });
    assert!(hub.problem().await.starts_with("The ID token was not issued by this provider"));
    hub.provider.state().metadata = json!({});

    // What it answers for the code.
    for (status, body, words) in [
        (StatusCode::BAD_REQUEST, r#"{"error":"invalid_grant"}"#, "The identity provider let you in, but gave no ID token for it"),
        (StatusCode::OK, r#"{"access_token":"x"}"#, "The identity provider let you in, but gave no ID token for it"),
        (StatusCode::BAD_REQUEST, r#"{"error":"unauthorized_client"}"#, "The identity provider does not accept the client ID or the client secret"),
        (StatusCode::BAD_REQUEST, r#"{"error":"invalid_request"}"#, "The identity provider refused the request"),
        (StatusCode::OK, r#"{"id_token":"no.token"}"#, "The identity provider signs its ID tokens in a way TeamHub does not accept"),
        (StatusCode::FOUND, "", unreachable),
        (StatusCode::INTERNAL_SERVER_ERROR, "", unreachable),
    ] {
        hub.provider.state().instead.insert("/token", (status, body.to_string(), "/keys"));
        let problem = hub.problem().await;
        assert!(problem.starts_with(words), "{status} {body}: {problem}");
    }

    hub.provider.state().instead.clear();
    let keys = hub.provider.state().keys.clone();
    hub.provider.state().instead.insert("/keys", (StatusCode::OK, json!({ "keys": keys, "padding": padding }).to_string(), "/"));
    assert!(hub.problem().await.starts_with("The ID token is signed with a key the identity provider does not publish"));
    hub.provider.state().instead.clear();
    hub.admin.put(SSO, json!({ "issuer": hub.provider.url, "clientId": CLIENT_ID, "clientSecret": "an old one" })).await;
    assert!(hub.problem().await.starts_with("The identity provider does not accept the client ID or the client secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_address_of_a_provider_leads_into_the_servers_network() {
    // Entered: refused before anything is asked or kept.
    let mut hub = Hub::bare(Outbound::strict().with_lookup(|_, port| Ok(vec![([10, 0, 0, 5], port).into()]))).await;

    for issuer in ["https://169.254.169.254", "https://[::1]:8443", "https://login.corp.example", &hub.provider.url.clone()] {
        let entered = json!({ "issuer": issuer, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET });
        refused(&mut hub.admin, Method::PUT, SSO, entered, StatusCode::BAD_REQUEST, INTERNAL_ADDRESS).await;
    }

    assert_eq!(hub.count("SELECT count(*) FROM org_sso"), 0);

    // Named by the provider itself, of whose addresses only the stand-in's own is allowed.
    let mut hub = Hub::bare(Outbound::for_tests().with_lookup(|_, port| Ok(vec![([10, 0, 0, 5], port).into()]))).await;
    let entered = hub.entered();
    hub.admin.put(SSO, entered).await;

    for named in ["token_endpoint", "jwks_uri"] {
        for address in ["https://169.254.169.254/x", "https://inside.example/x"] {
            hub.provider.state().metadata = json!({ named: address });
            assert_eq!(hub.problem().await, INTERNAL_ADDRESS, "{named} {address}");
        }
    }

    // Plain HTTP is for this machine alone.
    hub.provider.state().metadata = json!({ "token_endpoint": "http://login.example/token" });
    assert!(hub.problem().await.starts_with("There is no OpenID Connect provider at this issuer"));
    // An address that led elsewhere when it was entered.
    hub.exec("UPDATE org_sso SET issuer = 'https://moved.example'");
    refused(&mut hub.admin, Method::POST, TEST, json!({}), StatusCode::CONFLICT, INTERNAL_ADDRESS).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issuer_is_one_companys_and_the_secret_goes_to_it_alone() {
    let mut hub = Hub::start().await;
    let own = "https://login.microsoftonline.com/8b2f1a52-0000-4c5b-b112-36a304b66dad/v2.0";

    for (issuer, words) in [
        ("", "Enter the issuer"),
        ("login.example", "Enter the issuer"),
        ("http://login.example", "Enter the issuer"),
        ("https://ada:pass@login.example", "Enter the issuer"),
        ("https://login.example?tenant=x", "Enter the issuer"),
        ("https://login.example#x", "Enter the issuer"),
        ("https://login.example/a b", "Enter the issuer"),
        ("https://login.microsoftonline.com/common/v2.0", "This Microsoft address"),
        ("https://login.microsoftonline.com/Organizations/v2.0", "This Microsoft address"),
        ("https://login.microsoftonline.us/consumers/v2.0", "This Microsoft address"),
        ("https://login.microsoftonline.com/9188040D-6c67-4c5b-b112-36a304b66dad/v2.0", "This Microsoft address"),
        ("https://sts.windows.net/9188040d-6c67-4c5b-b112-36a304b66dad/", "This Microsoft address"),
        // Another provider without a secret of its own: the stored one would be sent there.
        (own, "Enter the client secret as well"),
    ] {
        let entered = json!({ "issuer": issuer, "clientId": CLIENT_ID, "clientSecret": if issuer == own { "" } else { "new" } });
        refused(&mut hub.admin, Method::PUT, SSO, entered, StatusCode::BAD_REQUEST, words).await;
    }

    refused(&mut hub.admin, Method::PUT, SSO, json!({ "issuer": own, "clientId": " ", "clientSecret": "new" }), StatusCode::BAD_REQUEST, "Enter the client ID").await;

    // The same again changes nothing, not even that it was tested; another client id has to be tested anew.
    hub.trip().await;
    let tested = hub.admin.get(SSO).await;
    let url = hub.provider.url.clone();
    assert_eq!(hub.admin.put(SSO, json!({ "issuer": url, "clientId": CLIENT_ID })).await, tested);
    let changed = hub.admin.put(SSO, json!({ "issuer": url, "clientId": "another" })).await;
    assert!(changed["testedAt"].is_null() && changed["clientSecretHint"] == tested["clientSecretHint"], "{changed}");
    assert!(hub.admin.put(SSO, json!({ "issuer": own, "clientId": "another", "clientSecret": "new" })).await["issuer"] == own);
}

/// What the owner lets the provider do holds for the provider they tested, and for no other.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_switches_it_on_once_it_was_tested() {
    let mut hub = Hub::bare(Outbound::for_tests()).await;
    let on = json!({ "enabled": true });
    refused(&mut hub.admin, Method::PATCH, SSO, on.clone(), StatusCode::CONFLICT, "Enter the identity provider first").await;
    let entered = hub.entered();
    hub.admin.put(SSO, entered.clone()).await;
    let untested = "Test the sign-in first: people can use it once a test has gone through";
    refused(&mut hub.admin, Method::PATCH, SSO, on.clone(), StatusCode::CONFLICT, untested).await;
    // One that failed after one that went well tells that it does not work now.
    hub.trip().await;
    hub.provider.state().signed = Signed::Forged;
    hub.problem().await;
    refused(&mut hub.admin, Method::PATCH, SSO, on.clone(), StatusCode::CONFLICT, untested).await;
    hub.provider.state().signed = Signed::Rs256;
    hub.trip().await;
    let switches = |settings: &Value| [settings["enabled"].clone(), settings["jit"].clone()];
    assert_eq!(switches(&hub.admin.patch(SSO, json!({ "enabled": true, "jit": true })).await), [json!(true), json!(true)]);
    assert_eq!(switches(&hub.admin.patch(SSO, json!({ "jit": false })).await), [json!(true), json!(false)], "what is left out stays");
    hub.admin.patch(SSO, json!({ "jit": false })).await;
    hub.admin.patch(SSO, json!({ "jit": true })).await;

    // A new secret of the same application, and a test that fails later, leave them as they are.
    hub.admin.put(SSO, json!({ "issuer": hub.provider.url, "clientId": CLIENT_ID, "clientSecret": "renewed" })).await;
    hub.problem().await;
    assert_eq!(switches(&hub.admin.get(SSO).await), [json!(true), json!(true)]);
    // Another application or issuer has to be tested first; the trips of those on their way end.
    for changed in [json!({ "issuer": hub.provider.url, "clientId": "another" }), json!({ "issuer": format!("{}/", hub.provider.url), "clientId": CLIENT_ID, "clientSecret": "new" })] {
        hub.admin.put(SSO, entered.clone()).await;
        hub.trip().await;
        hub.admin.patch(SSO, json!({ "enabled": true, "jit": true })).await;
        hub.exec("INSERT INTO sso_sign_in (state_hash, browser_hash, org_id, nonce, verifier, created_at) VALUES ('s', 'b', 1, 'n', 'v', '2999-01-01')");
        assert_eq!(switches(&hub.admin.put(SSO, changed).await), [json!(false), json!(false)]);
        assert_eq!(hub.count("SELECT count(*) FROM sso_sign_in"), 0);
    }

    let details: String = hub
        .app
        .read(|connection| Ok(connection.query_row("SELECT group_concat(detail, char(10)) FROM (SELECT detail FROM org_audit WHERE kind = 'org.sso_changed' ORDER BY id LIMIT 4)", [], |row| row.get(0))?))
        .unwrap();
    let changes: Vec<&str> = details.lines().skip(1).collect();
    assert_eq!(changes[0], r#"{"changes":{"enabled":{"from":false,"to":true},"jit":{"from":false,"to":true}}}"#);
    assert_eq!(changes[1..], [r#"{"changes":{"jit":{"from":true,"to":false}}}"#, r#"{"changes":{"jit":{"from":false,"to":true}}}"#], "a change that changes nothing is not logged");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_with_a_password_in_a_browser_changes_any_of_it() {
    let mut hub = Hub::start().await;
    hub.admin.post(DOMAINS, json!({ "domain": "acme.example" })).await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@one.example").await;
    let changes = |issuer: &str| {
        [
            (Method::PUT, SSO, json!({ "issuer": issuer, "clientId": "another", "clientSecret": "new" })),
            (Method::PATCH, SSO, json!({ "enabled": true, "jit": true })),
            (Method::DELETE, SSO, json!({})),
            (Method::POST, TEST, json!({})),
            (Method::POST, DOMAINS, json!({ "domain": "other.example" })),
            (Method::POST, VERIFY, json!({ "domain": "acme.example" })),
            (Method::DELETE, "/api/org/sso/domains/acme.example", json!({})),
        ]
    };
    let url = hub.provider.url.clone();

    for (method, path, body) in changes(&url) {
        refused(&mut mia, method, path, body, StatusCode::FORBIDDEN, "Only an owner of the organization can do that").await;
    }

    assert_eq!(mia.refused(Method::GET, SSO, None).await, StatusCode::FORBIDDEN);
    assert_eq!(Client::new(hub.router.clone()).refused(Method::GET, SSO, None).await, StatusCode::UNAUTHORIZED);

    // An owner's API token, and an owner whom the provider itself let in: it must not loosen its own limits.
    hub.exec(&format!("UPDATE org_member SET role = 'owner' WHERE user_id = {mia_id}"));
    let mut script = Client::new(hub.router.clone());
    script.bearer = mia.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().map(String::from);
    let mut inside = let_in(&hub.app, &hub.router, 1, mia_id).await;
    let words = "Single sign-on is set up in the browser by an owner who signed in with a password";

    for (method, path, body) in changes(&url) {
        refused(&mut script, method.clone(), path, body.clone(), StatusCode::FORBIDDEN, words).await;
        refused(&mut inside, method, path, body, StatusCode::FORBIDDEN, words).await;
    }

    // Neither does either of them finish a trip.
    let url = mia.post(TEST, json!({})).await["url"].as_str().unwrap().to_string();
    let back = hub.provider.consent(&url);
    assert_eq!(landing(&mut script, &back).await, "/settings/sso?error=signed-out");
    assert_eq!(landing(&mut inside, &back).await, "/settings/sso?error=failed");
    assert_eq!(hub.provider.asked("/token"), 0);

    // They see it, as an owner does, and it is as it was; with her password she changes it.
    assert_eq!(inside.get(SSO).await, hub.admin.get(SSO).await);
    assert_eq!(landing(&mut mia, &back).await, "/settings/sso?sso=tested");

    // Another organization's owner has a provider of their own, or none.
    let mut olga = hub.olga().await;
    assert!(olga.get(SSO).await["issuer"].is_null());
    assert_eq!(olga.refused(Method::DELETE, "/api/org/sso/domains/acme.example", None).await, StatusCode::NOT_FOUND);
    olga.delete(SSO).await;
    assert!(hub.admin.get(SSO).await["issuer"].is_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_provider_let_in_ends_with_it() {
    let mut hub = Hub::start().await;
    let (mut mia, mia_id) = hub.admin.member("Mia Member", "mia@one.example").await;
    let (_, ida_id) = hub.admin.member("Ida Identity", "ida@acme.example").await;
    let mut olga = hub.olga().await;
    join_org(&hub.app, 2, mia_id);
    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let own = mia.post("/api/me/tokens", json!({ "name": "her own" })).await["token"].as_str().unwrap().to_string();
    let url = hub.provider.url.clone();

    for how in ["another issuer", "removed"] {
        identify(&hub.app, 1, mia_id);
        only_identified(&hub.app, 1, ida_id);
        let mut inside = let_in(&hub.app, &hub.router, 1, mia_id).await;
        let made = inside.post("/api/me/tokens", json!({ "name": "made inside" })).await["token"].as_str().unwrap().to_string();
        hub.exec(&format!(
            "INSERT INTO oauth_client (id, name, redirect_uris, created_at) VALUES ('client', 'App', '[]', '2026-01-01') ON CONFLICT DO NOTHING;
             INSERT INTO oauth_grant (client_id, user_id, org_id, scope, resource, access_hash, access_expires_at, refresh_hash, refresh_expires_at, created_at, confined)
                 VALUES ('client', {mia_id}, 1, '', 'r', 'inside', '2999-01-01', 'inside', '2999-01-01', '2026-01-01', 1), ('client', {mia_id}, 1, '', 'r', 'own', '2999-01-01', 'own', '2999-01-01', '2026-01-01', 0);
             INSERT INTO desktop_pairing (id, code, secret_hash, name, user_id, org_id, created_at, expires_at, confined)
                 VALUES ('inside', 'INSIDE', 'x', 'Laptop', {mia_id}, 1, '2026-01-01', '2999-01-01', 1), ('own', 'OWN', 'x', 'Laptop', {mia_id}, 1, '2026-01-01', '2999-01-01', 0);
             INSERT INTO runner_credential (org_id, user_id, name, runner_id, token_hash, hint, confined, created_at)
                 VALUES (1, {mia_id}, 'Cloud', 'inside', 'inside', '', 1, '2026-01-01'), (1, {mia_id}, 'Cloud', 'own', 'own', '', 0, '2026-01-01');
             INSERT INTO scheduled_task (project_id, kind, name, slot, run_as, created_at, confined)
                 SELECT p.id, 'agents.prompt', o.name || c.value, 'morning', {mia_id}, '2026-01-01', c.value
                 FROM project p JOIN organization o ON o.id = p.org_id, json_each('[0, 1]') c;"
        ));

        // Another client or secret at the same provider ends nothing.
        hub.admin.put(SSO, json!({ "issuer": url, "clientId": format!("before {how}"), "clientSecret": "new" })).await;
        inside.get("/api/me/orgs").await;

        if how == "removed" {
            let left = hub.admin.delete(SSO).await;
            assert!(left["issuer"].is_null() && left["clientSecretHint"].is_null(), "{left}");
        } else {
            hub.admin.put(SSO, json!({ "issuer": format!("{url}/"), "clientId": CLIENT_ID, "clientSecret": "new" })).await;
        }

        assert_eq!(inside.refused(Method::GET, "/api/me/orgs", None).await, StatusCode::UNAUTHORIZED, "{how}");
        let mut script = Client::new(hub.router.clone());
        script.bearer = Some(made);
        assert_eq!(script.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED, "{how}");

        for (table, kept) in [("oauth_grant", 1), ("desktop_pairing", 1), ("runner_credential", 1), ("api_token", 1), ("user_identity", 0)] {
            assert_eq!(hub.count(&format!("SELECT count(*) FROM {table}")), kept, "{how}: {table}");
        }

        // A task saved in one is switched off, and another organization's is not this provider's.
        assert_eq!(hub.count("SELECT count(*) FROM scheduled_task"), 4);
        assert_eq!(hub.count("SELECT count(*) FROM scheduled_task t JOIN project p ON p.id = t.project_id WHERE t.enabled = 0 AND t.confined = 1 AND p.org_id = 1"), 1, "{how}");
        assert_eq!(hub.count("SELECT count(*) FROM scheduled_task WHERE enabled = 0"), 1, "{how}");

        // What Mia has by her password goes on. Ida's account, which had nothing else, is still hers: nobody
        // takes it with an invitation, and she sets a password by mail.
        script.bearer = Some(own.clone());
        script.get("/api/projects").await;
        mia.get("/api/me/orgs").await;
        assert_eq!(hub.count(&format!("SELECT count(*) FROM user WHERE id = {ida_id} AND password_hash = '!1'")), 1, "{how}");
        hub.exec("DELETE FROM oauth_grant; DELETE FROM desktop_pairing; DELETE FROM runner_credential; DELETE FROM scheduled_task");

        let entered = hub.entered();
        hub.admin.put(SSO, entered).await;
    }

    olga.get("/api/me/orgs").await;
    let log = hub.logged().await;
    let removed = log.iter().position(|entry| entry.starts_with("org.sso_removed")).expect("the removal is logged");
    assert_eq!(log[removed + 1], "secret.removed sso.client_secret");
}

// ---- Domains ----

#[tokio::test(flavor = "multi_thread")]
async fn a_domain_is_proven_by_its_record_for_one_organization_at_a_time() {
    let mut hub = Hub::start().await;
    let mut olga = hub.olga().await;
    let missing = "The TXT record is not there yet";
    let record = |settings: &Value| settings["domains"][0]["record"].as_str().unwrap().to_string();

    let entered = hub.admin.post(DOMAINS, json!({ "domain": " ACME.example. " })).await;
    let ours = record(&entered);
    assert_eq!(entered["domains"], json!([{ "domain": "acme.example", "record": ours, "verifiedAt": null }]));
    assert_eq!(record(&hub.admin.post(DOMAINS, json!({ "domain": "acme.example" })).await), ours, "entered again it keeps its record");
    let theirs = record(&olga.post(DOMAINS, json!({ "domain": "acme.example" })).await);
    assert_ne!(ours, theirs);
    refused(&mut hub.admin, Method::POST, DOMAINS, json!({ "domain": "ada@acme.example" }), StatusCode::BAD_REQUEST, "Enter a domain").await;

    // No such name, another organization's record, and ours where it proves nothing: at an alias, or of another type.
    refused(&mut hub.admin, Method::POST, VERIFY, json!({ "domain": "acme.example" }), StatusCode::CONFLICT, missing).await;
    hub.provider.publish("acme.example", &theirs);
    hub.provider.state().records.get_mut("acme.example").unwrap().extend([
        json!({ "name": "alias.example.", "type": 16, "data": ours }),
        json!({ "name": "acme.example.", "type": 5, "data": ours }),
        json!({ "name": "acme.example.", "type": 16, "data": format!("{ours}x") }),
    ]);
    refused(&mut hub.admin, Method::POST, VERIFY, json!({ "domain": "acme.example" }), StatusCode::CONFLICT, missing).await;

    hub.provider.publish("acme.example", &ours);
    let proven = hub.admin.post(VERIFY, json!({ "domain": "Acme.example" })).await;
    assert!(proven["domains"][0]["verifiedAt"].is_string(), "{proven}");
    let asked = hub.provider.asked("/dns");
    assert_eq!(hub.provider.asked("dns acme.example"), asked);
    hub.admin.post(VERIFY, json!({ "domain": "acme.example" })).await;
    assert_eq!(hub.provider.asked("/dns"), asked, "a proven one is not asked for again");

    // The other organization has its record there too, and still has to wait until this one gives the domain up.
    let taken = "Another organization on this server has proven this domain";
    refused(&mut olga, Method::POST, VERIFY, json!({ "domain": "acme.example" }), StatusCode::CONFLICT, taken).await;
    assert!(olga.get(SSO).await["domains"][0]["verifiedAt"].is_null());
    assert_eq!(hub.admin.delete("/api/org/sso/domains/acme.example").await["domains"], json!([]));
    assert!(olga.post(VERIFY, json!({ "domain": "acme.example" })).await["domains"][0]["verifiedAt"].is_string());

    // Entered again it needs a new record.
    let again = record(&hub.admin.post(DOMAINS, json!({ "domain": "acme.example" })).await);
    assert_ne!(again, ours);
    refused(&mut hub.admin, Method::POST, VERIFY, json!({ "domain": "acme.example" }), StatusCode::CONFLICT, missing).await;
    assert_eq!(hub.admin.refused(Method::POST, VERIFY, Some(json!({ "domain": "never.example" }))).await, StatusCode::NOT_FOUND);
    // One that was not proven goes without a word in the log.
    hub.admin.delete("/api/org/sso/domains/acme.example").await;
    let log: Vec<String> = hub.logged().await.into_iter().filter(|entry| entry.starts_with("org.domain")).collect();
    assert_eq!(log, ["org.domain_proven acme.example", "org.domain_removed acme.example"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resolver_that_fails_proves_nothing_and_the_administrator_may_vouch() {
    let mut hub = Hub::start().await;
    let mut olga = hub.olga().await;

    for client in [&mut hub.admin, &mut olga] {
        client.post(DOMAINS, json!({ "domain": "acme.example" })).await;
    }

    for (status, body) in [(StatusCode::BAD_GATEWAY, ""), (StatusCode::OK, r#"{"Status":2}"#), (StatusCode::FOUND, ""), (StatusCode::OK, "no json")] {
        hub.provider.state().instead.insert("/dns", (status, body.to_string(), "/keys"));
        refused(&mut hub.admin, Method::POST, VERIFY, json!({ "domain": "acme.example" }), StatusCode::BAD_GATEWAY, "The DNS resolver of this server does not answer").await;
    }

    assert_eq!(hub.provider.asked("/keys"), 0);
    let asked = hub.provider.asked("/dns");
    let vouched = json!({ "domain": "acme.example", "vouch": true });
    refused(&mut olga, Method::POST, VERIFY, vouched.clone(), StatusCode::FORBIDDEN, "Only the administrator of this instance can do that").await;
    assert!(hub.admin.post(VERIFY, vouched).await["domains"][0]["verifiedAt"].is_string());
    assert_eq!(hub.provider.asked("/dns"), asked, "nobody is asked");
    let detail: String = hub.app.read(|connection| Ok(connection.query_row("SELECT detail FROM org_audit WHERE kind = 'org.domain_proven'", [], |row| row.get(0))?)).unwrap();
    assert_eq!(detail, r#"{"vouched":true}"#);

    // One organization enters only so many, and has the resolver asked only so often.
    for number in 1..20 {
        hub.admin.post(DOMAINS, json!({ "domain": format!("d{number}.example") })).await;
    }

    refused(&mut hub.admin, Method::POST, DOMAINS, json!({ "domain": "d20.example" }), StatusCode::BAD_REQUEST, "An organization enters at most 20 domains").await;
    hub.provider.state().instead.clear();

    for _ in 4..20 {
        assert_eq!(hub.admin.refused(Method::POST, VERIFY, Some(json!({ "domain": "d1.example" }))).await, StatusCode::CONFLICT);
    }

    refused(&mut hub.admin, Method::POST, VERIFY, json!({ "domain": "d1.example" }), StatusCode::TOO_MANY_REQUESTS, "Too many attempts").await;
}

// ---- On and off ----

#[tokio::test(flavor = "multi_thread")]
async fn the_interface_learns_that_it_is_on_once_somebody_is_signed_in() {
    let mut hub = Hub::start().await;
    let (mut mia, _) = hub.admin.member("Mia Member", "mia@one.example").await;

    assert_eq!(hub.admin.get("/api/bootstrap").await["sso"], true);
    // Not an owner, she may still come back from a test she started in another organization.
    assert_eq!(mia.get("/api/bootstrap").await["sso"], true);
    let nobody = Client::new(hub.router.clone()).get("/api/bootstrap").await;
    assert!(nobody.get("sso").is_none(), "no organization lets its people in this way yet: {nobody}");
}

#[tokio::test(flavor = "multi_thread")]
async fn while_it_is_off_there_is_nothing_of_it() {
    let mut hub = Hub::start().await;
    hub.trip().await;
    hub.admin.post(DOMAINS, json!({ "domain": "acme.example" })).await;
    let (mia, mia_id) = hub.admin.member("Mia Member", "mia@one.example").await;
    let mut inside = let_in(&hub.app, &hub.router, 1, mia_id).await;
    let made = inside.post("/api/me/tokens", json!({ "name": "made inside" })).await["token"].as_str().unwrap().to_string();
    hub.admin.patch(&format!("/api/users/{mia_id}"), json!({ "orgRole": "owner" })).await;
    let runners = inside.post("/api/runner-credentials", json!({ "name": "Cloud" })).await["token"].as_str().unwrap().to_string();
    let mut runner = Client { bearer: Some(runners), ..Client::new(hub.router.clone()) };
    runner.get("/api/runner").await;
    hub.exec(&format!(
        "INSERT INTO oauth_client (id, name, redirect_uris, created_at) VALUES ('client', 'App', '[]', '2026-01-01');
         INSERT INTO oauth_grant (client_id, user_id, org_id, scope, resource, access_hash, access_expires_at, refresh_hash, refresh_expires_at, created_at, confined)
             VALUES ('client', {mia_id}, 1, '', 'https://hub.example/mcp', '{}', '2999-01-01', 'r', '2999-01-01', '2026-01-01', 1)",
        digest("oauth-inside"),
    ));
    let app_lets_in = |app: &App| hub_app::services::oauth::user_for_access_token(app, "oauth-inside", "https://hub.example/mcp").unwrap().is_some();
    assert!(app_lets_in(&hub.app));
    let with = hub.admin.get("/api/bootstrap").await;
    let back = hub.provider.consent(hub.admin.post(TEST, json!({})).await["url"].as_str().unwrap());
    let asked = hub.provider.state().asked.len();

    // The same instance started again without `TEAM_HUB_SSO`: what was saved while it was on is still there.
    let app = App::new(Config { sso: false, ..hub.app.config.clone() }, modules()).unwrap();
    let router = build_router(app.clone());
    let mut admin = Client { router: router.clone(), cookie: hub.admin.cookie.clone(), csrf: hub.admin.csrf.clone(), ..Client::new(router.clone()) };

    for (method, path) in [
        (Method::GET, SSO),
        (Method::PUT, SSO),
        (Method::DELETE, SSO),
        (Method::POST, TEST),
        (Method::GET, back.as_str()),
        (Method::POST, DOMAINS),
        (Method::POST, VERIFY),
        (Method::DELETE, "/api/org/sso/domains/acme.example"),
    ] {
        let sent = json!({ "domain": "acme.example", "issuer": hub.provider.url, "clientId": CLIENT_ID });
        assert_eq!(admin.refused(method.clone(), path, Some(sent)).await, StatusCode::NOT_FOUND, "{method} {path}");
    }

    // Not a word about it in what every page starts with, which is otherwise what it was.
    let without = admin.get("/api/bootstrap").await;
    let mut other = with.clone();
    assert_eq!(other.as_object_mut().unwrap().remove("sso"), Some(json!(true)));
    assert_eq!(without, other);
    let nobody = Client::new(router.clone()).get("/api/bootstrap").await;
    assert!(!format!("{without}{nobody}").to_lowercase().contains("sso"), "{without}");
    assert_eq!(hub.provider.state().asked.len(), asked, "neither the provider nor the resolver was asked");

    // What the provider let in is refused; the same person's password lets them in.
    inside.router = router.clone();
    assert_eq!(inside.refused(Method::GET, "/api/me/orgs", None).await, StatusCode::UNAUTHORIZED);
    assert!(inside.get("/api/bootstrap").await["user"].is_null());
    let mut script = Client::new(router.clone());
    script.bearer = Some(made);
    assert_eq!(script.refused(Method::GET, "/api/projects", None).await, StatusCode::UNAUTHORIZED);
    assert!(!app_lets_in(&app));
    runner.router = router.clone();
    assert_eq!(runner.refused(Method::GET, "/api/runner", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(admin.get("/api/runner-credentials").await[0]["works"], false);
    let mut mia = Client { router, ..mia };
    mia.get("/api/me/orgs").await;

    // On again, it goes on.
    inside.router = hub.router.clone();
    inside.get("/api/me/orgs").await;
}
