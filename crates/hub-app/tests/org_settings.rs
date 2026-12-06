//! Settings per organization (TEAM-55): what the instance had moves into organization 1, and
//! another organization starts with nothing of it.

use std::sync::atomic::{AtomicUsize, Ordering};

use hub_app::app::{get_org_setting, get_setting, set_org_setting, set_setting};
use hub_app::db::Db;
use hub_app::schema::MIGRATIONS;
use hub_app::secrets::{clear_org_secret, get_org_secret, get_secret, org_secret_hint, set_org_secret, set_secret};
use hub_app::services::schedule;
use hub_app::{App, Config};
use serde_json::{json, Value};

fn config() -> Config {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-org-settings-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a test directory");

    Config::for_tests(directory)
}

/// How many core migrations there were before settings belonged to an organization.
fn before_org_settings() -> usize {
    MIGRATIONS.iter().position(|sql| sql.contains("INSERT INTO org_setting")).expect("the settings migration")
}

#[test]
fn the_instances_settings_and_tokens_move_into_organization_1_and_another_starts_without_them() {
    let config = config();
    let key = config.secret_key;
    let old = Db::open(&config.database_path()).unwrap();
    let tokyo = json!({ "morning": "07:30", "afternoon": "16:00", "timezone": "Asia/Tokyo", "weekdaysOnly": false });

    old.migrate("core", &MIGRATIONS[..before_org_settings()]).unwrap();
    old.write(|tx| {
        set_setting(tx, "schedule", &tokyo)?;
        set_setting(tx, "jira:email", &"jira@example.com")?;
        set_setting(tx, "mail.from", &"hub@example.com")?;
        set_secret(tx, &key, "jira.token", "jira-secret-token")
    })
    .unwrap();
    drop(old);

    let app = App::new(config, Vec::new()).expect("the instance starts on a database from before");

    app.db
        .write(|tx| {
            assert_eq!(schedule::settings(tx, 1)?.timezone, "Asia/Tokyo");
            assert_eq!(get_org_setting::<String>(tx, 1, "jira:email")?.as_deref(), Some("jira@example.com"));
            assert_eq!(
                get_org_secret(tx, &key, 1, "jira.token")?.as_deref(),
                Some("jira-secret-token"),
                "the sealed token opens where it was copied"
            );
            assert_eq!(get_org_setting::<Value>(tx, 1, "mail.from")?, None, "the sender stays with the instance");
            assert_eq!(get_setting::<String>(tx, "jira:email")?.as_deref(), Some("jira@example.com"), "kept for a rollback");
            assert_eq!(get_secret(tx, &key, "jira.token")?.as_deref(), Some("jira-secret-token"), "kept for a rollback");

            tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?;
            assert_eq!(schedule::settings(tx, 2)?.timezone, "Europe/Warsaw", "the defaults");
            assert_eq!(get_org_secret(tx, &key, 2, "jira.token")?, None);

            set_org_setting(tx, 2, "jira:email", &"other@example.com")?;
            set_org_secret(tx, &key, 2, "jira.token", "other-token-9876")?;
            assert_eq!(get_org_setting::<String>(tx, 1, "jira:email")?.as_deref(), Some("jira@example.com"));
            assert_eq!(org_secret_hint(tx, 2, "jira.token")?.as_deref(), Some("…9876"));

            clear_org_secret(tx, 2, "jira.token")?;
            assert_eq!(get_org_secret(tx, &key, 1, "jira.token")?.as_deref(), Some("jira-secret-token"), "clearing one leaves the other");

            Ok(())
        })
        .unwrap();
}
