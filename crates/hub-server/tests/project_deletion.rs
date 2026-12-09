mod common;

use axum::http::{Method, StatusCode};
use common::{keys, test_app, Client};
use hub_app::db::query_all;
use hub_app::App;
use hub_server::{build_router, modules};
use serde_json::json;

async fn demo() -> (App, Client) {
    let app = test_app(modules());
    let mut client = Client::new(build_router(app.clone()));
    client.setup(true).await;

    (app, client)
}

fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap_or_else(|error| panic!("{sql}: {}", error.message))
}

fn texts(app: &App, sql: &str) -> Vec<String> {
    app.read(|connection| query_all(connection, sql, [], |row| row.get(0))).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_project_leaves_nothing_behind() {
    let (app, mut admin) = demo().await;
    let web = count(&app, "SELECT id FROM project WHERE key = 'WEB'");
    let issue = count(&app, "SELECT id FROM issue WHERE key = 'WEB-10'");
    let kept = count(&app, "SELECT count(*) FROM issue WHERE key LIKE 'API-%'");
    let pages = count(&app, "SELECT count(*) FROM wiki_space");

    // What no foreign key leads to, put there if the demo has none of it.
    let file = app.config.attachments_dir().join("a-file");
    std::fs::create_dir_all(app.config.attachments_dir()).unwrap();
    std::fs::write(&file, "x").unwrap();
    let run_files =
        app.config.data_dir.join("e2e-artifacts").join(count(&app, &format!("SELECT max(id) FROM e2e_run WHERE project_id = {web}")).to_string());
    std::fs::create_dir_all(&run_files).unwrap();
    app.db
        .write(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO attachment (issue_id, uploader_id, filename, mime, size, path, created_at) VALUES ({issue}, 1, 'f', 'text/plain', 1, 'a-file', '2026-01-01');
                 INSERT INTO wiki_space (key, name, project_id, created_at, org_id) VALUES ('SECRET', 'Only for the project', {web}, '2026-01-01', 1);
                 INSERT INTO wiki_page (space_id, title, created_at, updated_at) SELECT id, 'Page', '', '' FROM wiki_space WHERE key = 'SECRET';
                 INSERT INTO secret (name, nonce, sealed, hint, updated_at) VALUES ('e2e:{web}:TOKEN', x'00', x'00', '', ''), ('e2e:{web}0:TOKEN', x'00', x'00', '', '');
                 INSERT INTO secret (name, nonce, sealed, hint, updated_at) VALUES ('e2e-account:{web}:admin', x'00', x'00', '', ''), ('e2e-account:{web}0:admin', x'00', x'00', '', '');
                 INSERT INTO setting (key, value) VALUES ('agents:trust:{web}', '[]');
                 INSERT INTO link (from_kind, from_id, to_kind, to_id, relation, created_at) VALUES ('thing', '1', 'issue', '{issue}', 'x', ''), ('issue', '{issue}', 'thing', '1', 'x', '');"
            ))?;

            Ok(())
        })
        .unwrap();

    let (mut member, _) = admin.member("Anna Nowak", "anna@example.com").await;
    let deletion = "/api/projects/WEB?confirm=WEB";
    assert_eq!(member.refused(Method::DELETE, deletion, None).await, StatusCode::FORBIDDEN);
    assert_eq!(admin.refused(Method::DELETE, "/api/projects/WEB?confirm=API", None).await, StatusCode::BAD_REQUEST);
    assert_eq!(admin.refused(Method::DELETE, "/api/projects/WEB", None).await, StatusCode::BAD_REQUEST);
    assert_eq!(count(&app, "SELECT count(*) FROM project"), 2);

    let newest = count(&app, "SELECT max(id) FROM event");
    admin.delete(deletion).await;

    assert_eq!(keys(&admin.get("/api/projects").await), ["API"]);
    assert_eq!(admin.refused(Method::GET, "/api/issues/WEB-10", None).await, StatusCode::NOT_FOUND);
    assert_eq!(count(&app, "SELECT count(*) FROM issue"), kept);
    assert_eq!(texts(&app, "SELECT \"table\" FROM pragma_foreign_key_check"), Vec::<String>::new());

    for table in texts(&app, "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type = 'table' AND c.name = 'project_id'") {
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table} WHERE project_id = {web}")), 0, "{table}");
    }

    for table in texts(&app, "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type = 'table' AND c.name = 'issue_id'") {
        assert_eq!(count(&app, &format!("SELECT count(*) FROM {table} WHERE issue_id NOT IN (SELECT id FROM issue)")), 0, "{table}");
    }

    assert_eq!(count(&app, "SELECT count(*) FROM issue_fts"), kept);
    assert_eq!(count(&app, "SELECT count(*) FROM link WHERE from_kind = 'issue' AND CAST(from_id AS INTEGER) NOT IN (SELECT id FROM issue)"), 0);
    assert_eq!(count(&app, "SELECT count(*) FROM link WHERE to_kind = 'issue' AND CAST(to_id AS INTEGER) NOT IN (SELECT id FROM issue)"), 0);
    assert_eq!(
        count(&app, "SELECT count(*) FROM link WHERE from_kind = 'e2e_test' AND CAST(from_id AS INTEGER) NOT IN (SELECT id FROM e2e_test)"),
        0
    );
    assert_eq!(count(&app, "SELECT count(*) FROM wiki_space WHERE key = 'SECRET'"), 0, "it would be open to everybody");
    assert!(count(&app, "SELECT count(*) FROM wiki_space") <= pages);
    assert_eq!(count(&app, "SELECT count(*) FROM wiki_fts WHERE rowid NOT IN (SELECT id FROM wiki_page)"), 0);
    assert_eq!(texts(&app, &format!("SELECT name FROM secret WHERE name LIKE 'e2e:{web}%'")), [format!("e2e:{web}0:TOKEN")]);
    // The passwords of its test accounts go too (TEAM-89); another project's whose id starts the same stay.
    assert_eq!(texts(&app, &format!("SELECT name FROM secret WHERE name LIKE 'e2e-account:{web}%'")), [format!("e2e-account:{web}0:admin")]);
    assert_eq!(count(&app, &format!("SELECT count(*) FROM setting WHERE key = 'agents:trust:{web}'")), 0);
    assert!(!file.exists());
    assert!(!run_files.exists());
    assert!(count(&app, "SELECT min(id) FROM event WHERE kind = 'project.deleted'") > newest, "the numbers of events go on rising");

    // The same key is free again, for a project that is another one.
    let again = admin.post("/api/projects", json!({ "key": "WEB", "name": "Web again" })).await;
    assert!(again["id"].as_i64().unwrap() > web);
    admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "First" })).await;
    assert_eq!(admin.search_keys("project = WEB").await, ["WEB-1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_id_of_the_newest_project_is_not_given_again() {
    let (app, mut admin) = demo().await;
    let newest = admin.post("/api/projects", json!({ "key": "NEW", "name": "New" })).await["id"].as_i64().unwrap();
    admin.delete("/api/projects/NEW?confirm=NEW").await;

    assert_eq!(admin.post("/api/projects", json!({ "key": "NEW", "name": "New" })).await["id"], newest + 1);

    for key in ["NEW", "API", "WEB"] {
        admin.delete(&format!("/api/projects/{key}?confirm={key}")).await;
    }

    assert_eq!(keys(&admin.get("/api/projects").await), Vec::<String>::new());
    assert_eq!(count(&app, "SELECT count(*) FROM issue"), 0);
    assert_eq!(admin.post("/api/projects", json!({ "key": "NEW", "name": "New" })).await["id"], newest + 2);
}
