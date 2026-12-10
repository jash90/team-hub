//! The step library of a project (TEAM-84, `docs/e2e-jobs.md` → "The step library"): steps of an
//! exploration saved without duplicates, each change a version, the built-in login step, and no
//! secret's value ever in a step.

mod common;

use axum::http::{Method, StatusCode};
use common::{member, person, person_in, project, test_app, Client};
use hub_app::access::project_access;
use hub_app::services::projects::delete_project;
use hub_app::App;
use hub_core::{ProjectRole, Role};
use hub_mod_e2e::library::{SIGN_IN_INSTRUCTION, SIGN_IN_TITLE, UPLOAD_INSTRUCTION, UPLOAD_TITLE};
use serde_json::{json, Value};

/// An exploration whose steps 1 and 4 passed, 2 failed, 3 was blocked and 5 ran out of actions.
const EXPLORATION: &str = include_str!("fixtures/report-explore-findings.json");
/// A run of the suite: no exploration.
const SUITE_RUN: &str = include_str!("fixtures/report-real.trimmed.json");
/// A password of the project, and an account's login and password.
const PASSWORD: &str = "Tajne-Haslo-42";
const USERNAME: &str = "owner@example.com";
const OWNER_PASSWORD: &str = "Inne-Haslo-77";

struct Hub {
    app: App,
    admin: Client,
    dev: Client,
    viewer: Client,
    run_id: i64,
}

/// Project WEB with three secrets, a test account and the exploration of `EXPLORATION` posted; an
/// administrator, a member and a viewer. The account `owner` named two of the secrets before TEAM-89
/// and has its own login and password since: the secrets stay, holding the same values.
async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let dev = person(&app, "Daria Dev", Role::Member);
    let viewer = person(&app, "Wanda Viewer", Role::Member);
    project(&app, &admin, "WEB", false);
    member(&app, &admin, "WEB", &viewer, ProjectRole::Viewer);
    admin
        .put_json(
            "/projects/WEB/settings",
            json!({
                "secrets": { "SHOP_PASSWORD": PASSWORD, "OWNER_USER": USERNAME, "OWNER_PASSWORD": OWNER_PASSWORD },
            }),
        )
        .await;
    app.db
        .write(|tx| Ok(tx.execute(r#"UPDATE e2e_settings SET accounts = '[{"name":"owner","usernameSecret":"OWNER_USER","passwordSecret":"OWNER_PASSWORD"}]'"#, [])?))
        .unwrap();
    assert_eq!(hub_mod_e2e::settings::migrate_all_accounts(&app).unwrap(), 1);

    let run_id = post_run(&dev, EXPLORATION).await;

    Hub { app, admin, dev, viewer, run_id }
}

async fn post_run(who: &Client, report: &str) -> i64 {
    let (status, posted) = who.send_raw(Method::POST, "/projects/WEB/runs", Some("application/json"), report.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{posted}");

    posted["run"]["id"].as_i64().expect("a run")
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

/// Every text the library's tables and the events about it hold, joined.
fn stored_text(app: &App) -> String {
    app.read(|connection| {
        Ok(connection.query_row(
            "SELECT coalesce((SELECT group_concat(title || ' ' || instruction, ' ') FROM e2e_library_step), '')
                 || coalesce((SELECT group_concat(title || ' ' || instruction, ' ') FROM e2e_library_step_revision), '')
                 || coalesce((SELECT group_concat(payload, ' ') FROM event WHERE kind = 'e2e.library'), '')",
            [],
            |row| row.get(0),
        )?)
    })
    .unwrap()
}

fn library_steps(library: &Value) -> Vec<Value> {
    library["steps"].as_array().cloned().unwrap_or_default()
}

fn kinds(library: &Value) -> Vec<String> {
    library_steps(library).iter().map(|step| step["kind"].as_str().unwrap_or("").to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_of_an_exploration_are_saved_as_decided_and_found_again_as_duplicates() {
    let Hub { app, dev, viewer, run_id, .. } = hub().await;
    let save = format!("/runs/{run_id}/library-steps");

    // Only the built-in steps at first; the step of the exploration that signs in is offered the login step.
    let library = viewer.get("/projects/WEB/library/steps").await;
    assert_eq!(kinds(&library), vec!["sign_in", "upload"]);
    assert_eq!(library["canEdit"], json!(false));
    assert_eq!(library["secretNames"], json!(["OWNER_PASSWORD", "OWNER_USER", "SHOP_PASSWORD"]));
    let login_id = library["steps"][0]["id"].as_i64().unwrap();
    let candidates = json!([
        { "title": "Cart quantities", "instruction": "Change the quantities in the cart and watch the total" },
        { "title": "Saved account", "instruction": "Sign in with the saved test account" },
    ]);
    let similar = dev.post("/projects/WEB/library/steps/similar", candidates.clone()).await;
    assert_eq!(similar[0], json!({ "matches": [], "signIn": null, "alikeInRequest": [] }));
    assert_eq!(similar[1]["alikeInRequest"], json!([]));
    assert_eq!(similar[1]["matches"], json!([]));
    assert_eq!(similar[1]["signIn"]["stepId"].as_i64(), Some(login_id));

    // Steps 1 and 4 (they passed) become steps of their own, each with where it came from.
    let saved = dev.post(&save, json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 4, "decision": "new" }])).await;
    assert_eq!(saved["notices"], json!([]));
    let ids: Vec<i64> = saved["saved"].as_array().unwrap().iter().map(|one| one["stepId"].as_i64().unwrap()).collect();
    assert_eq!(saved["saved"][0]["decision"], json!("new"));
    let cart = dev.get(&format!("/library/steps/{}", ids[0])).await;
    assert_eq!(
        (cart["kind"].clone(), cart["title"].clone(), cart["instruction"].clone(), cart["version"].clone(), cart["sourceRunId"].clone(), cart["sourceStepIndex"].clone()),
        (json!("act"), json!("Cart quantities"), json!("Change the quantities in the cart and watch the total"), json!(1), json!(run_id), json!(1))
    );
    assert_eq!(cart["updatedBy"], json!("Daria Dev"));
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step_revision"), 4);

    // Looked for again, the same step (worded a little differently) is found, the others are not.
    let similar = dev
        .post(
            "/projects/WEB/library/steps/similar",
            json!([{ "title": "Quantities in the cart", "instruction": "Change the quantities in the cart and check the total" }, { "title": "Discount code", "instruction": "Apply the code WELCOME10 at the cart" }]),
        )
        .await;
    assert_eq!(similar[0]["matches"].as_array().map(Vec::len), Some(1), "{similar}");
    assert_eq!(similar[0]["matches"][0]["stepId"].as_i64(), Some(ids[0]));
    assert!(similar[0]["matches"][0]["score"].as_f64().unwrap() >= 0.55);
    assert_eq!(similar[1]["matches"], json!([]));

    // Using a step the library has adds nothing; merging writes a new version of it with the text given.
    let used = dev.post(&save, json!([{ "stepIndex": 1, "decision": "existing", "targetStepId": ids[0] }])).await;
    assert_eq!(used["saved"], json!([{ "stepIndex": 1, "decision": "existing", "stepId": ids[0] }]));
    let merged = dev
        .post(&save, json!([{ "stepIndex": 1, "decision": "merge", "targetStepId": ids[0], "title": "Cart quantities", "instruction": "Change the quantities in the cart and check the total updates" }]))
        .await;
    assert_eq!(merged["saved"][0]["stepId"].as_i64(), Some(ids[0]));
    let cart = dev.get(&format!("/library/steps/{}", ids[0])).await;
    assert_eq!((cart["version"].clone(), cart["instruction"].clone()), (json!(2), json!("Change the quantities in the cart and check the total updates")));
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), 4);

    // The login step can be the step used for a step that signs in.
    let used = dev.post(&save, json!([{ "stepIndex": 4, "decision": "existing", "targetStepId": login_id }])).await;
    assert_eq!(used["saved"][0]["stepId"].as_i64(), Some(login_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_cannot_be_saved_saves_none_of_the_others() {
    let Hub { app, admin, dev, run_id, .. } = hub().await;
    let save = format!("/runs/{run_id}/library-steps");
    dev.get("/projects/WEB/library/steps").await;
    let before = count(&app, "SELECT count(*) FROM e2e_library_step");
    let refused = |body: Value| {
        let dev = dev.clone();
        let save = save.clone();
        async move { dev.refused(Method::POST, &save, Some(body)).await }
    };

    // A step of another project's library, one that is not there, and none at all.
    project(&app, &admin, "APP", false);
    let other = admin.post("/projects/APP/library/steps", json!({ "title": "Elsewhere", "instruction": "A step of another project" })).await["step"]["id"].as_i64().unwrap();
    for target in [json!(other), json!(999_999), Value::Null] {
        let (status, message) = refused(json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 4, "decision": "existing", "targetStepId": target }])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
    }

    // A step that did not pass, one the exploration does not have, one chosen twice, a merge without its text, nothing.
    for (body, said) in [
        (json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 2, "decision": "new" }]), "Only a step that passed is saved to the library"),
        (json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 9, "decision": "new" }]), "The exploration has no step 9"),
        (json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 1, "decision": "new" }]), "Step 1 is chosen twice"),
        (json!([{ "stepIndex": 4, "decision": "new" }, { "stepIndex": 1, "decision": "merge", "targetStepId": other }]), "That step is not in the library of this project"),
        (json!([]), "Pick at least one step to save to the library"),
    ] {
        let (status, message) = refused(body).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, said));
    }

    // WEB's library holds what it held (its built-in steps), APP's its own three steps.
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step WHERE project_id = (SELECT id FROM project WHERE key = 'WEB')"), 2);
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), before + 3);

    // A run of the suite is no exploration, also when it carries the record of one (the framework
    // explored beside its tests, `model::IS_EXPLORATION`).
    let mut with_record: Value = serde_json::from_str(SUITE_RUN).unwrap();
    with_record["run"]["id"] = json!("019b0a3e-2f10-7c41-8a6e-5d7f3c2b0bbb");
    with_record["run"]["explore"] = serde_json::from_str::<Value>(EXPLORATION).unwrap()["run"]["explore"].clone();
    for report in [SUITE_RUN.to_string(), with_record.to_string()] {
        let suite = post_run(&dev, &report).await;
        let (status, message) = dev.refused(Method::POST, &format!("/runs/{suite}/library-steps"), Some(json!([{ "stepIndex": 1, "decision": "new" }]))).await;
        assert_eq!((status, message.as_str()), (StatusCode::BAD_REQUEST, "This run is no exploration: the library takes the steps of an exploration"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_s_value_is_never_stored_in_a_step_nor_sent_back() {
    let Hub { app, dev, run_id, .. } = hub().await;

    let created = dev
        .post(
            "/projects/WEB/library/steps",
            json!({
                "title": format!("Pay with {PASSWORD}"),
                "instruction": format!("Sign in as {USERNAME}, type {} and <secret:OWNER_PASSWORD>, then {{{{MISSING}}}} and {{{{OWNER_USER}}}}, then {OWNER_PASSWORD}", PASSWORD.to_uppercase()),
            }),
        )
        .await;
    let step = &created["step"];
    assert_eq!(step["title"], json!("Pay with {{SHOP_PASSWORD}}"));
    // The login stays plain, though the secret the account named before TEAM-89 still holds it: it is
    // no secret to hide (the login step signs in with it). The account's password typed in is written
    // as e2e redacts it, and the login step is suggested.
    assert_eq!(
        step["instruction"],
        json!(format!("Sign in as {USERNAME}, type {{{{SHOP_PASSWORD}}}} and {{{{OWNER_PASSWORD}}}}, then {{{{MISSING}}}} and {{{{OWNER_USER}}}}, then <secret:owner.password>"))
    );
    assert_eq!(
        created["notices"],
        json!([
            { "kind": "secret_value", "name": "SHOP_PASSWORD", "stepIndex": null },
            { "kind": "secret_marker", "name": "OWNER_PASSWORD", "stepIndex": null },
            { "kind": "sign_in", "name": "owner", "stepIndex": null },
            { "kind": "unknown_secret", "name": "MISSING", "stepIndex": null },
        ])
    );
    assert!(!created.to_string().to_lowercase().contains(&PASSWORD.to_lowercase()), "{created}");
    assert!(!created.to_string().contains(OWNER_PASSWORD), "{created}");

    // A change and a merge from an exploration take it out the same way.
    let id = step["id"].as_i64().unwrap();
    let changed = dev.put_json(&format!("/library/steps/{id}"), json!({ "title": "Pay", "instruction": format!("Type {PASSWORD} at the checkout") })).await;
    assert_eq!(changed["step"]["instruction"], json!("Type {{SHOP_PASSWORD}} at the checkout"));
    let merged = dev
        .post(
            &format!("/runs/{run_id}/library-steps"),
            json!([{ "stepIndex": 4, "decision": "merge", "targetStepId": id, "title": "Pay", "instruction": format!("Walk the checkout and pay with {PASSWORD}") }]),
        )
        .await;
    assert_eq!(merged["notices"], json!([{ "kind": "secret_value", "name": "SHOP_PASSWORD", "stepIndex": 4 }]));
    assert!(!merged.to_string().contains(PASSWORD));

    let stored = stored_text(&app);
    assert!(stored.contains("{{SHOP_PASSWORD}}") && stored.contains(USERNAME), "{stored}");
    assert!(!stored.to_lowercase().contains(&PASSWORD.to_lowercase()), "a step, a version or an event holds the password: {stored}");
    let revisions = dev.get(&format!("/library/steps/{id}/revisions")).await;
    assert!(!revisions.to_string().contains(PASSWORD));
}

/// The exploration of `EXPLORATION` under another run id, with step 1's own text holding a
/// password e2e redacted (`<secret:NAME>`), the plain value of a project secret, and an
/// account's password as e2e writes one.
fn exploration_with_secrets() -> String {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!("019b0a3e-2f10-7c41-8a6e-5d7f3c2b0aaa");
    let step = &mut report["run"]["explore"]["steps"][0];
    step["title"] = json!(format!("Pay with {PASSWORD}"));
    step["instruction"] = json!(format!("Type <secret:SHOP_PASSWORD> then {PASSWORD} as {USERNAME}, then <secret:owner.password>"));

    report.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_saved_as_new_from_an_exploration_names_its_secrets_and_holds_no_value() {
    let Hub { app, dev, .. } = hub().await;
    let run_id = post_run(&dev, &exploration_with_secrets()).await;

    let saved = dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    assert_eq!(
        saved["notices"],
        json!([
            { "kind": "secret_value", "name": "SHOP_PASSWORD", "stepIndex": 1 },
            { "kind": "secret_marker", "name": "SHOP_PASSWORD", "stepIndex": 1 },
            { "kind": "sign_in", "name": "owner", "stepIndex": 1 },
        ])
    );
    assert!(!saved.to_string().contains(PASSWORD), "{saved}");

    let step = dev.get(&format!("/library/steps/{}", saved["saved"][0]["stepId"])).await;
    assert_eq!(step["title"], json!("Pay with {{SHOP_PASSWORD}}"));
    // The user name stays plain; an account's password is left for the login step, which the notice suggests.
    assert_eq!(step["instruction"], json!(format!("Type {{{{SHOP_PASSWORD}}}} then {{{{SHOP_PASSWORD}}}} as {USERNAME}, then <secret:owner.password>")));
    assert!(!stored_text(&app).to_lowercase().contains(&PASSWORD.to_lowercase()));
}

/// The exploration of `EXPLORATION` under run id `run`, with steps 1 and 4 (both passed) changed by `change`.
fn exploration_changed(run: &str, change: impl FnOnce(&mut Value)) -> String {
    let mut report: Value = serde_json::from_str(EXPLORATION).unwrap();
    report["run"]["id"] = json!(run);
    change(&mut report["run"]["explore"]["steps"]);

    report.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_an_exploration_repeats_or_two_people_save_at_once_is_saved_once() {
    let Hub { app, dev, admin, .. } = hub().await;
    // Steps 1 and 4 say the same, but for case and punctuation.
    let run_id = post_run(
        &dev,
        &exploration_changed("019b0a3e-2f10-7c41-8a6e-5d7f3c2b0ccc", |steps| {
            steps[0]["title"] = json!("Open the cart");
            steps[0]["instruction"] = json!("Open the cart from the header");
            steps[3]["title"] = json!("open the cart!");
            steps[3]["instruction"] = json!("Open the cart, from the header.");
        }),
    )
    .await;
    let save = format!("/runs/{run_id}/library-steps");

    let saved = dev.post(&save, json!([{ "stepIndex": 1, "decision": "new" }, { "stepIndex": 4, "decision": "new" }])).await;
    let first = saved["saved"][0]["stepId"].as_i64().unwrap();
    assert_eq!(saved["saved"], json!([{ "stepIndex": 1, "decision": "new", "stepId": first }, { "stepIndex": 4, "decision": "existing", "stepId": first }]));
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step WHERE kind = 'act'"), 1);

    // Another person, whose dialog asked before that save, saves step 1 as new too: it is that step.
    let again = admin.post(&save, json!([{ "stepIndex": 1, "decision": "new" }])).await;
    assert_eq!(again["saved"], json!([{ "stepIndex": 1, "decision": "existing", "stepId": first }]));
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step WHERE kind = 'act'"), 1);
    assert_eq!(count(&app, &format!("SELECT version FROM e2e_library_step WHERE id = {first}")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_made_from_an_instruction_holds_no_part_of_a_secret_s_value() {
    let Hub { app, dev, .. } = hub().await;
    // No title, and the password crosses the 200th character of the instruction's first line.
    let instruction = format!("{}{PASSWORD} at the checkout", "x".repeat(194));
    let run_id = post_run(
        &dev,
        &exploration_changed("019b0a3e-2f10-7c41-8a6e-5d7f3c2b0ddd", |steps| {
            steps[0]["title"] = json!("");
            steps[0]["instruction"] = json!(instruction);
        }),
    )
    .await;

    let saved = dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    let step = dev.get(&format!("/library/steps/{}", saved["saved"][0]["stepId"])).await;
    assert_eq!(step["title"], json!("x".repeat(194)));
    assert_eq!(step["instruction"], json!(format!("{}{{{{SHOP_PASSWORD}}}} at the checkout", "x".repeat(194))));
    assert!(!stored_text(&app).contains(&PASSWORD[..7]), "a part of the password is stored");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_to_be_deleted_lists_its_library_without_writing_the_login_step() {
    let Hub { app, dev, .. } = hub().await;
    app.db.write(|tx| Ok(tx.execute("UPDATE organization SET delete_after = '2099-01-01T00:00:00.000Z' WHERE id = 1", [])?)).unwrap();

    assert_eq!(kinds(&dev.get("/projects/WEB/library/steps").await), Vec::<String>::new());
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_change_is_a_version_and_an_old_one_comes_back_as_the_newest() {
    let Hub { dev, admin, .. } = hub().await;
    let id = dev.post("/projects/WEB/library/steps", json!({ "title": "Checkout", "instruction": "Walk the checkout to the payment page" })).await["step"]["id"].as_i64().unwrap();
    let path = format!("/library/steps/{id}");

    admin.put_json(&path, json!({ "title": "Checkout", "instruction": "Walk the checkout to the payment page and stop" })).await;
    let latest = dev.put_json(&path, json!({ "title": "Checkout to payment", "instruction": "Walk the checkout to the payment page and stop" })).await;
    assert_eq!(latest["step"]["version"], json!(3));

    // The same text again is no new version.
    let same = dev.put_json(&path, json!({ "title": " Checkout to payment ", "instruction": "Walk the checkout to the payment page and stop" })).await;
    assert_eq!(same["step"]["version"], json!(3));

    let revisions = dev.get(&format!("{path}/revisions")).await;
    let listed: Vec<(i64, String, String)> = revisions
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (one["version"].as_i64().unwrap(), one["title"].as_str().unwrap().to_string(), one["author"].as_str().unwrap_or("").to_string()))
        .collect();
    assert_eq!(
        listed,
        vec![(3, "Checkout to payment".to_string(), "Daria Dev".to_string()), (2, "Checkout".to_string(), "Ada Admin".to_string()), (1, "Checkout".to_string(), "Daria Dev".to_string())]
    );

    // Restoring the first version: its text, sent again, is version 4.
    let first = &revisions[2];
    let restored = dev.put_json(&path, json!({ "title": first["title"], "instruction": first["instruction"] })).await;
    assert_eq!((restored["step"]["version"].clone(), restored["step"]["instruction"].clone()), (json!(4), json!("Walk the checkout to the payment page")));
    assert_eq!(dev.get(&format!("{path}/revisions")).await.as_array().map(Vec::len), Some(4));

    // A deleted step takes its versions with it.
    dev.delete(&path).await;
    assert_eq!(dev.refused(Method::GET, &path, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(dev.refused(Method::GET, &format!("{path}/revisions"), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_written_over_an_older_version_is_refused_and_the_change_made_meanwhile_stays() {
    let Hub { app, dev, admin, .. } = hub().await;
    let id = dev.post("/projects/WEB/library/steps", json!({ "title": "Checkout", "instruction": "Walk the checkout to the payment page" })).await["step"]["id"].as_i64().unwrap();
    let path = format!("/library/steps/{id}");

    // Both open the step at version 1; the administrator saves first.
    let first = admin.put_json(&path, json!({ "title": "Checkout", "instruction": "Walk the checkout to the payment page and stop", "version": 1 })).await;
    assert_eq!(first["step"]["version"], json!(2));
    let (status, message) = dev.refused(Method::PUT, &path, Some(json!({ "title": "Checkout", "instruction": "Walk the checkout and pay", "version": 1 }))).await;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::CONFLICT, "This step was changed meanwhile and is at version 2 now: read it again and make the change over that version")
    );

    // The administrator's text stands, with every version before it; nothing of the refused one is kept.
    let step = dev.get(&path).await;
    assert_eq!((step["version"].clone(), step["instruction"].clone(), step["updatedBy"].clone()), (json!(2), json!("Walk the checkout to the payment page and stop"), json!("Ada Admin")));
    assert_eq!(count(&app, &format!("SELECT count(*) FROM e2e_library_step_revision WHERE step_id = {id}")), 2);
    assert_eq!(count(&app, &format!("SELECT count(*) FROM e2e_library_step_revision WHERE step_id = {id} AND instruction = 'Walk the checkout and pay'")), 0);

    // Written over the latest version, it is saved; without a version, over whatever is the latest.
    let second = dev.put_json(&path, json!({ "title": "Checkout", "instruction": "Walk the checkout and pay", "version": 2 })).await;
    assert_eq!(second["step"]["version"], json!(3));
    let third = dev.put_json(&path, json!({ "title": "Checkout", "instruction": "Walk the checkout and pay by card" })).await;
    assert_eq!(third["step"]["version"], json!(4));
    // A version from the future is no version of it either.
    assert_eq!(dev.refused(Method::PUT, &path, Some(json!({ "title": "Checkout", "instruction": "x", "version": 9 }))).await.0, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_wording_is_no_likeness_and_alike_texts_of_one_request_are_told() {
    let Hub { dev, .. } = hub().await;
    let fixture: Value = serde_json::from_str(include_str!("fixtures/library-boilerplate.json")).unwrap();
    let mut ids = Vec::new();

    for step in fixture["library"].as_array().unwrap() {
        ids.push(dev.post("/projects/WEB/library/steps", json!({ "title": step["title"], "instruction": step["instruction"] })).await["step"]["id"].as_i64().unwrap());
    }

    let text = |key: &str| json!({ "title": fixture[key]["title"], "instruction": fixture[key]["instruction"] });
    let similar = dev.post("/projects/WEB/library/steps/similar", json!([text("different"), text("duplicate"), text("nearDuplicateOfDifferent")])).await;

    // The new step is like no step of the library, though it repeats their wording.
    assert_eq!(similar[0]["matches"], json!([]), "{similar}");
    assert_eq!(similar[0]["alikeInRequest"], json!([]));
    // The duplicate in other words is found, and only its step.
    let of = fixture["duplicate"]["of"].as_u64().unwrap() as usize;
    let matched: Vec<i64> = similar[1]["matches"].as_array().unwrap().iter().map(|found| found["stepId"].as_i64().unwrap()).collect();
    assert_eq!(matched, vec![ids[of]], "{similar}");
    assert_eq!(similar[1]["alikeInRequest"], json!([]));
    // The near duplicate of the new step in the same request is told, by its place in the request.
    assert_eq!(similar[2]["matches"], json!([]), "{similar}");
    let alike = similar[2]["alikeInRequest"].as_array().unwrap();
    assert_eq!(alike.iter().map(|found| found["index"].as_i64().unwrap()).collect::<Vec<_>>(), vec![0], "{similar}");
    assert!(alike[0]["score"].as_f64().unwrap() >= 0.55);
}

/// "Change quantity to N" as a candidate or a step: near copies of one another.
fn quantity(n: i64) -> Value {
    json!({ "title": format!("Change quantity to {n}"), "instruction": format!("Open the cart and change the quantity of the first item to {n}") })
}

fn indexes(found: &Value) -> Vec<i64> {
    found.as_array().unwrap().iter().map(|one| one["index"].as_i64().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn near_copies_that_are_most_of_a_small_library_and_its_request_stay_alike() {
    let Hub { dev, .. } = hub().await;

    // Only the built-in steps, and five near copies looked for: each is like those before it.
    let similar = dev.post("/projects/WEB/library/steps/similar", json!((3..8).map(quantity).collect::<Vec<_>>())).await;
    assert_eq!(indexes(&similar[1]["alikeInRequest"]), vec![0], "{similar}");
    assert_eq!(indexes(&similar[4]["alikeInRequest"]), vec![0, 1, 2], "{similar}");
    assert!(similar.as_array().unwrap().iter().all(|one| one["matches"] == json!([])));

    // One of them in the library, and four more looked for: each is offered it, and told alike the others.
    let id = dev.post("/projects/WEB/library/steps", quantity(2)).await["step"]["id"].as_i64().unwrap();
    let similar = dev.post("/projects/WEB/library/steps/similar", json!((3..7).map(quantity).collect::<Vec<_>>())).await;
    for one in similar.as_array().unwrap() {
        assert_eq!(one["matches"].as_array().unwrap().iter().map(|found| found["stepId"].as_i64().unwrap()).collect::<Vec<_>>(), vec![id], "{similar}");
        assert!(one["matches"][0]["score"].as_f64().unwrap() >= 0.55);
        assert_eq!(one["matches"][0]["version"], json!(1));
    }
    assert_eq!(indexes(&similar[3]["alikeInRequest"]), vec![0, 1, 2], "{similar}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_written_over_an_older_version_is_refused_and_saves_nothing() {
    let Hub { app, admin, dev, run_id, .. } = hub().await;
    let save = format!("/runs/{run_id}/library-steps");
    let id = dev.post("/projects/WEB/library/steps", json!({ "title": "Checkout", "instruction": "Walk the checkout to the payment page" })).await["step"]["id"].as_i64().unwrap();
    let merge = |step_index: i64, version: Option<i64>, instruction: &str| {
        let mut choice = json!({ "stepIndex": step_index, "decision": "merge", "targetStepId": id, "title": "Checkout", "instruction": instruction });
        if let Some(version) = version {
            choice["targetVersion"] = json!(version);
        }
        choice
    };

    let cart = dev.post("/projects/WEB/library/steps", json!({ "title": "Cart", "instruction": "Open the cart" })).await["step"]["id"].as_i64().unwrap();

    // The dialog offered both steps at version 1; the administrator changed one of them meanwhile.
    // The refusal names the step of the exploration and the step it is merged into, by its title now.
    admin.put_json(&format!("/library/steps/{id}"), json!({ "title": "Checkout", "instruction": "Walk the checkout and stop", "version": 1 })).await;
    let into_cart = json!({ "stepIndex": 4, "decision": "merge", "targetStepId": cart, "targetVersion": 1, "title": "Cart", "instruction": "Open the cart and check" });
    let (status, message) = dev.refused(Method::POST, &save, Some(json!([into_cart, merge(1, Some(1), "Walk the checkout and pay")]))).await;
    assert_eq!(
        (status, message.as_str()),
        (
            StatusCode::CONFLICT,
            "Step 1 is merged into \"Checkout\", which was changed meanwhile and is at version 2 now: open the dialog again and merge into that version"
        )
    );
    let step = dev.get(&format!("/library/steps/{id}")).await;
    assert_eq!((step["version"].clone(), step["instruction"].clone()), (json!(2), json!("Walk the checkout and stop")));
    let step = dev.get(&format!("/library/steps/{cart}")).await;
    assert_eq!((step["version"].clone(), step["instruction"].clone()), (json!(1), json!("Open the cart")), "nothing of the save is kept");
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), 4);

    // Over the latest version it is saved; two merges of one save into the same step are no
    // change of each other; without a version, over whatever is the latest.
    let merged = dev.post(&save, json!([merge(1, Some(2), "Walk the checkout and pay"), merge(4, Some(2), "Walk the checkout and pay by card")])).await;
    assert_eq!(merged["saved"].as_array().map(Vec::len), Some(2), "{merged}");
    assert_eq!(dev.get(&format!("/library/steps/{id}")).await["version"], json!(4));
    dev.post(&save, json!([merge(1, None, "Walk the checkout and pay by transfer")])).await;
    let step = dev.get(&format!("/library/steps/{id}")).await;
    assert_eq!((step["version"].clone(), step["instruction"].clone()), (json!(5), json!("Walk the checkout and pay by transfer")));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_project_has_one_login_step_that_changes_but_is_never_deleted() {
    let Hub { app, admin, dev, viewer, run_id } = hub().await;

    // Made on the first read, by anyone who sees the library, once.
    for who in [&viewer, &dev, &viewer] {
        assert_eq!(kinds(&who.get("/projects/WEB/library/steps").await), vec!["sign_in", "upload"]);
    }
    dev.post("/projects/WEB/library/steps/similar", json!([{ "title": "Log in", "instruction": "Log in" }])).await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Cart", "instruction": "Open the cart" })).await;
    dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step WHERE kind = 'sign_in'"), 1);

    let library = viewer.get("/projects/WEB/library/steps").await;
    let login = &library["steps"][0];
    assert_eq!((login["kind"].clone(), login["title"].clone(), login["instruction"].clone()), (json!("sign_in"), json!(SIGN_IN_TITLE), json!(SIGN_IN_INSTRUCTION)));
    assert_eq!(login["updatedBy"], Value::Null);
    let path = format!("/library/steps/{}", login["id"]);

    // Its text changes, as a version; it stays the login step; it is not deleted.
    let changed = admin.put_json(&path, json!({ "title": "Zaloguj jako {konto}", "instruction": "Sign in with the given user name and password" })).await;
    assert_eq!((changed["step"]["kind"].clone(), changed["step"]["version"].clone()), (json!("sign_in"), json!(2)));
    let (status, message) = admin.refused(Method::DELETE, &path, None).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "The login step cannot be deleted; its text can be changed"));
    assert_eq!(kinds(&dev.get("/projects/WEB/library/steps").await), vec!["sign_in", "upload", "act", "act"]);
    let revisions = dev.get(&format!("{path}/revisions")).await;
    assert_eq!(revisions[1]["author"], Value::Null);
    assert_eq!(revisions[1]["kind"], json!("sign_in"));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_project_has_one_upload_step_that_changes_but_is_never_deleted() {
    let Hub { app, admin, dev, viewer, .. } = hub().await;

    // Made with the login step on the first read, once, also for a library that had only the login step.
    app.db.write(|tx| Ok(tx.execute_batch("DELETE FROM e2e_library_step")?)).unwrap();
    viewer.get("/projects/WEB/library/steps").await;
    app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_library_step WHERE kind = 'upload'", [])?)).unwrap();
    for who in [&viewer, &dev] {
        assert_eq!(kinds(&who.get("/projects/WEB/library/steps").await), vec!["sign_in", "upload"]);
    }
    dev.post("/projects/WEB/library/steps", json!({ "title": "Cart", "instruction": "Open the cart" })).await;
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step WHERE kind = 'upload'"), 1);

    let library = viewer.get("/projects/WEB/library/steps").await;
    let upload = &library["steps"][1];
    assert_eq!((upload["kind"].clone(), upload["title"].clone(), upload["instruction"].clone()), (json!("upload"), json!(UPLOAD_TITLE), json!(UPLOAD_INSTRUCTION)));
    assert_eq!(UPLOAD_TITLE, "Wczytaj plik {plik}");
    assert_eq!(upload["updatedBy"], Value::Null);
    let path = format!("/library/steps/{}", upload["id"]);

    // Its text changes, as a version; it stays the upload step; it is not deleted.
    let changed = admin.put_json(&path, json!({ "title": "Wczytaj plik {plik}", "instruction": "Upload the given file into the invoice form" })).await;
    assert_eq!((changed["step"]["kind"].clone(), changed["step"]["version"].clone()), (json!("upload"), json!(2)));
    let (status, message) = admin.refused(Method::DELETE, &path, None).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "The upload step cannot be deleted; its text can be changed"));
    assert_eq!(dev.get(&format!("{path}/revisions")).await[1]["kind"], json!("upload"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_library_is_read_by_who_sees_the_project_changed_by_who_edits_it_and_unseen_elsewhere() {
    let Hub { app, dev, viewer, run_id, .. } = hub().await;
    let id = dev.post("/projects/WEB/library/steps", json!({ "title": "Cart", "instruction": "Open the cart" })).await["step"]["id"].as_i64().unwrap();
    let step = format!("/library/steps/{id}");
    let body = json!({ "title": "Cart", "instruction": "Open the cart again" });

    // A viewer reads it all and changes nothing.
    viewer.get(&step).await;
    viewer.get(&format!("{step}/revisions")).await;
    for (method, path, body) in [
        (Method::POST, "/projects/WEB/library/steps".to_string(), Some(body.clone())),
        (Method::PUT, step.clone(), Some(body.clone())),
        (Method::DELETE, step.clone(), None),
        (Method::POST, format!("/runs/{run_id}/library-steps"), Some(json!([{ "stepIndex": 1, "decision": "new" }]))),
    ] {
        assert_eq!(viewer.refused(method.clone(), &path, body).await.0, StatusCode::FORBIDDEN, "{method} {path}");
    }

    // Another organization does not see it at all.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Other', 'other', '2026-01-01')", [])?)).unwrap();
    let olga = person_in(&app, 2, "Olga Other", Role::Admin);
    for (method, path, body) in [
        (Method::GET, "/projects/WEB/library/steps".to_string(), None),
        (Method::POST, "/projects/WEB/library/steps/similar".to_string(), Some(json!([]))),
        (Method::POST, "/projects/WEB/library/steps".to_string(), Some(body.clone())),
        (Method::GET, step.clone(), None),
        (Method::GET, format!("{step}/revisions"), None),
        (Method::PUT, step.clone(), Some(body.clone())),
        (Method::DELETE, step.clone(), None),
        (Method::POST, format!("/runs/{run_id}/library-steps"), Some(json!([{ "stepIndex": 1, "decision": "new" }]))),
    ] {
        assert_eq!(olga.refused(method.clone(), &path, body).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(dev.get(&step).await["version"], json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_finds_steps_by_their_words_whatever_their_diacritics() {
    let Hub { dev, .. } = hub().await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Dodaj produkt", "instruction": "Dodaj produkt do koszyka" })).await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Zażółć pole", "instruction": "Zaznacz pole wyboru" })).await;
    dev.post("/projects/WEB/library/steps", json!({ "title": "Order history", "instruction": "Open the order history" })).await;

    let titles = |library: Value| library_steps(&library).iter().map(|step| step["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(titles(dev.get("/projects/WEB/library/steps?q=KOSZYK").await), vec!["Dodaj produkt"]);
    assert_eq!(titles(dev.get("/projects/WEB/library/steps?q=zazolc").await), vec!["Zażółć pole"]);
    assert_eq!(titles(dev.get("/projects/WEB/library/steps?q=order%20open").await), vec!["Order history"]);
    assert_eq!(dev.get("/projects/WEB/library/steps?q=").await["steps"].as_array().map(Vec::len), Some(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_holds_at_most_a_thousand_steps() {
    let Hub { app, dev, .. } = hub().await;
    dev.get("/projects/WEB/library/steps").await;
    app.db
        .write(|tx| {
            Ok(tx.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 999)
                 INSERT INTO e2e_library_step (project_id, kind, title, instruction, created_at, updated_at)
                 SELECT (SELECT id FROM project WHERE key = 'WEB'), 'act', 'Step ' || i, 'Do ' || i, '2026-01-01', '2026-01-01' FROM n",
                [],
            )?)
        })
        .unwrap();

    let (status, message) = dev.refused(Method::POST, "/projects/WEB/library/steps", Some(json!({ "title": "One more", "instruction": "Too many" }))).await;
    assert_eq!((status, message.as_str()), (StatusCode::CONFLICT, "The library of a project holds at most 1000 steps"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_project_takes_its_library_with_it() {
    let Hub { app, admin, dev, run_id, .. } = hub().await;
    dev.post(&format!("/runs/{run_id}/library-steps"), json!([{ "stepIndex": 1, "decision": "new" }])).await;
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), 3);

    app.write(admin.user.actor(), |tx| {
        let access = project_access(tx, &admin.user, "WEB")?;
        delete_project(tx.app(), tx, &access, "WEB").map(|_| ())
    })
    .unwrap();

    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM e2e_library_step_revision"), 0);
}
