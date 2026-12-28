//! Organizations (TEAM-54): a database from before them moves into organization 1, and every
//! account made since belongs to one.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use hub_app::auth;
use hub_app::db::{query_all, Db};
use hub_app::schema::MIGRATIONS;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{App, Config};
use hub_core::Role;

fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-orgs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    directory
}

/// How many core migrations there were before organizations.
fn before_organizations() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE organization (")).expect("the organizations migration")
}

/// How many core migrations there were before a row without an organization was refused.
fn before_the_triggers() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("CREATE TRIGGER project_needs_org")).expect("the triggers migration")
}

/// The migration that says who signs in through an organization's identity provider (TEAM-220).
fn identities() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE user_identity")).expect("the identities migration")
}

#[test]
fn a_database_from_before_organizations_moves_into_the_first_one() {
    let config = Config::for_tests(directory());
    let old = Db::open(&config.database_path()).unwrap();

    old.migrate("core", &MIGRATIONS[..before_organizations()]).unwrap();
    old.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO user (id, email, name, role, active, color, created_at) VALUES
                 (1, 'anna@example.com', 'Anna', 'admin', 1, '#fff', '2026-01-01'),
                 (2, 'marek@example.com', 'Marek', 'member', 1, '#fff', '2026-01-02'),
                 (3, 'ola@example.com', 'Ola', 'member', 0, '#fff', '2026-01-03');
             INSERT INTO session (id, user_id, csrf, created_at, expires_at) VALUES ('{session}', 2, 'csrf', '2026-01-01', '2999-01-01');
             INSERT INTO api_token (user_id, name, token_hash, hint, created_at) VALUES (2, 'ci', '{token}', '…old', '2026-01-01');
             INSERT INTO project (id, key, name, created_at) VALUES (1, 'WEB', 'Web', '2026-01-01');
             INSERT INTO filter (owner_id, name, query, created_at) VALUES (2, 'Mine', 'assignee = currentUser()', '2026-01-01');
             INSERT INTO notification (user_id, kind, text, created_at) VALUES (2, 'mention', 'Hi', '2026-01-01');
             INSERT INTO event (at, kind, project_id) VALUES ('2026-01-01', 'issue.created', 1), ('2026-01-01', 'import.progress', NULL);
             INSERT INTO desktop_pairing (id, code, secret_hash, name, user_id, created_at, expires_at) VALUES
                 ('approved', 'AAAA2222', 'x', 'Laptop', 2, '2026-01-01', '2999-01-01'),
                 ('waiting', 'BBBB3333', 'x', 'Desktop', NULL, '2026-01-01', '2999-01-01');",
            session = auth::digest("old-session"),
            token = auth::digest("th_old"),
        ))?;

        Ok(())
    })
    .unwrap();
    drop(old);

    let app = App::new(config, Vec::new()).expect("the new version starts on the old database");

    app.read(|connection| {
        for table in ["project", "filter", "notification", "event", "session", "api_token"] {
            let orgs: Vec<Option<i64>> = query_all(connection, &format!("SELECT org_id FROM {table}"), [], |row| row.get(0))?;

            assert!(!orgs.is_empty(), "{table} kept its rows");
            assert!(orgs.iter().all(|org| *org == Some(FIRST_ORG)), "every row of {table} is in organization 1: {orgs:?}");
        }

        let pairings: Vec<(String, Option<i64>)> =
            query_all(connection, "SELECT id, org_id FROM desktop_pairing ORDER BY id", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        assert_eq!(
            pairings,
            [("approved".to_string(), Some(FIRST_ORG)), ("waiting".to_string(), None)],
            "a pairing nobody said yes to has no organization yet"
        );

        let members: Vec<(i64, i64, String, bool)> =
            query_all(connection, "SELECT org_id, user_id, role, active FROM org_member ORDER BY user_id", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
        assert_eq!(
            members,
            [(1, 1, "owner".to_string(), true), (1, 2, "member".to_string(), true), (1, 3, "member".to_string(), false)],
            "everybody is a member, the administrator its owner; a switched-off account is an inactive member (TEAM-62)"
        );

        let code: String = connection.query_row("SELECT join_code FROM organization WHERE id = 1", [], |row| row.get(0))?;
        assert_eq!(code.len(), 32);

        Ok(())
    })
    .unwrap();

    let caller = auth::user_for_token(&app, "th_old").unwrap().expect("a token from before still signs in");
    assert_eq!((caller.id, caller.org), (2, FIRST_ORG));
}

/// How many core migrations there were before owners ran organizations (TEAM-62).
fn before_owners() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("Owners run an organization, not the instance's administrators")).expect("the owners migration")
}

/// Since TEAM-54 nothing kept `org_member` in step with the account: people promoted, demoted,
/// deactivated or reactivated since then have a membership that says otherwise. The migration
/// sets organization 1's from the account once more, and leaves other organizations alone.
#[test]
fn memberships_that_drifted_from_their_accounts_are_set_from_them_again() {
    let config = Config::for_tests(directory());
    let old = Db::open(&config.database_path()).unwrap();

    old.migrate("core", &MIGRATIONS[..before_owners()]).unwrap();
    old.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO user (id, email, name, role, active, color, created_at) VALUES
                 (1, 'promoted@example.com', 'Promoted', 'admin', 1, '#fff', '2026-01-01'),
                 (2, 'demoted@example.com', 'Demoted', 'member', 1, '#fff', '2026-01-01'),
                 (3, 'gone@example.com', 'Gone', 'member', 0, '#fff', '2026-01-01'),
                 (4, 'gone-admin@example.com', 'Gone admin', 'admin', 0, '#fff', '2026-01-01'),
                 (5, 'back@example.com', 'Back', 'member', 1, '#fff', '2026-01-01');
             INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01');
             INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES
                 (1, 1, 'member', 1, '2026-01-01'),
                 (1, 2, 'owner', 1, '2026-01-01'),
                 (1, 3, 'member', 1, '2026-01-01'),
                 (1, 4, 'owner', 1, '2026-01-01'),
                 (1, 5, 'member', 0, '2026-01-01'),
                 (2, 2, 'owner', 1, '2026-01-01'),
                 (2, 3, 'member', 1, '2026-01-01');
             INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id) VALUES
                 (1, 'ci', '{promoted}', '…one', '2026-01-01', 1),
                 (2, 'ci', '{demoted}', '…two', '2026-01-01', 1);",
            promoted = auth::digest("th_promoted"),
            demoted = auth::digest("th_demoted"),
        ))?;

        Ok(())
    })
    .unwrap();
    drop(old);

    let app = App::new(config, Vec::new()).expect("the new version starts on the old database");

    let members: Vec<(i64, i64, String, bool)> = app
        .read(|connection| {
            query_all(connection, "SELECT org_id, user_id, role, active FROM org_member ORDER BY org_id, user_id", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
        })
        .unwrap();
    let member = |org: i64, user: i64, role: &str, active: bool| (org, user, role.to_string(), active);
    assert_eq!(
        members,
        [
            member(1, 1, "owner", true),
            member(1, 2, "member", true),
            member(1, 3, "member", false),
            member(1, 4, "owner", false),
            member(1, 5, "member", true),
            member(2, 2, "owner", true),
            member(2, 3, "member", false),
        ],
        "organization 1 follows the accounts; organization 2 keeps its roles, and a switched-off account is switched off there too (the next version)"
    );

    let promoted = auth::user_for_token(&app, "th_promoted").unwrap().expect("a token from before still signs in");
    assert_eq!(promoted.org_role, OrgRole::Owner, "an administrator promoted since TEAM-54 owns organization 1");

    let demoted = auth::user_for_token(&app, "th_demoted").unwrap().expect("a token from before still signs in");
    assert_eq!(demoted.org_role, OrgRole::Member, "somebody demoted since TEAM-54 no longer owns organization 1");
}

/// How many core migrations there were before activity belonged to the membership (TEAM-62).
fn before_membership_activity() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("Whether somebody is active belongs to their membership")).expect("the activity migration")
}

/// An account switched off before activity belonged to the membership is switched off in every
/// organization it is in, and the account itself is active again: reactivating a membership then
/// lets the person in. Nobody gains anything on the way.
#[test]
fn an_account_switched_off_is_switched_off_in_each_of_its_organizations_and_the_account_is_active() {
    let config = Config::for_tests(directory());
    let old = Db::open(&config.database_path()).unwrap();

    old.migrate("core", &MIGRATIONS[..before_membership_activity()]).unwrap();
    old.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO user (id, email, name, role, active, color, created_at, password_hash) VALUES
                 (1, 'here@example.com', 'Here', 'admin', 1, '#fff', '2026-01-01', 'x'),
                 (2, 'gone@example.com', 'Gone', 'member', 0, '#fff', '2026-01-01', 'x');
             INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01');
             INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES
                 (1, 1, 'owner', 1, '2026-01-01'),
                 (1, 2, 'member', 0, '2026-01-01'),
                 (2, 2, 'member', 1, '2026-01-01');
             INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id) VALUES (2, 'ci', '{gone}', '…one', '2026-01-01', 2);",
            gone = auth::digest("th_gone"),
        ))?;

        Ok(())
    })
    .unwrap();
    drop(old);

    let app = App::new(config, Vec::new()).expect("the new version starts on the old database");
    let state: Vec<(i64, i64, bool)> = app
        .read(|connection| query_all(connection, "SELECT org_id, user_id, active FROM org_member ORDER BY org_id, user_id", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))))
        .unwrap();
    assert_eq!(state, [(1, 1, true), (1, 2, false), (2, 2, false)]);
    let accounts: Vec<bool> = app.read(|connection| query_all(connection, "SELECT active FROM user ORDER BY id", [], |row| row.get(0))).unwrap();
    assert_eq!(accounts, [true, true]);
    assert!(auth::user_for_token(&app, "th_gone").unwrap().is_none(), "a token of an account switched off still does nothing");
}

#[test]
fn a_new_account_belongs_to_the_organization_it_was_made_in_and_signs_in_there() {
    let app = App::new(Config::for_tests(directory()), Vec::new()).unwrap();
    let new =
        |email: &str, role| NewUser { name: "Somebody".to_string(), email: email.to_string(), password: None, role: Some(role) };

    app.db
        .write(|tx| {
            let admin = create_user(tx, FIRST_ORG, OrgRole::Owner, &new("anna@example.com", Role::Admin))?;
            let member = create_user(tx, FIRST_ORG, OrgRole::Member, &new("marek@example.com", Role::Member))?;
            let roles: Vec<(i64, String)> =
                query_all(tx, "SELECT user_id, role FROM org_member WHERE org_id = ?1 ORDER BY user_id", [FIRST_ORG], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            assert_eq!(roles, [(admin.id, "owner".to_string()), (member.id, "member".to_string())]);

            auth::create_session(tx, member.id)?;
            let session_org: i64 = tx.query_row("SELECT org_id FROM session WHERE user_id = ?1", [member.id], |row| row.get(0))?;
            assert_eq!(session_org, FIRST_ORG);

            Ok(())
        })
        .unwrap();
}

#[test]
fn an_account_in_no_organization_gets_no_session() {
    let app = App::new(Config::for_tests(directory()), Vec::new()).unwrap();

    let refused = app.db.write(|tx| {
        tx.execute(
            "INSERT INTO user (email, name, role, active, color, created_at) VALUES ('ola@example.com', 'Ola', 'member', 1, '#fff', '2026-01-01')",
            [],
        )?;
        auth::create_session(tx, tx.last_insert_rowid())
    });

    assert!(refused.is_err());
}

#[test]
fn what_an_older_version_wrote_during_a_rollback_gets_an_organization_and_nothing_new_goes_without_one() {
    let config = Config::for_tests(directory());
    let rolled_back = Db::open(&config.database_path()).unwrap();

    // The first step ran, then a version from before organizations wrote rows without one.
    rolled_back.migrate("core", &MIGRATIONS[..before_the_triggers()]).unwrap();
    rolled_back
        .write(|tx| {
            tx.execute_batch(
                "INSERT INTO user (id, email, name, role, active, color, created_at) VALUES
                     (1, 'anna@example.com', 'Anna', 'admin', 1, '#fff', '2026-01-01');
                 INSERT INTO session (id, user_id, csrf, created_at, expires_at) VALUES ('rolled-back', 1, 'csrf', '2026-01-01', '2999-01-01');
                 INSERT INTO project (id, key, name, created_at) VALUES (1, 'ROLL', 'Rollback', '2026-01-01');",
            )?;

            Ok(())
        })
        .unwrap();
    drop(rolled_back);

    let app = App::new(config, Vec::new()).expect("the second step starts on a rolled-back database");

    app.read(|connection| {
        for table in ["project", "session"] {
            let org: Option<i64> = connection.query_row(&format!("SELECT org_id FROM {table}"), [], |row| row.get(0))?;
            assert_eq!(org, Some(FIRST_ORG), "{table} written during the rollback is in organization 1");
        }

        let role: String = connection.query_row("SELECT role FROM org_member WHERE org_id = 1 AND user_id = 1", [], |row| row.get(0))?;
        assert_eq!(role, "owner", "an account made during the rollback becomes a member");

        Ok(())
    })
    .unwrap();

    let refused = app.db.write(|tx| {
        tx.execute("INSERT INTO project (key, name, created_at) VALUES ('NONE', 'Nobody''s', '2026-01-01')", [])?;
        Ok(())
    });
    assert!(refused.is_err(), "a project without an organization is refused");

    let cleared = app.db.write(|tx| {
        tx.execute("UPDATE project SET org_id = NULL WHERE id = 1", [])?;
        Ok(())
    });
    assert!(cleared.is_err(), "a project cannot lose its organization");
}

/// Sessions and tokens from before identity providers (TEAM-220) go on, confined to nothing.
#[test]
fn a_database_from_before_identities_keeps_its_sessions_and_tokens() {
    let config = Config::for_tests(directory());
    let old = Db::open(&config.database_path()).unwrap();

    old.migrate("core", &MIGRATIONS[..identities()]).unwrap();
    old.write(|tx| {
        tx.execute_batch(&format!(
            "INSERT INTO user (id, email, name, password_hash, role, active, color, created_at) VALUES
                 (1, 'anna@example.com', 'Anna', 'x', 'admin', 1, '#fff', '2026-01-01'),
                 (2, 'bob@example.com', 'Bob', NULL, 'member', 1, '#fff', '2026-01-01');
             INSERT INTO org_member (org_id, user_id, role, active, created_at) VALUES (1, 1, 'owner', 1, '2026-01-01');
             INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id) VALUES ('old', 1, 'csrf', '2026-01-01', '2999-01-01', 1);
             INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id) VALUES (1, 'laptop', '{}', '', '2026-01-01', 1);
             INSERT INTO desktop_pairing (id, code, secret_hash, name, user_id, org_id, created_at, expires_at)
                 VALUES ('p', 'CODE', 's', 'Laptop', 1, 1, '2026-01-01', '2999-01-01');
             INSERT INTO project (id, key, name, created_at, org_id) VALUES (1, 'WEB', 'Web', '2026-01-01', 1);
             INSERT INTO scheduled_task (project_id, kind, name, slot, run_as, created_at) VALUES (1, 'k', 'Nightly', 'day', 1, '2026-01-01');
             INSERT INTO oauth_client (id, name, redirect_uris, created_at) VALUES ('c', 'App', '[]', '2026-01-01');
             INSERT INTO oauth_request (id, client_id, redirect_uri, code_challenge, resource, scope, created_at, expires_at)
                 VALUES ('r', 'c', 'u', 'x', 'r', 's', '2026-01-01', '2999-01-01');
             INSERT INTO oauth_grant (client_id, user_id, org_id, scope, resource, access_hash, access_expires_at, refresh_hash, refresh_expires_at, created_at)
                 VALUES ('c', 1, 1, 's', 'r', 'a', '2999-01-01', 'b', '2999-01-01', '2026-01-01');",
            auth::digest("th_old")
        ))?;

        Ok(())
    })
    .unwrap();
    drop(old);

    let app = App::new(config, Vec::new()).expect("the new version starts on the old database");

    let token = auth::user_for_token(&app, "th_old").unwrap().expect("the old token still works");
    assert!(token.is_operator() && !token.confined, "also for the instance's administrator");
    app.read(|connection| {
        let let_in: Option<i64> = connection.query_row("SELECT sso_org_id FROM session WHERE id = 'old'", [], |row| row.get(0))?;
        assert_eq!(let_in, None);
        for table in ["api_token", "desktop_pairing", "scheduled_task", "oauth_request", "oauth_grant"] {
            let confined: Vec<bool> = query_all(connection, &format!("SELECT confined FROM {table}"), [], |row| row.get(0))?;
            assert_eq!(confined, [false], "{table}");
        }

        Ok(())
    })
    .unwrap();
}

/// What the migration tells to run before the previous version starts: nothing is left that it would take
/// for more than it is, and an account with an identity alone is still nobody's to claim.
#[test]
fn rolling_back_from_identities_leaves_nothing_the_previous_version_takes_for_more() {
    let app = App::new(Config::for_tests(directory()), Vec::new()).unwrap();
    let comment = MIGRATIONS[identities()].split_once("Rolling back:").expect("how to roll back").1;
    let statements: String = comment
        .lines()
        .filter_map(|line| line.strip_prefix("-- "))
        .filter(|line| line.ends_with(';') && (line.starts_with("DELETE") || line.starts_with("UPDATE")))
        .collect();
    assert_eq!(statements.matches(';').count(), 7, "{statements}");

    app.db
        .write(|tx| {
            tx.execute_batch(
                "INSERT INTO user (id, email, name, password_hash, role, active, color, created_at) VALUES
                     (1, 'ida@example.com', 'Ida', NULL, 'member', 1, '#fff', '2026-01-01'),
                     (2, 'bob@example.com', 'Bob', NULL, 'member', 1, '#fff', '2026-01-01'),
                     (3, 'mia@example.com', 'Mia', 'x', 'member', 1, '#fff', '2026-01-01');
                 INSERT INTO user_identity (org_id, user_id, issuer, subject, created_at) VALUES (1, 1, 'i', '1', '2026-01-01'), (1, 3, 'i', '3', '2026-01-01');
                 INSERT INTO session (id, user_id, csrf, created_at, expires_at, org_id, sso_org_id) VALUES
                     ('in', 1, 'c', '2026-01-01', '2999-01-01', 1, 1), ('own', 3, 'c', '2026-01-01', '2999-01-01', 1, NULL);
                 INSERT INTO api_token (user_id, name, token_hash, hint, created_at, org_id, confined) VALUES
                     (1, 'in', 'a', '', '2026-01-01', 1, 1), (3, 'own', 'b', '', '2026-01-01', 1, 0);
                 INSERT INTO project (id, key, name, created_at, org_id) VALUES (1, 'WEB', 'Web', '2026-01-01', 1);
                 INSERT INTO scheduled_task (project_id, kind, name, slot, run_as, created_at, confined) VALUES
                     (1, 'k', 'in', 'day', 1, '2026-01-01', 1), (1, 'k', 'own', 'day', 3, '2026-01-01', 0);",
            )?;
            tx.execute_batch(&statements)?;

            Ok(())
        })
        .unwrap();

    app.read(|connection| {
        let left: Vec<String> = query_all(connection, "SELECT id FROM session UNION ALL SELECT name FROM api_token", [], |row| row.get(0))?;
        assert_eq!(left, ["own", "own"]);
        let on: Vec<String> = query_all(connection, "SELECT name FROM scheduled_task WHERE enabled = 1", [], |row| row.get(0))?;
        assert_eq!(on, ["own"], "the other scheduled task waits, switched off");
        let hashes: Vec<Option<String>> = query_all(connection, "SELECT password_hash FROM user ORDER BY id", [], |row| row.get(0))?;
        assert_eq!(hashes, [Some(auth::NO_PASSWORD_FITS.to_string()), None, Some("x".to_string())]);

        Ok(())
    })
    .unwrap();
    assert!(!auth::verify_password(auth::NO_PASSWORD_FITS, auth::NO_PASSWORD_FITS));
}
