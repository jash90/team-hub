//! Connecting an app such as ChatGPT to the MCP endpoint through OAuth 2.1 (TEAM-83,
//! `docs/oauth.md`): discovery, registration, the person's yes, the tokens, and what refuses them.

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use common::identity::let_in;
use common::{join_org, other_org, test_app, test_app_with, Client};
use http_body_util::BodyExt;
use hub_app::{App, Config};
use hub_server::{build_router, modules};
use serde_json::{json, Value};
use tower::ServiceExt;

const MCP: &str = "/api/m/agents/mcp";
const RESOURCE: &str = "http://localhost/api/m/agents/mcp";
const REDIRECT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
/// The example of RFC 7636, appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// A request as an app sends it: the status, the headers and the body of the answer.
async fn raw(router: &Router, method: Method, path: &str, headers: &[(&str, &str)], body: &str) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder().method(method).uri(path);

    for (name, value) in headers {
        request = request.header(*name, *value);
    }

    let response = router.clone().oneshot(request.body(Body::from(body.to_string())).expect("a valid request")).await.expect("the router answers");
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = response.into_body().collect().await.expect("a readable body").to_bytes();

    (status, headers, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
}

async fn form(router: &Router, path: &str, body: &str, basic: Option<&str>) -> (StatusCode, Value) {
    let mut headers = vec![("content-type", "application/x-www-form-urlencoded")];
    let authorization = basic.map(|credentials| format!("Basic {credentials}"));

    if let Some(authorization) = &authorization {
        headers.push(("authorization", authorization.as_str()));
    }

    let (status, _, value) = raw(router, Method::POST, path, &headers, body).await;

    (status, value)
}

fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                out.push(u8::from_str_radix(&text[index + 1..index + 3], 16).expect("a percent escape"));
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }

    String::from_utf8(out).expect("text")
}

/// The value of `name` in the query of `url`.
fn param(url: &str, name: &str) -> Option<String> {
    url.split_once('?')?.1.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, _)| *key == name).map(|(_, value)| decoded(value))
}

fn mcp_call(method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string()
}

async fn mcp_with(router: &Router, token: &str, method: &str, params: Value) -> (StatusCode, HeaderMap, Value) {
    let authorization = format!("Bearer {token}");

    raw(router, Method::POST, MCP, &[("content-type", "application/json"), ("authorization", authorization.as_str())], &mcp_call(method, params)).await
}

async fn scene() -> (App, Router, Client) {
    scene_in(test_app(modules())).await
}

async fn scene_in(app: App) -> (App, Router, Client) {
    let router = build_router(app.clone());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.post("/api/projects", json!({ "key": "WEB", "name": "Web shop" })).await;
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Checkout fails" })).await;

    (app, router, admin)
}

/// Registers an app as ChatGPT does: public, with PKCE, its answers going to chatgpt.com.
async fn register(router: &Router, method: &str) -> Value {
    let body = json!({ "client_name": "ChatGPT", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": method, "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"] });
    let (status, _, registered) = raw(router, Method::POST, "/oauth/register", &[("content-type", "application/json")], &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");

    registered
}

fn authorize_path(client_id: &str, extra: &str) -> String {
    format!(
        "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={}&state=xyz&code_challenge={CHALLENGE}&code_challenge_method=S256&scope=mcp%20offline_access{extra}",
        "https%3A%2F%2Fchatgpt.com%2Fconnector_platform_oauth_redirect"
    )
}

/// The app sends the person to authorize, and the person says yes: the code the app gets back.
async fn code_for(router: &Router, person: &mut Client, client_id: &str) -> String {
    let (status, location) = Client::new(router.clone()).visit(&authorize_path(client_id, &format!("&resource={}", "http%3A%2F%2Flocalhost%2Fapi%2Fm%2Fagents%2Fmcp"))).await;
    assert_eq!(status, StatusCode::FOUND);
    let location = location.expect("sent on");
    assert!(location.starts_with("/connect/app?request="), "{location}");
    let request = param(&location, "request").unwrap();

    let consent = person.get(&format!("/api/oauth/requests/{request}")).await;
    assert_eq!((consent["clientName"].as_str(), consent["redirectHost"].as_str()), (Some("ChatGPT"), Some("chatgpt.com")), "{consent}");

    let answer = person.post(&format!("/api/oauth/requests/{request}/approve"), json!({})).await;
    let back = answer["redirect"].as_str().expect("where the browser goes").to_string();
    assert!(back.starts_with(REDIRECT), "{back}");
    assert_eq!(param(&back, "state").as_deref(), Some("xyz"));
    assert_eq!(param(&back, "iss").as_deref(), Some("http://localhost"), "RFC 9207: the issuer comes back with the code");

    param(&back, "code").expect("a code")
}

async fn exchange(router: &Router, client_id: &str, code: &str, verifier: &str) -> (StatusCode, Value) {
    let body = format!("grant_type=authorization_code&code={code}&redirect_uri={}&code_verifier={verifier}&client_id={client_id}&resource={}", "https%3A%2F%2Fchatgpt.com%2Fconnector_platform_oauth_redirect", "http%3A%2F%2Flocalhost%2Fapi%2Fm%2Fagents%2Fmcp");

    form(router, "/oauth/token", &body, None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_finds_how_to_connect_from_the_refusal() {
    let (_app, router, _admin) = scene().await;

    let (status, headers, _) = raw(&router, Method::POST, MCP, &[("content-type", "application/json")], &mcp_call("initialize", json!({}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers.get(header::WWW_AUTHENTICATE).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    assert_eq!(challenge, "Bearer resource_metadata=\"http://localhost/.well-known/oauth-protected-resource/api/m/agents/mcp\"");

    for path in ["/.well-known/oauth-protected-resource/api/m/agents/mcp", "/.well-known/oauth-protected-resource"] {
        let (status, _, resource) = raw(&router, Method::GET, path, &[], "").await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(resource["resource"], RESOURCE);
        assert_eq!(resource["authorization_servers"], json!(["http://localhost"]));
    }

    let (_, _, server) = raw(&router, Method::GET, "/.well-known/oauth-authorization-server", &[], "").await;
    assert_eq!(server["issuer"], "http://localhost");
    assert_eq!(server["authorization_endpoint"], "http://localhost/oauth/authorize");
    assert_eq!(server["token_endpoint"], "http://localhost/oauth/token");
    assert_eq!(server["registration_endpoint"], "http://localhost/oauth/register");
    assert_eq!(server["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(server["authorization_response_iss_parameter_supported"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_app_calls_the_tools_refreshes_and_is_disconnected() {
    let (_app, router, mut admin) = scene().await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let code = code_for(&router, &mut admin, &client_id).await;

    let (status, tokens) = exchange(&router, &client_id, &code, VERIFIER).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["token_type"], "Bearer");
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();

    let (status, _, initialized) = mcp_with(&router, &access, "initialize", json!({ "protocolVersion": "2025-11-25" })).await;
    assert_eq!(status, StatusCode::OK, "{initialized}");
    let (_, _, found) = mcp_with(&router, &access, "tools/call", json!({ "name": "search_issues", "arguments": { "query": "project = WEB" } })).await;
    assert_eq!(found["result"]["isError"], false, "{found}");
    assert!(found["result"]["content"][0]["text"].as_str().unwrap_or_default().contains("WEB-1"), "{found}");
    let (_, _, created) = mcp_with(&router, &access, "tools/call", json!({ "name": "create_issue", "arguments": { "projectKey": "WEB", "summary": "Made from ChatGPT" } })).await;
    assert_eq!(created["result"]["isError"], false, "{created}");

    // The token is for the MCP endpoint and nothing else.
    let mut rest = Client::new(router.clone());
    rest.bearer = Some(access.clone());
    assert_eq!(rest.refused(Method::GET, "/api/issues/WEB-1", None).await, StatusCode::UNAUTHORIZED);

    // The code works once.
    assert_eq!(exchange(&router, &client_id, &code, VERIFIER).await.1["error"], "invalid_grant");

    let apps = admin.get("/api/me/apps").await;
    assert_eq!(apps.as_array().map(Vec::len), Some(1), "{apps}");
    assert_eq!(apps[0]["name"], "ChatGPT");

    let (status, renewed) = form(&router, "/oauth/token", &format!("grant_type=refresh_token&refresh_token={refresh}&client_id={client_id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let access_2 = renewed["access_token"].as_str().unwrap().to_string();
    assert_ne!(access_2, access);
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED, "the old access token went with the refresh");
    assert_eq!(mcp_with(&router, &access_2, "ping", json!({})).await.0, StatusCode::OK);
    let (_, reused) = form(&router, "/oauth/token", &format!("grant_type=refresh_token&refresh_token={refresh}&client_id={client_id}"), None).await;
    assert_eq!(reused["error"], "invalid_grant", "a refresh token works once");

    admin.delete(&format!("/api/me/apps/{}", apps[0]["id"])).await;
    let (status, headers, _) = mcp_with(&router, &access_2, "ping", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get(header::WWW_AUTHENTICATE).and_then(|value| value.to_str().ok()).unwrap_or_default().contains("error=\"invalid_token\""));
    assert_eq!(admin.get("/api/me/apps").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_does_not_match_gets_nothing() {
    let (app, router, mut admin) = scene().await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();

    // A verifier that is not the challenge's spends the code all the same.
    let code = code_for(&router, &mut admin, &client_id).await;
    assert_eq!(exchange(&router, &client_id, &code, &"a".repeat(43)).await.1["error"], "invalid_grant");
    assert_eq!(exchange(&router, &client_id, &code, VERIFIER).await.1["error"], "invalid_grant");

    // Another app cannot use the code.
    let other = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let code = code_for(&router, &mut admin, &client_id).await;
    assert_eq!(exchange(&router, &other, &code, VERIFIER).await.1["error"], "invalid_grant");

    // An address the app did not register is shown, never sent to.
    let foreign = format!(
        "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fevil.example%2Fcb&code_challenge={CHALLENGE}&code_challenge_method=S256"
    );
    assert_eq!(Client::new(router.clone()).visit(&foreign).await, (StatusCode::BAD_REQUEST, None));
    assert_eq!(Client::new(router.clone()).visit("/oauth/authorize?response_type=code&client_id=thc_nobody").await, (StatusCode::BAD_REQUEST, None));

    // Mistakes the app made go back to it.
    let path = authorize_path(&client_id, "");
    let (status, location) = Client::new(router.clone()).visit(&format!("{path}&resource=https%3A%2F%2Fother.example%2Fmcp")).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(param(location.as_deref().unwrap(), "error").as_deref(), Some("invalid_target"));

    // A scope this server does not know, as Claude.ai's `claudeai`, is left out rather than refused.
    let (_, location) = Client::new(router.clone()).visit(&path.replace("scope=mcp%20offline_access", "scope=claudeai%20mcp")).await;
    assert!(location.as_deref().unwrap_or_default().starts_with("/connect/app?request="), "{location:?}");

    let without_pkce = format!("/oauth/authorize?response_type=code&client_id={client_id}&state=s");
    let (_, location) = Client::new(router.clone()).visit(&without_pkce).await;
    assert_eq!(param(location.as_deref().unwrap(), "error").as_deref(), Some("invalid_request"));

    // An API token cannot say yes for its person.
    let (_, location) = Client::new(router.clone()).visit(&authorize_path(&client_id, "")).await;
    let request = param(location.as_deref().unwrap(), "request").unwrap();
    let token = admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut machine = Client::new(router.clone());
    machine.bearer = Some(token);
    assert_eq!(machine.refused(Method::POST, &format!("/api/oauth/requests/{request}/approve"), Some(json!({}))).await, StatusCode::FORBIDDEN);

    // Saying no sends the app an error and leaves nothing to answer.
    let declined = admin.post(&format!("/api/oauth/requests/{request}/decline"), json!({})).await;
    assert_eq!(param(declined["redirect"].as_str().unwrap(), "error").as_deref(), Some("access_denied"));
    assert_eq!(admin.refused(Method::POST, &format!("/api/oauth/requests/{request}/approve"), Some(json!({}))).await, StatusCode::GONE);

    // An expired access token acts no more.
    let code = code_for(&router, &mut admin, &client_id).await;
    let access = exchange(&router, &client_id, &code, VERIFIER).await.1["access_token"].as_str().unwrap().to_string();
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::OK);
    app.db.write(|tx| Ok(tx.execute("UPDATE oauth_grant SET access_expires_at = '2020-01-01T00:00:00.000Z'", [])?)).unwrap();
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_with_a_secret_must_send_it_and_can_revoke() {
    let (_app, router, mut admin) = scene().await;
    let registered = register(&router, "client_secret_basic").await;
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let secret = registered["client_secret"].as_str().expect("a secret for a confidential app").to_string();

    let code = code_for(&router, &mut admin, &client_id).await;
    let (status, refused) = exchange(&router, &client_id, &code, VERIFIER).await;
    assert_eq!((status, refused["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("invalid_client")));

    use base64::Engine;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{client_id}:{secret}"));
    let code = code_for(&router, &mut admin, &client_id).await;
    let body = format!("grant_type=authorization_code&code={code}&code_verifier={VERIFIER}");
    let (status, tokens) = form(&router, "/oauth/token", &body, Some(&basic)).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    let access = tokens["access_token"].as_str().unwrap().to_string();

    assert_eq!(form(&router, "/oauth/revoke", &format!("token={access}"), Some(&basic)).await.0, StatusCode::OK);
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(admin.get("/api/me/apps").await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_takes_only_safe_addresses() {
    let (_app, router, _admin) = scene().await;

    for uris in [json!([]), json!(["http://evil.example/cb"]), json!(["https://ok.example/cb#frag"])] {
        let body = json!({ "client_name": "X", "redirect_uris": uris, "token_endpoint_auth_method": "none" });
        let (status, _, answer) = raw(&router, Method::POST, "/oauth/register", &[("content-type", "application/json")], &body.to_string()).await;
        assert_eq!((status, answer["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_redirect_uri")), "{uris}");
    }

    let body = json!({ "redirect_uris": ["http://localhost:6274/oauth/callback"], "token_endpoint_auth_method": "none" });
    let (status, _, answer) = raw(&router, Method::POST, "/oauth/register", &[("content-type", "application/json")], &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(answer["client_name"], "localhost", "an app without a name is called after where its answers go");
    assert!(answer.get("client_secret").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_token_endpoint_checks_where_the_code_went_and_for_what() {
    let (_app, router, mut admin) = scene().await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();

    let code = code_for(&router, &mut admin, &client_id).await;
    let body = format!("grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fevil.example%2Fcb&code_verifier={VERIFIER}&client_id={client_id}");
    assert_eq!(form(&router, "/oauth/token", &body, None).await.1["error"], "invalid_grant", "another redirect_uri");

    let code = code_for(&router, &mut admin, &client_id).await;
    let body = format!("grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={client_id}&resource=https%3A%2F%2Fother.example%2Fmcp");
    assert_eq!(form(&router, "/oauth/token", &body, None).await.1["error"], "invalid_target", "another resource");

    assert_eq!(form(&router, "/oauth/token", &format!("grant_type=password&client_id={client_id}"), None).await.1["error"], "unsupported_grant_type");
    assert_eq!(form(&router, "/oauth/token", "grant_type=authorization_code&code=x&client_id=thc_nobody", None).await.1["error"], "invalid_client");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_stops_acting_for_a_person_suspended_or_taken_out() {
    let (app, router, mut admin) = scene().await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let (mut mia, mia_id) = admin.member("Mia Member", "mia@example.com").await;

    let code = code_for(&router, &mut mia, &client_id).await;
    let tokens = exchange(&router, &client_id, &code, VERIFIER).await.1;
    let access = tokens["access_token"].as_str().unwrap().to_string();
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::OK);

    // An app that was let in and has not collected its token yet, too.
    let waiting = code_for(&router, &mut mia, &client_id).await;
    admin.post("/api/admin/accounts/suspend", json!({ "email": "mia@example.com", "reason": "Spam" })).await;
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED, "suspended");
    assert_eq!(exchange(&router, &client_id, &waiting, VERIFIER).await.1["error"], "invalid_grant");
    let refresh = tokens["refresh_token"].as_str().unwrap();
    assert_eq!(form(&router, "/oauth/token", &format!("grant_type=refresh_token&refresh_token={refresh}&client_id={client_id}"), None).await.1["error"], "invalid_grant");
    admin.post(&format!("/api/admin/accounts/{mia_id}/restore"), json!({})).await;
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::OK, "restored, the grant is still there");

    admin.delete(&format!("/api/users/{mia_id}/membership")).await;
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED, "taken out of the organization");
    let left: i64 = app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM oauth_grant WHERE user_id = ?1", [mia_id], |row| row.get(0))?)).unwrap();
    assert_eq!(left, 0, "the grant went with the membership");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_connected_to_a_suspended_organization_reads_and_refreshes_and_writes_once_it_is_restored() {
    let (app, router, mut admin) = scene().await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let code = code_for(&router, &mut admin, &client_id).await;
    let tokens = exchange(&router, &client_id, &code, VERIFIER).await.1;
    let suspended_at = |value: &str| app.db.write(|tx| Ok(tx.execute(&format!("UPDATE organization SET suspended_at = {value} WHERE id = 1"), [])?)).unwrap();
    let create = || json!({ "name": "create_issue", "arguments": { "projectKey": "WEB", "summary": "Made from ChatGPT" } });
    suspended_at("'2026-12-22T10:00:00.000Z'");

    // It goes on reading, also with a token renewed meanwhile.
    let renewal = format!("grant_type=refresh_token&refresh_token={}&client_id={client_id}", tokens["refresh_token"].as_str().unwrap());
    let (status, renewed) = form(&router, "/oauth/token", &renewal, None).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let access = renewed["access_token"].as_str().unwrap().to_string();
    let (_, _, found) = mcp_with(&router, &access, "tools/call", json!({ "name": "search_issues", "arguments": { "query": "project = WEB" } })).await;
    assert_eq!(found["result"]["isError"], false, "{found}");
    let (_, _, refused) = mcp_with(&router, &access, "tools/call", create()).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("suspended this organization"), "{refused}");
    // No other app is let in.
    let (_, location) = Client::new(router.clone()).visit(&authorize_path(&client_id, "")).await;
    let request = param(&location.unwrap(), "request").unwrap();
    assert_eq!(admin.refused(Method::POST, &format!("/api/oauth/requests/{request}/approve"), Some(json!({}))).await, StatusCode::LOCKED);

    suspended_at("NULL");
    let (_, _, created) = mcp_with(&router, &access, "tools/call", create()).await;
    assert_eq!(created["result"]["isError"], false, "{created}");
}

/// An app connected in a session an organization's identity provider let in (TEAM-220,
/// `AuthUser::confined`) reaches what that session does, also once its tokens are renewed.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_connected_through_one_organization_stays_in_it() {
    let (app, router, mut admin) = scene_in(test_app_with(modules(), |config| Config { sso: true, ..config })).await;
    let (mut olga, _) = other_org(&app, &mut admin, "Olga Other", "olga@other.example").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Other things" })).await;
    let (mut mia, mia_id) = admin.member("Mia Member", "mia@one.example").await;
    join_org(&app, 2, mia_id);
    let mut inside = let_in(&app, &router, 2, mia_id).await;
    let client_id = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let confined = |table: &str| -> i64 {
        app.read(|connection| Ok(connection.query_row(&format!("SELECT coalesce(sum(confined), 0) FROM {table}"), [], |row| row.get(0))?)).unwrap()
    };

    // With her password in organization 1, and let into organization 2.
    let code = code_for(&router, &mut mia, &client_id).await;
    let of_first = exchange(&router, &client_id, &code, VERIFIER).await.1["access_token"].as_str().unwrap().to_string();
    assert_eq!((confined("oauth_request"), confined("oauth_grant")), (0, 0));
    let code = code_for(&router, &mut inside, &client_id).await;
    let (_, tokens) = exchange(&router, &client_id, &code, VERIFIER).await;
    assert_eq!(confined("oauth_grant"), 1);

    let renewal = |refresh: &Value| format!("grant_type=refresh_token&refresh_token={}&client_id={client_id}", refresh.as_str().unwrap());
    let (status, renewed) = form(&router, "/oauth/token", &renewal(&tokens["refresh_token"]), None).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_eq!(confined("oauth_grant"), 1, "renewed, it is what it was");
    let access = renewed["access_token"].as_str().unwrap().to_string();
    let (_, _, found) = mcp_with(&router, &access, "tools/call", json!({ "name": "list_projects", "arguments": {} })).await;
    assert!(found.to_string().contains("OTH") && !found.to_string().contains("WEB"), "{found}");

    // She disconnects there the apps of that organization alone.
    let other = mia.get("/api/me/apps").await[0]["id"].clone();
    let here = inside.get("/api/me/apps").await;
    assert!(here.as_array().unwrap().len() == 1 && here[0]["id"] != other, "{here}");
    assert_eq!(inside.refused(Method::DELETE, &format!("/api/me/apps/{other}"), None).await, StatusCode::NOT_FOUND);
    assert_eq!(mcp_with(&router, &of_first, "ping", json!({})).await.0, StatusCode::OK);

    // An app that waits for its first tokens, and the one connected, end once she runs the instance.
    let waiting = code_for(&router, &mut inside, &client_id).await;
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET role = 'admin' WHERE id = ?1", [mia_id])?)).unwrap();
    assert_eq!(mcp_with(&router, &access, "ping", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(exchange(&router, &client_id, &waiting, VERIFIER).await.1["error"], "invalid_grant");
    assert_eq!(form(&router, "/oauth/token", &renewal(&renewed["refresh_token"]), None).await.1["error"], "invalid_grant");
    assert_eq!(mcp_with(&router, &of_first, "ping", json!({})).await.0, StatusCode::OK, "one she connected with her password goes on");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_app_cannot_fill_the_waiting_requests_for_every_other() {
    let (_app, router, _admin) = scene().await;
    let greedy = register(&router, "none").await["client_id"].as_str().unwrap().to_string();
    let polite = register(&router, "none").await["client_id"].as_str().unwrap().to_string();

    for _ in 0..20 {
        let (_, location) = Client::new(router.clone()).visit(&authorize_path(&greedy, "")).await;
        assert!(location.unwrap_or_default().starts_with("/connect/app"));
    }

    let (_, location) = Client::new(router.clone()).visit(&authorize_path(&greedy, "")).await;
    assert_eq!(param(location.as_deref().unwrap(), "error").as_deref(), Some("temporarily_unavailable"));
    let (_, location) = Client::new(router.clone()).visit(&authorize_path(&polite, "")).await;
    assert!(location.unwrap_or_default().starts_with("/connect/app"), "another app still asks");
}

#[tokio::test(flavor = "multi_thread")]
async fn other_well_known_addresses_are_not_the_web_page() {
    let (_app, router, _admin) = scene().await;
    let (status, _, _) = raw(&router, Method::GET, "/.well-known/openid-configuration", &[], "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
