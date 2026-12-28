mod common;

use axum::http::{Method, StatusCode};
use common::{test_app, Client};
use hub_app::App;
use hub_server::build_router;
use serde_json::json;

/// An instance whose operator has opened registration.
fn open() -> App {
    let app = test_app(Vec::new());
    let mut config = app.config.clone();
    config.registration = true;

    App::new(config, Vec::new()).expect("the application starts")
}

async fn register(router: &axum::Router, address: &str, email: &str) -> StatusCode {
    let body = json!({ "name": "Somebody", "email": email, "password": "long enough" }).to_string().into_bytes();

    Client::new(router.clone()).send_raw("/api/register", &[("x-real-ip", address.to_string())], body).await.0
}

#[tokio::test]
async fn registration_stays_closed_until_the_operator_opens_it() {
    let router = build_router(test_app(Vec::new()));
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;

    let mut visitor = Client::new(router.clone());
    assert_eq!(visitor.get("/api/bootstrap").await["registrationOpen"], false, "the sign-in screen offers no account");
    let status = visitor
        .refused(Method::POST, "/api/register", Some(json!({ "name": "Ola Nowak", "email": "ola@firma.pl", "password": "long enough" })))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(admin.get("/api/users").await.as_array().unwrap().len(), 1, "no account was made");

    let open = build_router(open());
    Client::new(open.clone()).setup(false).await;
    assert_eq!(Client::new(open).get("/api/bootstrap").await["registrationOpen"], true);
}

#[tokio::test]
async fn one_address_creates_only_a_few_accounts_an_hour() {
    let app = open();
    let mut config = app.config.clone();
    config.client_ip_header = Some("x-real-ip".to_string());
    let router = build_router(App::new(config, Vec::new()).unwrap());
    Client::new(router.clone()).setup(false).await;

    for number in 0..5 {
        assert_eq!(register(&router, "203.0.113.70", &format!("person{number}@limits.dev")).await, StatusCode::OK);
    }

    assert_eq!(register(&router, "203.0.113.70", "person5@limits.dev").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(register(&router, "198.51.100.70", "person6@limits.dev").await, StatusCode::OK, "another address is counted on its own");
}

#[tokio::test]
async fn somebody_registers_and_is_signed_in_to_no_organization() {
    let app = open();
    let router = build_router(app.clone());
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

    // In no organization until the account founds one or is let into one (TEAM-64).
    let boot = visitor.get("/api/bootstrap").await;
    assert!(boot["user"].is_null(), "{boot}");
    assert_eq!(boot["lobby"]["user"]["name"], "Ola Nowak");

    // She joined no organization, so no organization's audit log has anything of hers (TEAM-63).
    let logged: Option<i64> = app.read(|connection| hub_app::db::query_one(connection, "SELECT count(*) FROM org_audit", [], |row| row.get(0))).unwrap();
    assert_eq!(logged, Some(0));

    // Signs in again with the address written the way it was typed.
    let mut again = Client::new(router.clone());
    let (status, body) = again.send(Method::POST, "/api/login", Some(json!({ "email": "Ola.Nowak@Firma.PL", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Nor what anybody in an organization does.
    assert_eq!(visitor.refused(Method::POST, "/api/users", Some(json!({ "name": "X", "email": "x@firma.pl" }))).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn nobody_registers_before_the_instance_is_set_up() {
    let router = build_router(open());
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

/// Whom the instance is for, answered at the setup (TEAM-187): the registration the administrator sees in
/// Settings → Limits, kept as their own only where the environment says otherwise.
#[tokio::test]
async fn the_setup_says_whether_anybody_may_register() {
    for environment in [false, true] {
        for answer in [None, Some(false), Some(true)] {
            let mut config = test_app(Vec::new()).config.clone();
            config.registration = environment;
            config.setup_token = Some("only-the-owner-knows".to_string());
            let mut owner = Client::new(build_router(App::new(config, Vec::new()).expect("the application starts")));
            let request = |token: &str, organization: &str, open: Option<bool>| {
                let mut request = json!({ "name": "Ada", "email": "ada@example.com", "password": "long enough", "setupToken": token });
                request["organization"] = json!(organization);

                if let Some(open) = open {
                    request["openToOthers"] = json!(open);
                }

                Some(request)
            };

            // Whoever does not know the token changes nothing, and neither does anybody once it is set up.
            let opposite = Some(!answer.unwrap_or(environment));
            assert_eq!(owner.refused(Method::POST, "/api/setup", request("a guess", "Taken", opposite)).await, StatusCode::FORBIDDEN);
            assert_eq!(owner.refused(Method::POST, "/api/setup", request("only-the-owner-knows", "Acme", answer)).await, StatusCode::OK);
            assert_eq!(owner.refused(Method::POST, "/api/setup", request("only-the-owner-knows", "Taken", opposite)).await, StatusCode::CONFLICT);

            let bootstrap = owner.get("/api/bootstrap").await;
            let limits = owner.get("/api/admin/limits").await;
            let open = answer.unwrap_or(environment);
            assert_eq!((&bootstrap["registrationOpen"], &bootstrap["org"]["name"]), (&json!(open), &json!("Acme")), "{environment} {answer:?}");
            assert_eq!(
                (&limits["registration"], &limits["registrationDefault"], &limits["registrationCustom"]),
                (&json!(open), &json!(environment), &json!(open != environment)),
                "{environment} {answer:?}"
            );
        }
    }
}

#[tokio::test]
async fn an_address_in_use_is_not_taken_over() {
    let router = build_router(open());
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
    let router = build_router(open());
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
