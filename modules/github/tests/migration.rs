//! GitHub goes through the App alone (TEAM-68): a migration deletes the token pasted on the
//! instance and the manual webhook's secret, and keeps the App's own secrets. Repositories can be on
//! two hosts (TEAM-219): a migration rebuilds `gh_repo`, and nothing connected or linked may be lost.

use std::sync::Arc;

use hub_app::secrets::set_secret;
use hub_app::services::issues::create_issue;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module, ModuleMeta};
use hub_core::{IssuePatch, NewIssue, Role};
use hub_mod_github::app::{APP_CLIENT_SECRET, APP_KEY_SECRET, APP_WEBHOOK_SECRET};
use hub_mod_github::GithubModule;
use rusqlite::types::Value;
use rusqlite::Connection;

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

/// The GitHub module as it was before repositories could be on two hosts.
struct BeforeTwoHosts;

impl Module for BeforeTwoHosts {
    fn meta(&self) -> ModuleMeta {
        GithubModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        let migrations = GithubModule.migrations();
        let rebuild = migrations.iter().position(|sql| sql.contains("CREATE TABLE gh_repo_next")).expect("the migration that rebuilds gh_repo");

        &migrations[..rebuild]
    }
}

/// The columns `gh_repo` had, in their order.
const REPO_COLUMNS: &str = "id, project_id, owner, name, default_branch, created_at, last_synced_at, last_event_at, sync_error, pulls_backfilled";

fn rows(connection: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut statement = connection.prepare(sql).expect("a query");
    let width = statement.column_count();

    statement
        .query_map([], |row| (0..width).map(|index| row.get::<_, Value>(index)).collect())
        .expect("rows")
        .collect::<rusqlite::Result<_>>()
        .expect("rows")
}

/// Every row of every table the module has, by table; of `gh_repo` the columns it had.
fn contents(app: &App) -> Vec<(String, Vec<Vec<Value>>)> {
    app.read(|connection| {
        let tables = rows(connection, "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'gh\\_%' ESCAPE '\\' ORDER BY name");

        Ok(tables
            .into_iter()
            .map(|row| {
                let Value::Text(table) = &row[0] else { panic!("a table's name") };
                let columns = if table == "gh_repo" { REPO_COLUMNS } else { "*" };

                (table.clone(), rows(connection, &format!("SELECT {columns} FROM {table} ORDER BY rowid")))
            })
            .collect())
    })
    .expect("what the tables hold")
}

/// Every index and trigger in the database written in SQL, with its table and its statement.
fn indexes_and_triggers(app: &App) -> Vec<Vec<Value>> {
    app.read(|connection| {
        Ok(rows(connection, "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL ORDER BY name"))
    })
    .expect("the indexes and triggers")
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).expect("a count")
}

/// Two projects with issues, three repositories (their ids with gaps, one with every column set), and
/// for each of them pull requests, branches and commits, linked to issues, one only in part.
fn fill(app: &App) {
    let new = NewUser { name: "Ada".to_string(), email: "ada@example.com".to_string(), password: None, role: Some(Role::Admin) };
    let user = app.write(Actor::default(), |tx| create_user(tx, FIRST_ORG, OrgRole::Owner, &new)).expect("a user");
    let admin = AuthUser {
        id: user.id,
        name: user.name,
        email: user.email,
        role: Role::Admin,
        org: FIRST_ORG,
        org_role: OrgRole::Owner,
        via_token: false,
        confined: false,
        runner: None,
        through: Vec::new(),
    };

    app.write(admin.actor(), |tx| {
        for (key, name) in [("WEB", "Web"), ("API", "Interface")] {
            let project = NewProject {
                key: key.to_string(),
                name: name.to_string(),
                description: String::new(),
                board_mode: None,
                is_private: false,
                lead_id: None,
                template: None,
                language: None,
            };

            create_project(tx, &admin, &project)?;

            for summary in ["One", "Two"] {
                let fields = IssuePatch { summary: Some(summary.to_string()), ..Default::default() };

                create_issue(tx, FIRST_ORG, &NewIssue { project_key: key.to_string(), fields })?;
            }
        }

        tx.execute_batch(
            "INSERT INTO gh_repo (id, project_id, owner, name, default_branch, created_at, last_synced_at, last_event_at, sync_error, pulls_backfilled) VALUES
                (2, 1, 'Acme', 'web', 'trunk', '2026-10-01T10:00:00Z', '2026-12-01T10:00:00Z', '2026-12-02T10:00:00Z', 'GitHub answered 502', 1),
                (3, 1, 'acme', 'web-shop', 'main', '2026-10-02T10:00:00Z', NULL, NULL, NULL, 0),
                (9, 2, 'zeta', 'api', 'main', '2026-10-03T10:00:00Z', '2026-12-03T10:00:00Z', NULL, NULL, 1);
             INSERT INTO gh_pr (id, repo_id, number, title, body, state, draft, author, head_ref, head_sha, base_ref, url, review, checks, additions,
                                deletions, created_at, updated_at, merged_at, closed_at, rules_ran, review_id, review_at, commented) VALUES
                (4, 2, 12, 'WEB-1 Login', 'Partial: WEB-2', 'merged', 0, 'ada', 'WEB-1-login', 'a1', 'trunk', 'https://github.com/Acme/web/pull/12',
                 'approved', 'passing', 10, 2, '2026-11-01T10:00:00Z', '2026-11-02T10:00:00Z', '2026-11-02T10:00:00Z', '2026-11-02T10:00:00Z', 'merged',
                 77, '2026-11-02T09:00:00Z', 1),
                (5, 3, 12, 'WEB-2 Basket', '', 'open', 1, NULL, 'WEB-2-basket', NULL, 'main', 'https://github.com/acme/web-shop/pull/12',
                 NULL, NULL, NULL, NULL, NULL, '2026-11-03T10:00:00Z', NULL, NULL, NULL, NULL, NULL, 0),
                (8, 9, 1, 'API-1 Route', '', 'closed', 0, 'bob', 'API-1', 'c3', 'main', 'https://github.com/zeta/api/pull/1',
                 'changes_requested', 'failing', 1, 1, NULL, '2026-11-04T10:00:00Z', NULL, '2026-11-04T10:00:00Z', NULL, NULL, NULL, 0);
             INSERT INTO gh_branch (id, repo_id, name, sha, url, updated_at, deleted) VALUES
                (1, 2, 'WEB-1-login', 'a1', 'https://github.com/Acme/web/tree/WEB-1-login', '2026-11-01T10:00:00Z', 1),
                (6, 3, 'WEB-2-basket', NULL, 'https://github.com/acme/web-shop/tree/WEB-2-basket', '2026-11-03T10:00:00Z', 0),
                (7, 9, 'API-1', 'c3', 'https://github.com/zeta/api/tree/API-1', '2026-11-04T10:00:00Z', 0);
             INSERT INTO gh_commit (id, repo_id, sha, message, author_name, author_login, author_email, url, committed_at) VALUES
                (1, 2, 'a1', 'WEB-1 Login', 'Ada', 'ada', 'ada@example.com', 'https://github.com/Acme/web/commit/a1', '2026-11-01T10:00:00Z'),
                (2, 9, 'c3', 'API-1 Route', NULL, NULL, NULL, 'https://github.com/zeta/api/commit/c3', '2026-11-04T10:00:00Z');
             INSERT INTO gh_ref (issue_id, kind, ref_id, partial) VALUES
                (1, 'pr', 4, NULL), (2, 'pr', 4, 'the export'), (2, 'pr', 5, NULL), (3, 'pr', 8, NULL),
                (1, 'branch', 1, NULL), (2, 'branch', 6, NULL), (3, 'branch', 7, NULL), (1, 'commit', 1, NULL), (3, 'commit', 2, NULL);
             INSERT INTO gh_drift (issue_id, kind) VALUES (1, 'merged_not_done');
             INSERT INTO gh_rule (project_id, trigger, status_id)
                SELECT project_id, 'pr_merged', id FROM status WHERE category = 'done';
             INSERT INTO gh_delivery (id, delivery_id, event, repo, received_at, outcome, org_id) VALUES
                (1, 'd-1', 'push', 'Acme/web', '2026-12-02T10:00:00Z', 'branch WEB-1-login: 1 new commits linked', 1);",
        )?;

        Ok(())
    })
    .expect("repositories and what hangs on them");
}

#[test]
fn repositories_and_all_that_hangs_on_them_survive_the_rebuild_that_makes_room_for_a_second_host() {
    let directory = std::env::temp_dir().join(format!("team-hub-github-two-hosts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    let (before, attached) = {
        let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(BeforeTwoHosts)]).expect("the application before");
        fill(&app);
        // No module has anything of its own on the table today; what one put there would come back too.
        app.db
            .write(|tx| {
                Ok(tx.execute_batch(
                    "CREATE INDEX other_repo_index ON gh_repo (last_synced_at);
                     CREATE TRIGGER other_repo_gone AFTER DELETE ON gh_repo BEGIN DELETE FROM gh_drift WHERE issue_id = 1; END;",
                )?)
            })
            .expect("another module's index and trigger");

        (contents(&app), indexes_and_triggers(&app))
    };
    let of = |table: &str| before.iter().find(|(name, _)| name == table).map(|(_, rows)| rows.len());

    assert_eq!(["gh_repo", "gh_pr", "gh_branch", "gh_commit", "gh_ref"].map(of), [Some(3), Some(3), Some(3), Some(2), Some(9)]);

    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(GithubModule)]).expect("the application after");

    assert_eq!(contents(&app), before, "every row as it was, with its id");
    assert_eq!(count(&app, "SELECT count(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM gh_repo WHERE host = 'github' AND web_url IS NULL"), 3, "what was connected is on GitHub");
    assert_eq!(count(&app, "SELECT count(*) FROM sqlite_master WHERE name = 'gh_repo_next' OR sql LIKE '%gh_repo_next%'"), 0);

    // Every index and trigger of before, and the one that replaces the constraint.
    let (new, kept): (Vec<_>, Vec<_>) = indexes_and_triggers(&app).into_iter().partition(|row| row[1] == Value::Text("gh_repo_github".to_string()));

    assert_eq!(kept, attached);
    assert_eq!(new.len(), 1);

    let connect = |project: i64, owner: &str, name: &str, host: &str| {
        app.db.write(|tx| {
            Ok(tx.execute(
                "INSERT INTO gh_repo (project_id, owner, name, created_at, host) VALUES (?1, ?2, ?3, '2026-12-25T10:00:00Z', ?4)",
                (project, owner, name, host),
            )?)
        })
    };

    // On GitHub a repository is still connected once, however its name is written; GitLab's is another one.
    assert!(connect(2, "ACME", "Web", "github").is_err());
    connect(2, "acme", "web", "gitlab").expect("the same name on GitLab");
    connect(2, "acme", "api", "github").expect("another repository on GitHub");

    // The pull requests, branches and commits still go with their repository, and with it alone.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM gh_repo WHERE id = 2", [])?)).expect("a repository deleted");

    for (table, left) in [("gh_pr", 2), ("gh_branch", 2), ("gh_commit", 1)] {
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table}")), left, "{table}");
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table} WHERE repo_id = 2")), 0, "{table}");
    }

    // A row that points to no repository is refused, as before.
    assert!(app
        .db
        .write(|tx| Ok(tx.execute("INSERT INTO gh_branch (repo_id, name, url, updated_at) VALUES (404, 'x', '', '')", [])?))
        .is_err());

    // The next start has nothing left to do.
    let settled = contents(&app);
    drop(app);
    let app = App::new(Config::for_tests(directory.clone()), vec![Arc::new(GithubModule)]).expect("the application again");

    assert_eq!(contents(&app), settled);

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
