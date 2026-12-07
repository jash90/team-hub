//! GitHub goes through the App alone (TEAM-68): a migration deletes the token pasted on the
//! instance and the manual webhook's secret, and keeps the App's own secrets.

use std::sync::Arc;

use hub_app::secrets::set_secret;
use hub_app::{App, Config, Module, ModuleMeta};
use hub_mod_github::app::{APP_CLIENT_SECRET, APP_KEY_SECRET, APP_WEBHOOK_SECRET};
use hub_mod_github::GithubModule;

const REMOVAL: &str = "DELETE FROM secret WHERE name IN ('github.token', 'github.webhook_secret');";

/// The migrations before the one that deletes the legacy secrets.
fn before_removal() -> &'static [&'static str] {
    let migrations = GithubModule.migrations();
    let removal = migrations.iter().position(|sql| sql.contains(REMOVAL)).expect("the migration that deletes the legacy secrets");

    &migrations[..removal]
}

/// The GitHub module as it was before that migration.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        GithubModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        before_removal()
    }
}

fn secret_names(app: &App) -> Vec<String> {
    app.read(|connection| {
        let mut statement = connection.prepare("SELECT name FROM secret ORDER BY name")?;
        let names = statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;

        Ok(names)
    })
    .expect("the secrets")
}

#[test]
fn the_instance_token_and_the_manual_webhook_secret_are_deleted_and_the_app_keeps_its_own() {
    let directory = std::env::temp_dir().join(format!("team-hub-github-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(Before)]).expect("the application before");
        let key = app.config.secret_key;

        app.db
            .write(|tx| {
                for name in ["github.token", "github.webhook_secret", APP_KEY_SECRET, APP_WEBHOOK_SECRET, APP_CLIENT_SECRET, "mail:resend-webhook"] {
                    set_secret(tx, &key, name, &format!("value of {name}"))?;
                }

                Ok(())
            })
            .expect("the secrets before");
    }

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(GithubModule)]).expect("the application after");
    let mut kept = vec![APP_CLIENT_SECRET, APP_KEY_SECRET, APP_WEBHOOK_SECRET, "mail:resend-webhook"];
    kept.sort_unstable();

    assert_eq!(secret_names(&app), kept);

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
