//! Accounts and sessions from an organization's identity provider (TEAM-220), put in the database
//! by hand, for tests of what they may do. How people get them is `sso_sign_in`'s.

use axum::Router;
use hub_app::App;

use super::Client;

/// `user_id` has an identity at the identity provider of `org_id`.
pub fn identify(app: &App, org_id: i64, user_id: i64) {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (?1, ?2, 'https://login.example', 'subject-' || ?2, '2026-01-01')",
                (org_id, user_id),
            )?;
            Ok(())
        })
        .expect("an identity");
}

/// `user_id` has an identity in `org_id` and never had a password.
pub fn only_identified(app: &App, org_id: i64, user_id: i64) {
    identify(app, org_id, user_id);
    app.db.write(|tx| Ok(tx.execute("UPDATE user SET password_hash = NULL WHERE id = ?1", [user_id])?)).expect("no password");
}

/// A browser of `user_id` whom the identity provider of `org_id` let in.
pub async fn let_in(app: &App, router: &Router, org_id: i64, user_id: i64) -> Client {
    let token = format!("let-in-{org_id}-{user_id}");
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id, sso_org_id) VALUES (?1, ?2, 'csrf', '2026-01-01', '2999-01-01', ?3, ?3)",
                (hub_app::auth::digest(&token), user_id, org_id),
            )?;
            Ok(())
        })
        .expect("a session");
    let mut client = Client::new(router.clone());
    client.cookie = Some(format!("th_session={token}"));
    let boot = client.get("/api/bootstrap").await;
    assert_eq!((boot["user"]["id"].as_i64(), boot["org"]["id"].as_i64()), (Some(user_id), Some(org_id)), "{boot}");

    client
}
