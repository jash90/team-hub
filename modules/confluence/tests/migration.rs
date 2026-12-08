//! The third migration: pages mirrored before locked elements were kept were converted by the
//! old converter, which flattened macros, mentions and attachments into plain text and kept no
//! storage for them. The next sync converts them again, even though Confluence has no new
//! version of them.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{person, Client, Fake};
use hub_app::{App, Config, Module, ModuleMeta};
use hub_core::Role;
use hub_mod_confluence::convert::locked_id;
use hub_mod_confluence::{locked, ConfluenceModule};
use hub_mod_wiki::WikiModule;
use serde_json::{json, Value};

const BASIC: &str = "Basic YW5uYUBleGFtcGxlLmNvbTphcGktdG9rZW4tMTIzNA==";

/// The import as it was before the third migration.
struct Before;

impl Module for Before {
    fn meta(&self) -> ModuleMeta {
        ConfluenceModule.meta()
    }

    fn migrations(&self) -> &'static [&'static str] {
        &ConfluenceModule.migrations()[..2]
    }

    fn routes(&self) -> Option<axum::Router<App>> {
        ConfluenceModule.routes()
    }
}

fn open(directory: &std::path::Path, import: Arc<dyn Module>) -> App {
    App::new(Config::for_tests(directory.to_path_buf()), vec![Arc::new(WikiModule), import]).expect("the application starts")
}

async fn home(client: &Client) -> Value {
    let nodes = client.get("/wiki/spaces/DOC/tree").await;
    let id = nodes.as_array().unwrap().iter().find(|node| node["title"] == "Home").expect("the page")["id"].as_i64().unwrap();

    client.get(&format!("/wiki/pages/{id}")).await
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_mirrored_by_the_old_converter_are_converted_again_at_the_next_sync() {
    let directory = std::env::temp_dir().join(format!("team-hub-confluence-migration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let fake = Fake::start(BASIC).await;
    let jira = r#"<ac:structured-macro ac:name="jira" ac:schema-version="1"><ac:parameter ac:name="key">WEB-1</ac:parameter></ac:structured-macro>"#;
    fake.with(|upstream| upstream.spaces.push(("DOC".to_string(), "Documentation".to_string())));
    fake.add("1", "Home", None, &format!("<p>Tracked in {jira}.</p>"));

    let id = {
        let app = open(&directory, Arc::new(Before));
        let admin = person(&app, "Ada Admin", Role::Admin);
        admin.put("/confluence/settings", json!({ "baseUrl": fake.base_url, "email": "anna@example.com", "token": "api-token-1234" })).await;
        admin.post("/confluence/import", json!({ "spaceKey": "DOC" })).await;
        let id = home(&admin).await["id"].as_i64().unwrap();

        // What the old converter left: the macro flattened to its key, and no locked elements.
        app.db
            .write(|tx| {
                tx.execute("DELETE FROM confluence_locked WHERE page_id = ?1", [id])?;
                tx.execute("UPDATE wiki_page SET body = 'Tracked in WEB-1.' WHERE id = ?1", [id])?;
                Ok(())
            })
            .unwrap();

        id
    };

    let app = open(&directory, Arc::new(ConfluenceModule));
    let admin = person(&app, "Bea Admin", Role::Admin);

    // Confluence has no new version of the page, and still it is converted again.
    let report = admin.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!((report["updated"].as_i64(), report["unchanged"].as_i64()), (Some(1), Some(0)), "{report}");
    assert_eq!(home(&admin).await["body"], format!("Tracked in [WEB-1](confluence-locked:jira:{}).", locked_id(jira)));
    assert_eq!(app.read(|connection| locked::of_page(connection, id)).unwrap(), BTreeMap::from([(locked_id(jira), jira.to_string())]));

    // Once.
    let report = admin.post("/confluence/imports/DOC/sync", json!({})).await;
    assert_eq!((report["updated"].as_i64(), report["unchanged"].as_i64()), (Some(0), Some(1)), "{report}");

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
