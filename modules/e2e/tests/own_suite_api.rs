//! Explorations and scenarios for any repository, and for a project with only an app (TEAM-24,
//! `docs/e2e-jobs.md` → "Without a suite in the repository"): the project names its test accounts,
//! a runner that makes a suite of its own is handed team-hub's scaffold with an exploration or a
//! `scenarios` job, and only such a runner gets a job that may need it. The "runner" is this test
//! posting what it would; the code host is the stand-in of `common::CodeHost`.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{connect_repo, person, project, test_app_with, Client, CodeHost};
use hub_app::App;
use hub_core::Role;
use serde_json::{json, Value};

const APP_URL: &str = "http://127.0.0.1:4173/shop";
const GOAL: &str = "Explore the cart like a first-time buyer and stop before paying";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PASSWORD: &str = "correct horse battery";
const LOGIN: &str = "ada@example.test";
/// What a runner of today says it does.
const TODAY: [&str; 7] = ["run", "list", "suites", "explore", "org-model", "scenarios", "own-suite"];
/// A runner from before TEAM-24: it explores and verifies, but only in the repository's own suite.
const BEFORE: [&str; 6] = ["run", "list", "suites", "explore", "org-model", "scenarios"];

struct Hub {
    app: App,
    host: Arc<CodeHost>,
    admin: Client,
    dev: Client,
    runner: Client,
}

/// Project WEB with an app to explore and a test account, `admin`, with its login and password
/// (TEAM-89); no repository unless `repo`.
async fn hub(repo: Option<&str>) -> Hub {
    let host = Arc::new(CodeHost::default());
    let app = test_app_with(host.clone());
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);

    if let Some(repo) = repo {
        connect_repo(&app, "WEB", repo);
    }

    admin
        .put_json(
            "/projects/WEB/settings",
            json!({
                "repo": repo, "appUrl": APP_URL,
                "accounts": [{ "name": "admin", "login": LOGIN, "password": PASSWORD }],
            }),
        )
        .await;

    Hub { app, host, admin, dev, runner }
}

fn claim(runner_id: &str, kinds: &[&str]) -> Value {
    json!({ "runnerId": runner_id, "runnerName": runner_id, "interactive": false, "kinds": kinds })
}

/// A service runner connecting, so that a job can be sent to it by name.
async fn connect(runner: &Client, runner_id: &str, kinds: &[&str]) {
    assert_eq!(runner.post("/jobs/claim", json!({ "runnerId": runner_id, "kinds": kinds, "pinnedOnly": true, "interactive": false })).await, Value::Null);
}

fn explore_report() -> Vec<u8> {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "explore-run-1", "status": "failed", "startedAt": "2026-12-09T10:00:00.000Z", "finishedAt": "2026-12-09T10:04:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [
            { "id": "a0000000000000000000000000000000", "kind": "setup", "titlePath": ["sign in as admin"], "file": "tests/setup/admin.setup.e2e.ts", "targetId": "chromium", "status": "passed", "attempts": [] },
            { "id": "0123456789abcdef0123456789abcdef", "titlePath": [GOAL], "file": "explore", "targetId": "chromium", "status": "failed", "attempts": [] }
        ],
        "explore": {
            "goal": GOAL, "budgets": { "maxSteps": 8, "timeoutMs": 600000 }, "ended": "finished", "summary": "The cart total lags.",
            "steps": [{ "index": 1, "title": "Cart quantities", "instruction": "Change the quantities in the cart", "status": "passed",
                        "summary": "The quantities change.", "startedAt": "2026-12-09T10:00:10.000Z", "durationMs": 19470 }],
            "findings": [{ "id": "finding-1", "index": 0, "step": 1, "kind": "issue", "severity": 4, "title": "Cart total does not update",
                           "expected": "The total follows the quantity", "actual": "The total stays", "reproduction": ["Open /cart"],
                           "path": "/cart", "reportedAt": "2026-12-09T10:00:20.000Z" }]
        }
    } })
    .to_string()
    .into_bytes()
}

/// A run of a suite of the repository's own, posted by CI: what shows that the repository has one.
fn suite_report() -> Vec<u8> {
    json!({ "schemaVersion": "report-1", "run": {
        "id": "ci-run-1", "status": "passed", "startedAt": "2026-12-09T09:00:00.000Z", "finishedAt": "2026-12-09T09:01:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [{ "id": "b0000000000000000000000000000000", "titlePath": ["Cart", "adds an item"], "file": "tests/cart.e2e.ts", "targetId": "chromium",
                      "status": "passed", "attempts": [{ "index": 0, "status": "passed", "durationMs": 900, "steps": [] }] }]
    } })
    .to_string()
    .into_bytes()
}

/// An exploration of WEB claimed by a runner of today and reported: the job's id and its run's.
async fn explored(dev: &Client, runner: &Client, commit: Option<&str>) -> (i64, i64) {
    let id = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "session": "admin" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(id));
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring", "commit": commit })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    (id, posted["run"]["id"].as_i64().unwrap())
}

fn audit_details(app: &App) -> String {
    app.read(|connection| hub_app::db::query_all(connection, "SELECT detail FROM org_audit ORDER BY id", [], |row| row.get::<_, String>(0)))
        .expect("the audit log")
        .join("\n")
}

fn texts(app: &App, sql: &str) -> Vec<String> {
    app.read(|connection| hub_app::db::query_all(connection, sql, [], |row| row.get::<_, String>(0))).expect(sql)
}

fn exec(app: &App, sql: &str) {
    app.db.write(|tx| Ok(tx.execute_batch(sql)?)).expect(sql);
}

fn web_id(app: &App) -> i64 {
    app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |row| row.get(0))?)).unwrap()
}

/// The names in the core's `secret` table that hold the passwords of WEB's test accounts.
fn account_keys(app: &App) -> Vec<String> {
    texts(app, &format!("SELECT name FROM secret WHERE substr(name, 1, length('e2e-account:{0}:')) = 'e2e-account:{0}:' ORDER BY name", web_id(app)))
}

/// What a runner of today is handed as the job's environment with the claim of the exploration it queues.
async fn handed_secrets(dev: &Client, runner: &Client) -> Value {
    let id = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await["id"].as_i64().unwrap();
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    runner.post(&format!("/jobs/{id}/finish"), json!({ "error": "done looking" })).await;

    claimed["settings"]["secrets"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_account_has_a_login_people_see_and_a_password_sealed_for_it_apart_from_the_projects_secrets() {
    let Hub { app, admin, dev, runner, .. } = hub(None).await;

    // The login is shown; the password is not, nor is it one of the project's secrets.
    let settings = dev.get("/projects/WEB/settings").await;
    assert_eq!(settings["accounts"], json!([{ "name": "admin", "login": LOGIN, "hasPassword": true }]));
    assert_eq!((settings["secretNames"].clone(), settings["formerAccountSecrets"].clone()), (json!([]), json!([])));
    assert!(!settings.to_string().contains(PASSWORD), "{settings}");
    let stored = texts(&app, "SELECT accounts FROM e2e_settings");
    assert_eq!(stored, [format!(r#"[{{"name":"admin","login":"{LOGIN}"}}]"#)]);
    assert_eq!(account_keys(&app), [format!("e2e-account:{}:admin", web_id(&app))]);
    // The audit log names the account's password by the account, never its value.
    let audited = audit_details(&app);
    assert!(!audited.contains(PASSWORD), "{audited}");
    assert_eq!(texts(&app, "SELECT target_label FROM org_audit WHERE kind = 'secret.set'"), ["account admin"]);

    // The runner gets the login and the password in the variables e2e reads them from.
    let handed = handed_secrets(&dev, &runner).await;
    assert_eq!((handed["E2E_USER_ADMIN_USERNAME"].as_str(), handed["E2E_USER_ADMIN_PASSWORD"].as_str()), (Some(LOGIN), Some(PASSWORD)));

    // Only an administrator changes them.
    let (status, _) = dev.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "accounts": [] }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A new account needs a login and a password; a password e2e takes, never echoed back.
    for (lead, why) in [
        (json!({ "name": "lead", "login": "lea@example.test" }), "Type the password of the test account lead"),
        (json!({ "name": "lead", "login": " ", "password": "another long one" }), "Type the login of the test account lead"),
        (json!({ "name": "lead", "login": "lea@example.test", "password": "12345" }), "The password of the test account lead needs at least 6 characters: e2e refuses a shorter one"),
    ] {
        let accounts = json!({ "accounts": [{ "name": "admin", "login": LOGIN, "previousName": "admin" }, lead] });
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(accounts)).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, why));
    }

    // Names are sessions' names, and never two that e2e takes for one account.
    for (accounts, why) in [
        (json!([{ "name": "-admin", "login": LOGIN, "password": PASSWORD }]), "cannot name a test account"),
        (json!([{ "name": "svc-a", "login": "a", "password": PASSWORD }, { "name": "svc_a", "login": "b", "password": PASSWORD }]), "are one account to e2e"),
    ] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "accounts": accounts }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
        assert!(message.contains(why), "{message}");
    }

    // An empty password keeps the stored one: its sealed bytes stay as they were, and nothing is audited of it.
    let sealed = || texts(&app, "SELECT hex(sealed) FROM secret WHERE substr(name, 1, 12) = 'e2e-account:' ORDER BY name");
    let before = sealed();
    let kept = admin.put_json("/projects/WEB/settings", json!({ "accounts": [{ "name": "admin", "login": "ada.admin@example.test", "password": "", "previousName": "admin" }] })).await;
    assert_eq!(kept["accounts"], json!([{ "name": "admin", "login": "ada.admin@example.test", "hasPassword": true }]));
    assert_eq!(sealed(), before);
    assert_eq!(texts(&app, "SELECT target_label FROM org_audit WHERE kind LIKE 'secret.%' ORDER BY id"), ["account admin"]);
    // The plain settings' entry shows the login that changed, as the accounts are stored.
    let changed = texts(&app, "SELECT detail FROM org_audit WHERE kind = 'settings.changed' ORDER BY id DESC LIMIT 1").remove(0);
    assert!(changed.contains("ada.admin@example.test") && !changed.contains("hasPassword"), "{changed}");

    // A second account, then the two swap names: each password goes with its account.
    admin
        .put_json(
            "/projects/WEB/settings",
            json!({ "accounts": [{ "name": "admin", "login": LOGIN, "previousName": "admin" }, { "name": "lead", "login": "lea@example.test", "password": "another long one" }] }),
        )
        .await;
    let swapped = json!({ "accounts": [
        { "name": "lead", "login": LOGIN, "previousName": "admin" },
        { "name": "admin", "login": "lea@example.test", "previousName": "lead" },
    ] });
    admin.put_json("/projects/WEB/settings", swapped).await;
    let handed = handed_secrets(&dev, &runner).await;
    assert_eq!((handed["E2E_USER_LEAD_USERNAME"].as_str(), handed["E2E_USER_LEAD_PASSWORD"].as_str()), (Some(LOGIN), Some(PASSWORD)));
    assert_eq!((handed["E2E_USER_ADMIN_USERNAME"].as_str(), handed["E2E_USER_ADMIN_PASSWORD"].as_str()), (Some("lea@example.test"), Some("another long one")));

    // Without the name it was stored under an account is new, even under a stored name: it takes no
    // password, nor the one of an account removed in the same save, and an emptied login is refused.
    for (accounts, why) in [
        (json!([{ "name": "admin", "login": "new@example.test" }]), "Type the password of the test account admin"),
        (json!([{ "name": "admin", "login": "", "previousName": "admin" }]), "Type the login of the test account admin"),
    ] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "accounts": accounts }))).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, why));
    }

    // An account renamed in a save leaves nothing to a new one sent under its old name.
    let (status, message) = admin
        .refused(
            Method::PUT,
            "/projects/WEB/settings",
            Some(json!({ "accounts": [{ "name": "owner", "login": LOGIN, "previousName": "lead" }, { "name": "lead", "login": "x@example.test" }] })),
        )
        .await;
    assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "Type the password of the test account lead"));

    // A rename moves the password; a new one replaces it.
    admin.put_json("/projects/WEB/settings", json!({ "accounts": [{ "name": "owner", "login": LOGIN, "previousName": "lead" }] })).await;
    let id = web_id(&app);
    assert_eq!(account_keys(&app), [format!("e2e-account:{id}:owner")]);
    let handed = handed_secrets(&dev, &runner).await;
    assert_eq!(handed["E2E_USER_OWNER_PASSWORD"].as_str(), Some(PASSWORD));
    assert!(handed.get("E2E_USER_ADMIN_PASSWORD").is_none() && handed.get("E2E_USER_LEAD_PASSWORD").is_none(), "{handed}");

    // A secret cannot take the name of an account's variable; one removed goes, and a removed account takes its password.
    for name in ["E2E_USER_OWNER_PASSWORD", "e2e_user_x"] {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "secrets": { name: "a long enough value" } }))).await;
        assert_eq!(
            (status, message),
            (StatusCode::BAD_REQUEST, format!("{name} cannot name a secret: a runner gets the login and password of each test account in variables that start with E2E_USER_"))
        );
    }
    admin.put_json("/projects/WEB/settings", json!({ "accounts": [] })).await;
    assert_eq!(account_keys(&app), Vec::<String>::new());
    assert_eq!(texts(&app, "SELECT target_label FROM org_audit WHERE kind = 'secret.removed' ORDER BY id").last().map(String::as_str), Some("account owner"));

    // No password ever reached the audit log.
    let audited = audit_details(&app);
    assert!(!audited.contains(PASSWORD) && !audited.contains("another long one"), "{audited}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_cannot_take_the_name_of_a_property_every_javascript_object_has_but_one_stored_before_goes() {
    let Hub { app, admin, .. } = hub(None).await;

    for name in hub_mod_e2e::settings::OBJECT_PROPERTIES {
        let (status, message) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "secrets": { name: "a long enough value" } }))).await;
        assert_eq!((status, message), (StatusCode::BAD_REQUEST, format!("{name} cannot name a secret: every JavaScript object has a property of that name")));
    }
    assert_eq!(texts(&app, &format!("SELECT name FROM secret WHERE name LIKE 'e2e:{}:%'", web_id(&app))), Vec::<String>::new());
    // Only the very name: the name of a secret of letters, digits and `_` like it is taken.
    let saved = admin.put_json("/projects/WEB/settings", json!({ "secrets": { "__PROTO__": "a long enough value", "constructor_key": "a long enough value" } })).await;
    assert_eq!(saved["secretNames"], json!(["__PROTO__", "constructor_key"]));

    // One stored before this check is listed, and removed like any other.
    let key = app.config.secret_key;
    let id = web_id(&app);
    app.db.write(|tx| hub_app::secrets::set_secret(tx, &key, &format!("e2e:{id}:__proto__"), "a long enough value")).unwrap();
    let listed = admin.get("/projects/WEB/settings").await;
    assert_eq!(listed["secretNames"], json!(["__PROTO__", "__proto__", "constructor_key"]));
    let removed = admin.put_json("/projects/WEB/settings", json!({ "secrets": { "__proto__": null } })).await;
    assert_eq!(removed["secretNames"], json!(["__PROTO__", "constructor_key"]));
}

/// The test accounts of WEB as they were kept before TEAM-89: `admin` names two secrets the project
/// has, `lead` a user name secret it does not have. Written as the database held them.
fn legacy_accounts(app: &App) {
    exec(
        app,
        r#"UPDATE e2e_settings SET accounts = '[{"name":"admin","usernameSecret":"ADMIN_USER","passwordSecret":"ADMIN_PASSWORD"},{"name":"lead","usernameSecret":"LEAD_USER","passwordSecret":"LEAD_PASSWORD"}]'"#,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_that_named_two_secrets_take_their_values_once_and_the_secrets_stay_flagged() {
    let Hub { app, admin, dev, runner, .. } = hub(None).await;
    admin.put_json("/projects/WEB/settings", json!({ "accounts": [], "secrets": { "ADMIN_USER": LOGIN, "ADMIN_PASSWORD": PASSWORD, "LEAD_PASSWORD": "another long one" } })).await;
    legacy_accounts(&app);
    let audits = || texts(&app, "SELECT kind FROM org_audit").len();
    let audited = audits();

    // Reading them before writes nothing: the accounts are there, without a login or a password yet.
    let read = dev.get("/projects/WEB/settings").await;
    assert_eq!(read["accounts"], json!([{ "name": "admin", "login": "", "hasPassword": false }, { "name": "lead", "login": "", "hasPassword": false }]));
    assert!(texts(&app, "SELECT accounts FROM e2e_settings")[0].contains("usernameSecret"));
    assert_eq!(audits(), audited);

    // Once, when the module starts: the login is the user name secret's value, the password a copy.
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 1);
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 0, "nothing is left to do");
    assert_eq!(audits(), audited + 1, "one entry says so");
    let entry = texts(&app, "SELECT kind || ' ' || coalesce(actor_label, '') || ' ' || detail FROM org_audit ORDER BY id DESC LIMIT 1").remove(0);
    assert!(entry.starts_with("settings.changed Tests ") && entry.contains("accounts migrated"), "{entry}");
    assert!(!entry.contains(PASSWORD) && !entry.contains("another long one"), "{entry}");

    let settings = dev.get("/projects/WEB/settings").await;
    // `lead` keeps its password; its user name secret was gone, so it has no login and cannot sign in.
    assert_eq!(settings["accounts"], json!([{ "name": "admin", "login": LOGIN, "hasPassword": true }, { "name": "lead", "login": "", "hasPassword": true }]));
    assert_eq!(texts(&app, "SELECT accounts FROM e2e_settings"), [format!(r#"[{{"name":"admin","login":"{LOGIN}"}},{{"name":"lead","login":""}}]"#)]);
    // The old secrets stay (a suite in the repository may read them), flagged as former account secrets.
    assert_eq!(settings["secretNames"], json!(["ADMIN_PASSWORD", "ADMIN_USER", "LEAD_PASSWORD"]));
    assert_eq!(settings["formerAccountSecrets"], json!(["ADMIN_PASSWORD", "ADMIN_USER", "LEAD_PASSWORD"]));

    // The runner gets the account that can sign in, and the old secrets as before.
    let handed = handed_secrets(&dev, &runner).await;
    assert_eq!((handed["E2E_USER_ADMIN_USERNAME"].as_str(), handed["E2E_USER_ADMIN_PASSWORD"].as_str()), (Some(LOGIN), Some(PASSWORD)));
    assert!(handed.get("E2E_USER_LEAD_USERNAME").is_none() && handed.get("E2E_USER_LEAD_PASSWORD").is_none(), "{handed}");
    assert_eq!(handed["ADMIN_USER"].as_str(), Some(LOGIN));

    // The form sends the accounts back as they are: `lead` may stay without a login until one is typed.
    let back = json!([{ "name": "admin", "login": LOGIN, "previousName": "admin" }, { "name": "lead", "login": "", "previousName": "lead" }]);
    let saved = admin.put_json("/projects/WEB/settings", json!({ "ref": "develop", "accounts": back })).await;
    assert_eq!(saved["ref"], "develop");

    // An account left without a password (its secret gone) renamed onto the name of one removed in
    // the same save takes nothing of the removed one's password.
    exec(&app, &format!("DELETE FROM secret WHERE name = 'e2e-account:{}:lead'", web_id(&app)));
    let renamed = admin.put_json("/projects/WEB/settings", json!({ "accounts": [{ "name": "admin", "login": "lea@example.test", "previousName": "lead" }] })).await;
    assert_eq!(renamed["accounts"], json!([{ "name": "admin", "login": "lea@example.test", "hasPassword": false }]));
    assert_eq!(account_keys(&app), Vec::<String>::new());
    assert!(handed_secrets(&dev, &runner).await.get("E2E_USER_ADMIN_PASSWORD").is_none());
    // Removing a former account secret takes its flag with it.
    let removed = admin.put_json("/projects/WEB/settings", json!({ "secrets": { "ADMIN_USER": null } })).await;
    assert_eq!(removed["formerAccountSecrets"], json!(["ADMIN_PASSWORD", "LEAD_PASSWORD"]));
    assert_eq!(texts(&app, "SELECT name FROM e2e_former_account_secret ORDER BY name"), ["ADMIN_PASSWORD", "LEAD_PASSWORD"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_of_the_old_shape_missed_at_start_are_turned_at_a_save_or_a_claim_and_an_odd_entry_is_left_out() {
    let Hub { app, admin, dev, runner, .. } = hub(None).await;
    admin.put_json("/projects/WEB/settings", json!({ "accounts": [], "secrets": { "ADMIN_USER": LOGIN, "ADMIN_PASSWORD": PASSWORD } })).await;

    // A claim turns them first, in its own transaction, and hands the account.
    legacy_accounts(&app);
    let handed = handed_secrets(&dev, &runner).await;
    assert_eq!(handed["E2E_USER_ADMIN_PASSWORD"].as_str(), Some(PASSWORD));
    assert!(!texts(&app, "SELECT accounts FROM e2e_settings")[0].contains("usernameSecret"));

    // So does a save of anything else.
    let reset = "DELETE FROM secret WHERE substr(name, 1, 12) = 'e2e-account:'; DELETE FROM e2e_former_account_secret;";
    exec(&app, reset);
    legacy_accounts(&app);
    admin.put_json("/projects/WEB/settings", json!({ "ref": "develop" })).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["accounts"][0], json!({ "name": "admin", "login": LOGIN, "hasPassword": true }));

    // And a save from a form that read them before: the login it sends empty is the one the save just
    // took from the user name secret; `lead`, whose secrets are gone, stays without one.
    exec(&app, reset);
    legacy_accounts(&app);
    let back = json!([{ "name": "admin", "login": "", "previousName": "admin" }, { "name": "lead", "login": "", "previousName": "lead" }]);
    let saved = admin.put_json("/projects/WEB/settings", json!({ "ref": "develop", "accounts": back })).await;
    assert_eq!(
        saved["accounts"],
        json!([{ "name": "admin", "login": LOGIN, "hasPassword": true }, { "name": "lead", "login": "", "hasPassword": false }])
    );

    // A secret that is there but cannot be opened (another instance key) turns nothing: the project
    // keeps the old shape, and a save fails, until the key is right again.
    exec(&app, reset);
    let sealed = texts(&app, "SELECT hex(sealed) FROM secret WHERE substr(name, -11) = ':ADMIN_USER'").remove(0);
    exec(&app, "UPDATE secret SET sealed = x'00' WHERE substr(name, -11) = ':ADMIN_USER';");
    legacy_accounts(&app);
    let (status, _) = admin.refused(Method::PUT, "/projects/WEB/settings", Some(json!({ "ref": "main" }))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 0);
    assert!(texts(&app, "SELECT accounts FROM e2e_settings")[0].contains(r#""usernameSecret":"ADMIN_USER""#));
    assert_eq!(texts(&app, "SELECT name FROM e2e_former_account_secret"), Vec::<String>::new());
    exec(&app, &format!("UPDATE secret SET sealed = x'{sealed}' WHERE substr(name, -11) = ':ADMIN_USER';"));
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 1);
    assert_eq!(dev.get("/projects/WEB/settings").await["accounts"][0], json!({ "name": "admin", "login": LOGIN, "hasPassword": true }));

    // An entry that is neither shape is left out, and the others are still read; reading writes nothing.
    exec(&app, r#"UPDATE e2e_settings SET accounts = '[{"name":"admin","login":"ada@example.test"},{"name":7},"x"]'"#);
    assert_eq!(dev.get("/projects/WEB/settings").await["accounts"], json!([{ "name": "admin", "login": LOGIN, "hasPassword": true }]));
    assert!(texts(&app, "SELECT accounts FROM e2e_settings")[0].contains(r#""x""#));

    // A password e2e would refuse (under 6 characters) is not copied: the account asks for one, and
    // the runner gets nothing of it.
    exec(&app, reset);
    admin.put_json("/projects/WEB/settings", json!({ "secrets": { "ADMIN_PASSWORD": "abc" } })).await;
    legacy_accounts(&app);
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 1);
    assert_eq!(dev.get("/projects/WEB/settings").await["accounts"][0], json!({ "name": "admin", "login": LOGIN, "hasPassword": false }));
    let handed = handed_secrets(&dev, &runner).await;
    assert!(handed.get("E2E_USER_ADMIN_PASSWORD").is_none() && handed.get("E2E_USER_ADMIN_USERNAME").is_none(), "{handed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_with_only_an_app_explores_on_a_runner_that_makes_its_own_suite_and_nothing_else_runs() {
    let Hub { dev, runner, .. } = hub(None).await;

    // Without a repository there is nothing to run or list.
    for kind in ["run", "list"] {
        let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": kind }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{kind}");
        assert!(message.starts_with("This project has no repository to test"), "{message}");
    }

    // An exploration has no repository, ref or commit; a ref asked for is no ref.
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL, "ref": "main" })).await;
    let id = job["id"].as_i64().unwrap();
    assert_eq!((job["repo"].as_str(), job["ref"].as_str(), job["branch"].clone(), job["appUrl"].as_str()), (Some(""), Some(""), Value::Null, Some(APP_URL)));

    // A runner from before is never handed it, nor can it be sent to one by name.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    connect(&runner, "older-service", &BEFORE).await;
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "onRunner": "older-service" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("it cannot test this project without an e2e suite in its repository"), "{message}");

    // A runner of today gets it with team-hub's suite and nothing to clone with, though nobody sits at it.
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert!(claimed.get("credentials").is_none(), "{claimed:#}");
    assert_eq!(claimed["scaffold"]["folder"], "e2e");
    let paths: Vec<&str> = claimed["scaffold"]["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["package.json", "e2e.config.ts", "tests/setup/admin.setup.e2e.ts", "README.md", ".gitignore"]);
    let config = claimed["scaffold"]["files"][1]["content"].as_str().unwrap();
    assert!(config.contains("\"admin\": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD]"), "{config}");
    // The account goes to the runner as the job's environment, as secrets do; never into the suite's files.
    assert_eq!(claimed["settings"]["secrets"]["E2E_USER_ADMIN_USERNAME"], LOGIN);
    assert_eq!(claimed["settings"]["secrets"]["E2E_USER_ADMIN_PASSWORD"], PASSWORD);
    assert!(!claimed["scaffold"].to_string().contains(PASSWORD) && !claimed["scaffold"].to_string().contains(LOGIN));

    // Its report becomes a run with no branch or commit.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "exploring" })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");
    let run = runner.get(&format!("/runs/{}", posted["run"]["id"])).await;
    assert_eq!((run["run"]["branch"].clone(), run["run"]["commit"].clone()), (Value::Null, Value::Null), "{run:#}");

    // Tests made from it would go to a repository as a pull request: there is none.
    let run_id = posted["run"]["id"].as_i64().unwrap();
    assert_eq!(dev.get(&format!("/runs/{run_id}/scenarios")).await["hasRepository"], false);
    let (status, message) = dev.refused(Method::POST, &format!("/runs/{run_id}/scenarios"), Some(json!({ "steps": [1], "findings": [] }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(message.starts_with("Tests made from an exploration go to the project's repository as a pull request, and this project has none"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_of_a_repository_not_known_to_have_a_suite_waits_for_a_runner_that_makes_one() {
    let Hub { app, dev, runner, .. } = hub(Some("acme/shop")).await;

    let first = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!((first["repo"].as_str(), first["ref"].as_str()), (Some("acme/shop"), Some("main")));
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], first["id"]);
    // It clones the repository as any job does, and has the scaffold for when there is no suite there.
    assert_eq!(claimed["credentials"]["githubToken"], "ghs_acme/shop");
    assert_eq!(claimed["scaffold"]["folder"], "e2e");

    // Nor does an exploration that succeeded in team-hub's own suite.
    let explored = app_job(&app, "succeeded", 1);
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null, "after job {explored}");
    dev.post(&format!("/jobs/{}/cancel", next["id"]), json!({})).await;

    // Nor does a report posted by CI: it names no repository.
    let (status, posted) = dev.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), suite_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    dev.post(&format!("/jobs/{}/cancel", next["id"]), json!({})).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);

    // A run job of the repository that reported its suite's tests shows it has one, even one that
    // failed afterwards: a runner from before takes the next exploration.
    let run = dev.post("/projects/WEB/jobs", json!({ "kind": "run" })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(run));
    runner.patch(&format!("/jobs/{run}"), json!({ "state": "running", "step": "running", "commit": COMMIT })).await;
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={run}"), Some("application/json"), suite_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{run}/finish"), json!({ "error": "uploading the videos failed: 507" })).await["state"], "failed");
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let second = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], second["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_suite_known_in_one_repository_says_nothing_of_another_the_project_is_pointed_at() {
    let Hub { app, admin, dev, runner, .. } = hub(Some("acme/shop")).await;

    // acme/shop has a suite: a runner from before takes its exploration.
    app_job(&app, "succeeded", 0);
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let first = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], first["id"]);

    // The project now tests another repository, with no suite anyone has seen: only a runner that
    // makes a suite of its own takes its exploration, and a runner from before cannot be named for it.
    connect_repo(&app, "WEB", "acme/laravel-shop");
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/laravel-shop" })).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);
    let second = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(second["repo"], "acme/laravel-shop");
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], second["id"]);
    connect(&runner, "older-service", &BEFORE).await;
    let (status, message) = dev.refused(Method::POST, "/projects/WEB/jobs", Some(json!({ "kind": "explore", "goal": GOAL, "onRunner": "older-service" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
    assert!(message.contains("cannot test this project without an e2e suite in its repository"), "{message}");

    // Back on acme/shop (as GitHub writes it, in any case), its suite is known again.
    admin.put_json("/projects/WEB/settings", json!({ "repo": "Acme/Shop" })).await;
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_that_succeeded_in_the_repositorys_own_suite_shows_it_has_one() {
    let Hub { app, dev, runner, .. } = hub(Some("acme/shop")).await;

    // As every job that succeeded before TEAM-24 did.
    app_job(&app, "succeeded", 0);
    let job = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], job["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_whose_runner_found_the_repositorys_suite_after_all_shows_it_has_one() {
    let Hub { dev, runner, .. } = hub(Some("acme/shop")).await;

    // Nothing shows acme/shop has a suite: only a runner that makes one of its own explores it.
    let id = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await["id"].as_i64().unwrap();
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    assert_eq!(runner.post("/jobs/claim", claim("cloud", &TODAY)).await["job"]["id"], json!(id));

    // It found the repository's suite and explores in it (TEAM-63), as it says with each step.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "installing", "commit": COMMIT, "repoSuite": true })).await;
    runner.patch(&format!("/jobs/{id}"), json!({ "step": "exploring", "repoSuite": true })).await;
    // Not yet a sign: the job has not succeeded.
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], true);
    let (status, posted) = runner.send_raw(Method::POST, &format!("/projects/WEB/runs?job={id}"), Some("application/json"), explore_report()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    // Now it is: a runner from before takes the next exploration.
    assert_eq!(dev.get("/projects/WEB/settings").await["mayNeedOwnSuite"], false);
    let next = dev.post("/projects/WEB/jobs", json!({ "kind": "explore", "goal": GOAL })).await;
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await["job"]["id"], next["id"]);
}

/// An exploration of WEB's repository in the database, in `state`, done in the runner's own suite
/// (`own_suite` 1) or the repository's (0): its id.
fn app_job(app: &App, state: &str, own_suite: i64) -> i64 {
    app.db
        .write(|tx| {
            tx.execute(
                "INSERT INTO e2e_job (project_id, state, repo, git_ref, video, trace, requested_by, created_at, kind, goal, own_suite)
                 SELECT id, ?1, 'acme/shop', 'main', 'on', 'on', 1, '2026-12-01T00:00:00.000Z', 'explore', 'Explore', ?2 FROM project WHERE key = 'WEB'",
                rusqlite::params![state, own_suite],
            )?;

            Ok(tx.last_insert_rowid())
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn tests_verified_in_team_hubs_suite_bring_it_into_the_repository_with_them() {
    let Hub { app, host, admin, dev, runner } = hub(Some("acme/shop")).await;
    let (_, run) = explored(&dev, &runner, Some(COMMIT)).await;
    assert_eq!(dev.get(&format!("/runs/{run}/scenarios")).await["hasRepository"], true);

    let started = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1], "findings": ["finding-1"] })).await;
    let id = started["job"]["id"].as_i64().unwrap();
    // The verification opens the app the exploration explored.
    assert_eq!(started["job"]["appUrl"], APP_URL);

    // Nothing shows the repository has a suite: a runner from before does not get it.
    assert_eq!(runner.post("/jobs/claim", claim("older", &BEFORE)).await, Value::Null);
    let claimed = runner.post("/jobs/claim", claim("cloud", &TODAY)).await;
    assert_eq!(claimed["job"]["id"], json!(id));
    assert_eq!(claimed["scaffold"]["folder"], "e2e");
    let config = claimed["scaffold"]["files"][1]["content"].as_str().unwrap();
    assert!(config.contains("tests: [\"tests/**/*.e2e.ts\"],"), "the tests' folder is one the config finds: {config}");

    // The job keeps the accounts as they are stored, name and login, never a password (TEAM-89).
    let kept = texts(&app, &format!("SELECT scaffold_accounts FROM e2e_job WHERE id = {id}"));
    assert_eq!(kept, [format!(r#"[{{"name":"admin","login":"{LOGIN}"}}]"#)]);
    // One claimed before TEAM-89 kept the names of the account's secrets: it is read all the same.
    exec(&app, &format!(r#"UPDATE e2e_job SET scaffold_accounts = '[{{"name":"admin","usernameSecret":"ADMIN_USER","passwordSecret":"ADMIN_PASSWORD"}}]' WHERE id = {id}"#));

    // The project's settings change while the job runs: it keeps the suite its runner was handed,
    // in its folder and with its accounts, and its pull request adds that one (TEAM-63).
    admin.put_json("/projects/WEB/settings", json!({ "directory": "qa", "accounts": [] })).await;

    // The runner found no suite and verified the tests in team-hub's, in e2e/.
    runner.patch(&format!("/jobs/{id}"), json!({ "state": "running", "step": "verifying", "commit": COMMIT })).await;
    let report = json!({ "schemaVersion": "report-1", "run": {
        "id": "verify-1", "status": "failed", "startedAt": "2026-12-09T11:00:00.000Z", "finishedAt": "2026-12-09T11:02:00.000Z",
        "runner": { "name": "e2e", "version": "0.26.1" }, "serialGroups": [], "errors": [],
        "results": [
            { "id": "c0000000000000000000000000000000", "titlePath": ["Cart quantities"], "file": format!("tests/exploration-{run}.e2e.ts"), "targetId": "chromium", "status": "passed",
              "attempts": [{ "index": 0, "status": "passed", "durationMs": 900, "steps": [] }] },
            { "id": "d0000000000000000000000000000000", "titlePath": ["Cart total does not update"], "file": format!("tests/exploration-{run}.bugbash.e2e.ts"), "targetId": "chromium",
              "status": "failed", "attempts": [{ "index": 0, "status": "failed", "durationMs": 900, "steps": [], "error": { "code": "ASSERTION_FAILED", "message": "the total stays" } }] }
        ]
    } });
    // Only into the folder the claim handed: the suite's files replace nothing of the repository's elsewhere.
    for elsewhere in ["", "apps/web", "qa"] {
        let path = format!("/jobs/{id}/scenarios-report?suite={elsewhere}&scaffold=1");
        let (status, refused) = runner.send_raw(Method::POST, &path, Some("application/json"), report.to_string().into_bytes()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{elsewhere}: {refused}");
        assert_eq!(refused["error"]["message"], "team-hub's own suite goes into the folder its job was handed, and the runner named another");
    }
    let (status, verified) = runner.send_raw(Method::POST, &format!("/jobs/{id}/scenarios-report?suite=e2e&scaffold=1"), Some("application/json"), report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::OK, "{verified}");
    assert_eq!(runner.post(&format!("/jobs/{id}/finish"), json!({})).await["state"], "succeeded");

    // The pull request adds the suite first, then the tests in it. It is opened in the background
    // of the request that ended the job (TEAM-63).
    let mut opened = Vec::new();
    for _ in 0..200 {
        opened = host.opened.lock().unwrap().clone();
        if !opened.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(opened.len(), 1);
    let request = &opened[0].1;
    let paths: Vec<&str> = request.files.iter().map(|(path, _)| path.as_str()).collect();
    let (regression, repro) = (format!("e2e/tests/exploration-{run}.e2e.ts"), format!("e2e/tests/exploration-{run}.bugbash.e2e.ts"));
    assert_eq!(
        paths,
        ["e2e/package.json", "e2e/e2e.config.ts", "e2e/tests/setup/admin.setup.e2e.ts", "e2e/README.md", "e2e/.gitignore", regression.as_str(), repro.as_str()]
    );
    assert!(request.files.iter().all(|(_, content)| !content.contains(PASSWORD) && !content.contains(LOGIN)));
    let config = &request.files.iter().find(|(path, _)| path == "e2e/e2e.config.ts").unwrap().1;
    assert!(config.contains("\"admin\": [process.env.E2E_USER_ADMIN_USERNAME, process.env.E2E_USER_ADMIN_PASSWORD]"), "{config}");
    assert!(request.body.contains("### A new e2e suite (`e2e`)"), "{}", request.body);
    assert!(request.body.contains("npm install\nnpx e2e-web install chromium\nnpx e2e run"), "{}", request.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exploration_from_before_the_project_had_a_repository_makes_tests_for_the_settings_branch() {
    let Hub { app, admin, dev, runner, .. } = hub(None).await;
    let (_, run) = explored(&dev, &runner, None).await;

    connect_repo(&app, "WEB", "acme/shop");
    admin.put_json("/projects/WEB/settings", json!({ "repo": "acme/shop", "ref": "develop" })).await;

    let started = dev.post(&format!("/runs/{run}/scenarios"), json!({ "steps": [1], "findings": [] })).await;
    assert_eq!((started["job"]["repo"].as_str(), started["job"]["ref"].as_str(), started["job"]["branch"].as_str()), (Some("acme/shop"), Some("develop"), Some("develop")));
}
