//! How often one caller may try what anybody can try without signing in: signing in, and asking
//! to connect a desktop app. The server stands behind a proxy that names the caller's address.

mod common;

use axum::http::StatusCode;
use common::{test_app, Client};
use hub_app::services::pairing::{MAX_OPEN, MAX_PER_ADDRESS};
use hub_app::App;
use hub_server::{build_router, modules};
use serde_json::json;

fn behind_proxy() -> App {
    let app = test_app(modules());
    let mut config = app.config.clone();
    config.client_ip_header = Some("x-real-ip".to_string());

    App::new(config, modules()).expect("the application starts")
}

async fn sign_in(router: &axum::Router, address: &str, email: &str, password: &str) -> StatusCode {
    let body = json!({ "email": email, "password": password }).to_string().into_bytes();

    Client::new(router.clone()).send_raw("/api/login", &[("x-real-ip", address.to_string())], body).await.0
}

async fn ask(router: &axum::Router, address: Option<&str>) -> StatusCode {
    let body = json!({ "name": "Desktop" }).to_string().into_bytes();
    let headers: Vec<(&str, String)> = address.map(|address| ("x-real-ip", address.to_string())).into_iter().collect();

    Client::new(router.clone()).send_raw("/api/desktop/pairings", &headers, body).await.0
}

#[tokio::test(flavor = "multi_thread")]
async fn guessing_a_password_from_one_address_does_not_lock_its_owner_out_elsewhere() {
    let router = build_router(behind_proxy());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.member("Anna Nowak", "anna@limits.dev").await;

    for _ in 0..10 {
        assert_eq!(sign_in(&router, "203.0.113.1", "anna@limits.dev", "a guess").await, StatusCode::UNAUTHORIZED);
    }

    assert_eq!(sign_in(&router, "203.0.113.1", "anna@limits.dev", "long enough").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        sign_in(&router, "203.0.113.1", " ANNA@limits.dev ", "a guess").await,
        StatusCode::TOO_MANY_REQUESTS,
        "spaces and capitals are the same account"
    );
    assert_eq!(sign_in(&router, "198.51.100.2", "anna@limits.dev", "long enough").await, StatusCode::OK, "from her own address she still comes in");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_address_cannot_try_password_after_password_on_every_account() {
    let router = build_router(behind_proxy());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.member("Bob Nowak", "bob@limits.dev").await;

    for number in 0..100 {
        assert_eq!(sign_in(&router, "203.0.113.7", &format!("person-{number}@limits.dev"), "summer2026").await, StatusCode::UNAUTHORIZED);
    }

    assert_eq!(sign_in(&router, "203.0.113.7", "bob@limits.dev", "long enough").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sign_in(&router, "203.0.113.8", "bob@limits.dev", "long enough").await, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_addresses_cannot_guess_at_one_account_without_end() {
    let router = build_router(behind_proxy());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.member("Carol Nowak", "carol@limits.dev").await;
    admin.member("Dan Nowak", "dan@limits.dev").await;

    for number in 0..50 {
        assert_eq!(sign_in(&router, &format!("192.0.2.{number}"), "carol@limits.dev", "a guess").await, StatusCode::UNAUTHORIZED);
    }

    assert_eq!(sign_in(&router, "198.51.100.9", "carol@limits.dev", "long enough").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sign_in(&router, "198.51.100.9", "dan@limits.dev", "long enough").await, StatusCode::OK, "other accounts are not touched");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_address_that_keeps_trying_does_not_use_up_the_account() {
    let router = build_router(behind_proxy());
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    admin.member("Erin Nowak", "erin@limits.dev").await;

    for _ in 0..60 {
        sign_in(&router, "203.0.113.40", "erin@limits.dev", "a guess").await;
    }

    assert_eq!(sign_in(&router, "198.51.100.40", "erin@limits.dev", "long enough").await, StatusCode::OK, "tries refused already count no further");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_address_cannot_take_every_place_in_the_pairing_queue() {
    let router = build_router(behind_proxy());

    for _ in 0..MAX_PER_ADDRESS {
        assert_eq!(ask(&router, Some("203.0.113.20")).await, StatusCode::OK);
    }

    assert_eq!(ask(&router, Some("203.0.113.20")).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(ask(&router, Some("203.0.113.21")).await, StatusCode::OK, "another address still has room");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_address_of_its_own_a_request_waits_in_the_shared_queue() {
    // No header named: every caller may be the same proxy, so none is counted on its own.
    let router = build_router(test_app(modules()));

    for _ in 0..MAX_OPEN {
        assert_eq!(ask(&router, Some("203.0.113.30")).await, StatusCode::OK);
    }

    assert_eq!(ask(&router, None).await, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_application_counts_its_own_tries() {
    // Two applications in one process, as the tests run them: one locked out of an account
    // leaves the other's sign-ins alone.
    let first = build_router(behind_proxy());
    let second = build_router(behind_proxy());

    for router in [&first, &second] {
        let mut admin = Client::new(router.clone());
        admin.setup(false).await;
        admin.member("Dana Nowak", "dana@limits.dev").await;
    }

    for _ in 0..10 {
        assert_eq!(sign_in(&first, "203.0.113.30", "dana@limits.dev", "a guess").await, StatusCode::UNAUTHORIZED);
    }

    assert_eq!(sign_in(&first, "203.0.113.30", "dana@limits.dev", "long enough").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sign_in(&second, "203.0.113.30", "dana@limits.dev", "long enough").await, StatusCode::OK, "the other application counted nothing");
}
