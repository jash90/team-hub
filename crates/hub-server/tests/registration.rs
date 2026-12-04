mod common;

use axum::http::{Method, StatusCode};
use common::{test_app, Client};
use hub_server::build_router;
use serde_json::json;

#[tokio::test]
async fn somebody_registers_and_is_signed_in_as_a_member() {
    let router = build_router(test_app(Vec::new()));
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;

    let mut visitor = Client::new(router.clone());
    // What the request says about the role does not count: the account is a member's.
    let (status, body) = visitor
        .send(
            Method::POST,
            "/api/register",
            Some(json!({ "name": "Ola Nowak", "email": "  Ola.Nowak@Firma.PL ", "password": "long enough", "role": "admin" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["email"], "ola.nowak@firma.pl");
    assert_eq!(body["user"]["role"], "member");

    let boot = visitor.get("/api/bootstrap").await;
    assert_eq!(boot["user"]["name"], "Ola Nowak");

    // Signs in again with the address written the way it was typed.
    let mut again = Client::new(router.clone());
    let (status, body) = again.send(Method::POST, "/api/login", Some(json!({ "email": "Ola.Nowak@Firma.PL", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A member cannot do what an administrator does.
    assert_eq!(visitor.refused(Method::POST, "/api/users", Some(json!({ "name": "X", "email": "x@firma.pl" }))).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn nobody_registers_before_the_instance_is_set_up() {
    let router = build_router(test_app(Vec::new()));
    let mut visitor = Client::new(router.clone());

    let status =
        visitor.refused(Method::POST, "/api/register", Some(json!({ "name": "Early", "email": "early@firma.pl", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(visitor.get("/api/bootstrap").await["setupRequired"], true);

    // The first account still comes from the setup, and it is the administrator.
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    assert_eq!(admin.get("/api/bootstrap").await["user"]["role"], "admin");
}

#[tokio::test]
async fn an_address_in_use_is_not_taken_over() {
    let router = build_router(test_app(Vec::new()));
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    // An account an administrator added without a password, waiting for an invitation.
    let waiting = admin.post("/api/users", json!({ "name": "Jan Kowalski", "email": "jan@firma.pl" })).await;

    let mut visitor = Client::new(router.clone());
    for email in ["jan@firma.pl", "JAN@firma.pl", "admin@example.com"] {
        let (status, body) =
            visitor.send(Method::POST, "/api/register", Some(json!({ "name": "Impostor", "email": email, "password": "long enough" }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{email}: {body}");
    }

    let users = admin.get("/api/users").await;
    let jan = users.as_array().unwrap().iter().find(|user| user["id"] == waiting["id"]).unwrap();
    assert_eq!(jan["name"], "Jan Kowalski");
    assert_eq!(users.as_array().unwrap().len(), 2);

    // Nor is the account signed in to with a password that was never its own.
    let status = visitor.refused(Method::POST, "/api/login", Some(json!({ "email": "jan@firma.pl", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_registration_needs_a_name_an_address_and_a_long_enough_password() {
    let router = build_router(test_app(Vec::new()));
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;

    let mut visitor = Client::new(router.clone());
    for body in [
        json!({ "name": " ", "email": "a@firma.pl", "password": "long enough" }),
        json!({ "name": "Ala", "email": "not an address", "password": "long enough" }),
        json!({ "name": "Ala", "email": "a@firma.pl", "password": "short" }),
    ] {
        assert_eq!(visitor.refused(Method::POST, "/api/register", Some(body.clone())).await, StatusCode::BAD_REQUEST, "{body}");
    }

    assert_eq!(admin.get("/api/users").await.as_array().unwrap().len(), 1);
    assert!(visitor.get("/api/bootstrap").await["user"].is_null());
}
