//! Storage nodes (`storage_nodes.rs`, `node_transfer.rs`, `docs/e2e-jobs.md` → "Artifacts"):
//! recordings moved to a server reached over SSH, served from it as from the data directory, and
//! removed from it however their rows go; a node that is down costs nothing but time; and only the
//! instance's operator sees and sets nodes. The nodes are `TestNode`s, SSH servers in this process.

mod common;
#[path = "support/sftp_node.rs"]
mod sftp_node;

use std::sync::Arc;

use axum::http::{HeaderMap, Method, StatusCode};
use chrono::{Duration, Utc};
use common::{person, person_in, project, router, test_app, Client};
use hub_app::db::query_all;
use hub_app::services::orgs::{OrgRole, FIRST_ORG};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{access, Actor, App, AuthUser};
use hub_core::{Id, Role};
use hub_mod_e2e::sftp::{self, SshError, Target};
use hub_mod_e2e::{artifacts, node_transfer};
use serde_json::{json, Value};
use sftp_node::TestNode;

const REPORT: &str = include_str!("fixtures/report-real.trimmed.json");
const VIDEO_PATH: &str = "t-132be6b506b3b9cb/attempt-1/video/video.webm";

struct Hub {
    app: App,
    /// The instance's operator, also an owner of the first organization.
    admin: Client,
    runner: Client,
    node: TestNode,
    node_id: Id,
}

/// A number of rows `sql` counts.
fn count(app: &App, sql: &str) -> i64 {
    app.read(|connection| Ok(connection.query_row(sql, [], |row| row.get(0))?)).unwrap()
}

fn ids(app: &App, sql: &str) -> Vec<Id> {
    app.read(|connection| query_all(connection, sql, [], |row| row.get(0))).unwrap()
}

/// Adds `node` as a storage node the way the operator does: probe, confirm the host key, save,
/// and put the public key the server answers into the node's `authorized_keys`.
async fn add_node(admin: &Client, node: &TestNode, name: &str) -> Value {
    let probed = admin.post("/admin/storage-nodes/probe", json!({ "host": "127.0.0.1", "port": node.port })).await;
    assert_eq!(probed["hostKeySha256"], node.fingerprint());

    let created = admin
        .post(
            "/admin/storage-nodes",
            json!({ "name": name, "host": "127.0.0.1", "port": node.port, "username": "recordings", "rootPath": node.root_path(), "hostKeySha256": probed["hostKeySha256"] }),
        )
        .await;
    node.authorize(created["publicKey"].as_str().expect("a public key"));

    created
}

/// Project WEB, the operator, a member who runs tests, and a node every organization's recordings
/// go to by default.
async fn hub() -> Hub {
    let app = test_app();
    let admin = person(&app, "Ada Admin", Role::Admin);
    let runner = person(&app, "Robert Runner", Role::Member);
    project(&app, &admin, "WEB", false);
    let node = TestNode::start();
    let created = add_node(&admin, &node, "storage-1").await;
    let node_id = created["id"].as_i64().unwrap();
    admin.put_json("/admin/storage-nodes/default", json!({ "nodeId": node_id })).await;

    Hub { app, admin, runner, node, node_id }
}

async fn run_in(who: &Client, key: &str) -> Id {
    let (status, value) = who.send_raw(Method::POST, &format!("/projects/{key}/runs"), Some("application/json"), REPORT.as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{value}");

    value["run"]["id"].as_i64().unwrap()
}

async fn upload(who: &Client, run: Id, path: &str, bytes: &[u8]) -> Id {
    let (status, value) = who.send_raw(Method::PUT, &format!("/runs/{run}/artifacts?path={path}"), Some("application/octet-stream"), bytes.to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{value}");

    value["id"].as_i64().unwrap()
}

fn video_bytes() -> Vec<u8> {
    (0..200_000u32).map(|n| (n % 251) as u8).collect()
}

/// The names under the data directory's folder of run `run`.
fn local_files(app: &App, run: Id) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(app.config.data_dir.join("e2e-artifacts").join(run.to_string()))
        .map(|files| files.flatten().map(|file| file.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();

    names
}

fn stored(app: &App, artifact: Id) -> String {
    app.read(|connection| Ok(connection.query_row("SELECT stored FROM e2e_artifact WHERE id = ?1", [artifact], |row| row.get(0))?)).unwrap()
}

fn node_of(app: &App, artifact: Id) -> Option<Id> {
    app.read(|connection| Ok(connection.query_row("SELECT node_id FROM e2e_artifact WHERE id = ?1", [artifact], |row| row.get(0))?)).unwrap()
}

fn used_bytes(app: &App) -> i64 {
    count(app, &format!("SELECT coalesce((SELECT used_bytes FROM e2e_storage WHERE org_id = {FIRST_ORG}), 0)"))
}

async fn move_now(app: &App) -> usize {
    node_transfer::move_recordings(app, Utc::now()).await.unwrap()
}

/// What the removal worker does `minutes` from now, past the backoff of a node that failed then.
async fn remove_later(app: &App, minutes: i64) -> usize {
    node_transfer::remove_pending(app, Utc::now() + Duration::minutes(minutes)).await.unwrap()
}

/// The status, the headers an artifact's answer must keep wherever its bytes are, and the body.
async fn fetched(who: &Client, artifact: Id, range: Option<&str>) -> (StatusCode, Vec<(String, String)>, Vec<u8>) {
    let headers: Vec<(&str, &str)> = range.map(|range| vec![("range", range)]).unwrap_or_default();
    let (status, answer, body) = who.request(Method::GET, &format!("/artifacts/{artifact}"), &headers, Vec::new()).await;
    let kept = |answer: &HeaderMap| {
        [
            "content-type",
            "content-length",
            "content-range",
            "accept-ranges",
            "content-disposition",
            "x-content-type-options",
            "content-security-policy",
            "cache-control",
        ]
        .iter()
        .map(|name| (name.to_string(), answer.get(*name).and_then(|value| value.to_str().ok()).unwrap_or("").to_string()))
        .collect()
    };

    (status, kept(&answer), body)
}

/// An owner of the first organization who does not run the instance.
fn owner_only(app: &App) -> Client {
    let new = NewUser { name: "Olga Owner".to_string(), email: "olga.owner@example.com".to_string(), password: None, role: Some(Role::Member) };
    let user = app.write(Actor::default(), |tx| create_user(tx, FIRST_ORG, OrgRole::Owner, &new)).unwrap();
    let token = app.db.write(|tx| create_token(tx, user.id, FIRST_ORG, "ci")).unwrap();

    Client {
        router: router(app),
        bearer: Some(token),
        user: AuthUser { id: user.id, name: user.name, email: new.email, role: Role::Member, org: FIRST_ORG, org_role: OrgRole::Owner, via_token: true, confined: false, runner: None, through: Vec::new() },
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_moves_to_its_node_and_is_served_from_there_as_it_was_before() {
    let hub = hub().await;
    let Hub { app, runner, node, node_id, .. } = &hub;
    let run = run_in(runner, "WEB").await;
    let video = video_bytes();
    let artifact = upload(runner, run, VIDEO_PATH, &video).await;
    let screenshot = upload(runner, run, "t-132be6b506b3b9cb/attempt-1/screenshots/1.png", b"\x89PNG not really").await;
    let download = upload(runner, run, "t-132be6b506b3b9cb/attempt-1/downloads/orders.csv", b"id,total\n1,10\n").await;
    let used = used_bytes(app);

    let ranges = [None, Some("bytes=0-"), Some("bytes=1000-1999"), Some("bytes=-500"), Some("bytes=199990-300000"), Some("bytes=200000-")];
    let mut before = Vec::new();
    for range in ranges {
        before.push(fetched(runner, artifact, range).await);
    }

    assert_eq!(move_now(app).await, 1);

    // The recording is on the node, in the run's folder under the same name, and gone from here;
    // the screenshot and the download stay, and the quota counts what it counted.
    let name = stored(app, artifact);
    assert_eq!(node.files(), vec![format!("{run}/{name}")]);
    assert_eq!(node.read(&format!("{run}/{name}")), video);
    assert_eq!(node_of(app, artifact), Some(*node_id));
    assert_eq!(local_files(app, run), { let mut kept = vec![stored(app, screenshot), stored(app, download)]; kept.sort(); kept });
    assert_eq!((node_of(app, screenshot), node_of(app, download)), (None, None));
    assert_eq!(used_bytes(app), used);
    assert_eq!(move_now(app).await, 0);

    // Served from the node, whole and by range, with the same status, headers and bytes.
    for (range, was) in ranges.into_iter().zip(before) {
        assert_eq!(fetched(runner, artifact, range).await, was, "{range:?}");
    }
    assert_eq!(fetched(runner, artifact, Some("bytes=1000-1999")).await.0, StatusCode::PARTIAL_CONTENT);

    // The node's status says it works, and what it holds.
    let nodes = hub.admin.get("/admin/storage-nodes").await;
    assert_eq!(
        (nodes["nodes"][0]["status"].clone(), nodes["nodes"][0]["files"].clone(), nodes["nodes"][0]["bytes"].clone(), nodes["nodes"][0]["pendingMoves"].clone()),
        (json!("ok"), json!(1), json!(video.len()), json!(0))
    );

    // A sweep keeps what is under the data directory and named by a row, and drops a copy the mover
    // left behind (it stopped between marking the row and removing the file).
    std::fs::write(app.config.data_dir.join("e2e-artifacts").join(run.to_string()).join(&name), b"left behind").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options().write(true).open(app.config.data_dir.join("e2e-artifacts").join(run.to_string()).join(&name)).unwrap().set_modified(old).unwrap();
    artifacts::sweep(app).unwrap();
    assert_eq!(local_files(app, run).len(), 2);
    assert_eq!(fetched(runner, artifact, None).await.2, video);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cleanup_of_old_recordings_removes_them_from_their_node() {
    let hub = hub().await;
    let Hub { app, runner, node, .. } = &hub;
    let run = run_in(runner, "WEB").await;
    let artifact = upload(runner, run, VIDEO_PATH, &video_bytes()).await;
    upload(runner, run, "t-132be6b506b3b9cb/attempt-1/screenshots/1.png", b"png").await;
    assert_eq!(move_now(app).await, 1);
    let used = used_bytes(app);

    app.db.write(|tx| Ok(tx.execute("UPDATE e2e_artifact SET created_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1", [artifact])?)).unwrap();
    let (rows, _) = artifacts::expire(app, FIRST_ORG, Utc::now()).unwrap();
    assert_eq!(rows, 1);

    // The row went, and the quota with it; its file waits in the journal, then goes from the node.
    assert_eq!(used_bytes(app), used - video_bytes().len() as i64);
    assert_eq!(count(app, "SELECT count(*) FROM e2e_storage_node_removal"), 1);
    assert_eq!(node.files().len(), 1);
    assert_eq!(node_transfer::remove_pending(app, Utc::now()).await.unwrap(), 1);
    assert_eq!((node.files(), node.folders()), (Vec::<String>::new(), Vec::<String>::new()));
    assert_eq!(count(app, "SELECT count(*) FROM e2e_storage_node_removal"), 0);
    assert_eq!(local_files(app, run).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_run_a_project_or_an_organization_removes_its_recordings_from_the_node() {
    let hub = hub().await;
    let Hub { app, admin, runner, node, .. } = &hub;

    // A run.
    let run = run_in(runner, "WEB").await;
    upload(runner, run, VIDEO_PATH, &video_bytes()).await;
    // A project.
    project(app, admin, "GONE", false);
    let project_run = run_in(runner, "GONE").await;
    upload(runner, project_run, VIDEO_PATH, b"a recording of a project that goes").await;
    // An organization.
    app.db.write(|tx| Ok(tx.execute("INSERT INTO organization (id, name, join_code, created_at) VALUES (2, 'Gone company', 'gone', '2026-01-01')", [])?)).unwrap();
    let other = person_in(app, 2, "Greta Gone", Role::Admin);
    project(app, &other, "SHOP", false);
    let org_run = run_in(&other, "SHOP").await;
    upload(&other, org_run, VIDEO_PATH, b"a recording of an organization that goes").await;

    assert_eq!(move_now(app).await, 3);
    assert_eq!(node.folders(), { let mut all = vec![run.to_string(), project_run.to_string(), org_run.to_string()]; all.sort(); all });

    let (status, answer) = admin.send(Method::DELETE, &format!("/runs/{run}"), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    app.write(admin.user.actor(), |tx| hub_app::services::projects::delete_project(app, tx, &access::project_access(tx, &admin.user, "GONE")?, "GONE")).unwrap();
    app.db.write(|tx| Ok(tx.execute("UPDATE organization SET delete_after = '2026-01-02T00:00:00.000Z' WHERE id = 2", [])?)).unwrap();
    assert!(hub_app::services::org_deletion::purge(app, 2, Utc::now()).unwrap());

    assert_eq!(count(app, "SELECT count(*) FROM e2e_storage_node_removal"), 3);
    assert_eq!(node_transfer::remove_pending(app, Utc::now()).await.unwrap(), 3);
    assert_eq!((node.files(), node.folders()), (Vec::<String>::new(), Vec::<String>::new()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_is_down_costs_nothing_but_time() {
    let mut hub = hub().await;
    let run = run_in(&hub.runner, "WEB").await;
    let on_node = upload(&hub.runner, run, VIDEO_PATH, &video_bytes()).await;
    let gone = upload(&hub.runner, run, "t-132be6b506b3b9cb/attempt-2/video/video.webm", b"a second recording").await;
    assert_eq!(move_now(&hub.app).await, 2);

    hub.node.stop();
    let (app, runner) = (&hub.app, &hub.runner);

    // An upload is taken as always, and its recording stays under the data directory.
    let waiting = upload(runner, run, "t-132be6b506b3b9cb/attempt-3/video/video.webm", b"a third recording").await;
    assert_eq!(move_now(app).await, 0);
    assert_eq!(local_files(app, run), vec![stored(app, waiting)]);
    let nodes = hub.admin.get("/admin/storage-nodes").await;
    assert_eq!((nodes["nodes"][0]["status"].clone(), nodes["nodes"][0]["pendingMoves"].clone()), (json!("failing"), json!(1)));
    assert!(nodes["nodes"][0]["lastError"].as_str().unwrap().contains("cannot be reached"), "{nodes}");

    // A recording on the node says which node it is on and that it cannot be reached now.
    let (status, answer) = runner.send(Method::GET, &format!("/artifacts/{on_node}"), None).await;
    assert_eq!((status, answer["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("storage_node_unreachable")));
    assert_eq!(answer["error"]["message"], "The recording is on storage node storage-1, which cannot be reached now");

    // A recording deleted meanwhile waits in the journal, tried again after the backoff.
    app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_artifact WHERE id = ?1", [gone])?)).unwrap();
    assert_eq!(node_transfer::remove_pending(app, Utc::now()).await.unwrap(), 0);
    assert_eq!(remove_later(app, 10).await, 0);
    assert_eq!(
        app.read(|connection| Ok(connection.query_row("SELECT attempts, last_error IS NOT NULL FROM e2e_storage_node_removal", [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)))?))
            .unwrap(),
        (1, true)
    );
    assert_eq!(hub.node.files().len(), 2);

    // Back again: the file goes, the waiting recording moves, and the rest is served once more.
    hub.node.restart();
    let (app, runner) = (&hub.app, &hub.runner);
    assert_eq!(remove_later(app, 30).await, 1);
    assert_eq!(move_now(app).await, 1);
    assert_eq!(hub.node.files().len(), 2);
    assert_eq!(local_files(app, run), Vec::<String>::new());
    assert_eq!(fetched(runner, on_node, None).await.2, video_bytes());
    assert_eq!(hub.admin.get("/admin/storage-nodes").await["nodes"][0]["status"], "ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_shows_another_host_key_is_refused_until_the_operator_confirms_it() {
    let mut hub = hub().await;
    let run = run_in(&hub.runner, "WEB").await;
    hub.node.restart_with_another_host_key();
    let artifact = upload(&hub.runner, run, VIDEO_PATH, &video_bytes()).await;

    assert_eq!(move_now(&hub.app).await, 0);
    assert_eq!(node_of(&hub.app, artifact), None);
    assert!(hub.node.files().is_empty());
    let nodes = hub.admin.get("/admin/storage-nodes").await;
    assert_eq!((nodes["nodes"][0]["status"].clone(), nodes["nodes"][0]["hostKeySeen"].clone()), (json!("host_key_changed"), json!(hub.node.fingerprint())));

    // The client refuses it itself, whatever the server's status says.
    let (private, public) = sftp::generate_key().unwrap();
    hub.node.authorize(&public);
    let target = Target { host: "127.0.0.1".to_string(), port: hub.node.port, username: "x".to_string(), host_key: nodes["nodes"][0]["hostKeySha256"].as_str().unwrap().to_string(), key: Arc::new(sftp::parse_key(&private).unwrap()) };
    assert!(matches!(sftp::check(&target, &hub.node.root_path()).await, Err(SshError::HostKeyChanged { .. })));

    // Confirmed again, it takes recordings.
    let probed = hub.admin.post("/admin/storage-nodes/probe", json!({ "host": "127.0.0.1", "port": hub.node.port })).await;
    hub.admin.put_json(&format!("/admin/storage-nodes/{}", hub.node_id), json!({ "hostKeySha256": probed["hostKeySha256"] })).await;
    assert_eq!(move_now(&hub.app).await, 1);
    assert_eq!(hub.admin.get("/admin/storage-nodes").await["nodes"][0]["status"], "ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn storage_nodes_are_the_operators_alone_and_their_private_key_never_leaves_the_server() {
    let hub = hub().await;
    let Hub { app, admin, runner, node, node_id } = &hub;
    let owner = owner_only(app);
    let path = format!("/admin/storage-nodes/{node_id}");

    for who in [&owner, runner] {
        for (method, route, body) in [
            (Method::GET, "/admin/storage-nodes".to_string(), None),
            (Method::POST, "/admin/storage-nodes".to_string(), Some(json!({ "name": "x" }))),
            (Method::POST, "/admin/storage-nodes/probe".to_string(), Some(json!({ "host": "127.0.0.1", "port": node.port }))),
            (Method::PUT, path.clone(), Some(json!({ "enabled": false }))),
            (Method::POST, format!("{path}/check"), None),
            (Method::DELETE, path.clone(), None),
            (Method::PUT, "/admin/storage-nodes/default".to_string(), Some(json!({ "nodeId": null }))),
            (Method::PUT, format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), Some(json!({ "followDefault": false, "nodeId": null }))),
        ] {
            assert_eq!(who.refused(method.clone(), &route, body).await.0, StatusCode::FORBIDDEN, "{} {method} {route}", who.user.name);
        }
    }

    // A key the operator pastes is the one the server signs in with; neither it nor the one the
    // server made is ever answered, only their public halves.
    let other = TestNode::start();
    let (private, public) = sftp::generate_key().unwrap();
    let probed = admin.post("/admin/storage-nodes/probe", json!({ "host": "127.0.0.1", "port": other.port })).await;
    let created = admin
        .post(
            "/admin/storage-nodes",
            json!({ "name": "storage-2", "host": "127.0.0.1", "port": other.port, "username": "recordings", "rootPath": other.root_path(),
                    "hostKeySha256": probed["hostKeySha256"], "privateKey": private }),
        )
        .await;
    assert_eq!(created["publicKey"], public);
    other.authorize(&public);
    let checked = admin.post(&format!("/admin/storage-nodes/{}/check", created["id"]), json!({})).await;
    assert_eq!(checked, json!({ "ok": true, "error": null, "freeBytes": null }));

    let (status, refused) = admin.send(Method::POST, "/admin/storage-nodes", Some(json!({ "name": "x", "host": "h", "username": "u", "rootPath": "/r", "hostKeySha256": probed["hostKeySha256"], "privateKey": "-----BEGIN OPENSSH PRIVATE KEY-----\nnope\n-----END OPENSSH PRIVATE KEY-----" }))).await;
    assert_eq!((status, refused["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some("This private key cannot be read; paste it in OpenSSH form")));

    let changed = admin.put_json(&path, json!({ "name": "storage-1b", "reserveBytes": 1024 })).await;
    let answers = [admin.get("/admin/storage-nodes").await, created, changed, checked];
    for answer in &answers {
        let text = answer.to_string();
        assert!(!text.contains("PRIVATE KEY") && !text.contains(private.lines().nth(1).unwrap()), "{text}");
    }

    // An owner sees no more than a 503 of a recording on a node that cannot be reached.
    assert_eq!(owner.refused(Method::GET, "/admin/storage-nodes", None).await.1, "Only the administrator of this instance can do that");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organizations_choice_beats_the_default_and_goes_to_its_audit_log() {
    let hub = hub().await;
    let Hub { app, admin, runner, node, node_id } = &hub;
    let second = TestNode::start();
    let second_id = add_node(admin, &second, "storage-2").await["id"].as_i64().unwrap();
    let run = run_in(runner, "WEB").await;

    // The data directory, whatever the default.
    admin.put_json(&format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), json!({ "followDefault": false, "nodeId": null })).await;
    let first = upload(runner, run, VIDEO_PATH, b"stays here").await;
    assert_eq!(move_now(app).await, 0);
    assert_eq!(node_of(app, first), None);

    // Another node than the default.
    let overview = admin.put_json(&format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), json!({ "followDefault": false, "nodeId": second_id })).await;
    assert_eq!(overview["organizations"][0], json!({ "orgId": FIRST_ORG, "name": overview["organizations"][0]["name"], "ownChoice": true, "nodeId": second_id }));
    assert_eq!(move_now(app).await, 1);
    assert_eq!((node_of(app, first), node.files().len(), second.files().len()), (Some(second_id), 0, 1));

    // The default again.
    admin.put_json(&format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), json!({ "followDefault": true })).await;
    let next = upload(runner, run, "t-132be6b506b3b9cb/attempt-2/video/video.webm", b"to the default").await;
    assert_eq!(move_now(app).await, 1);
    assert_eq!(node_of(app, next), Some(*node_id));

    // Each change is in the organization's log, as the operator's; saving the same choice is none.
    admin.put_json(&format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), json!({ "followDefault": true })).await;
    let entries: Vec<(String, String, String)> = app
        .read(|connection| {
            query_all(connection, "SELECT kind, target_label, detail FROM org_audit WHERE org_id = ?1 AND target_label LIKE 'Storage of test recordings%' ORDER BY id", [FIRST_ORG], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
        })
        .unwrap();
    let changes: Vec<Value> = entries.iter().map(|(_, _, detail)| serde_json::from_str::<Value>(detail).unwrap()["changes"]["storageNode"].clone()).collect();
    assert_eq!(entries.iter().map(|(kind, _, _)| kind.as_str()).collect::<Vec<_>>(), vec!["settings.changed"; 3]);
    assert_eq!(
        changes,
        vec![
            json!({ "from": "the instance's default", "to": "the server's data directory" }),
            json!({ "from": "the server's data directory", "to": "storage-2" }),
            json!({ "from": "storage-2", "to": "the instance's default" }),
        ]
    );
    assert_eq!(ids(app, &format!("SELECT actor_id FROM org_audit WHERE org_id = {FIRST_ORG} AND target_label LIKE 'Storage of test recordings%'")), vec![admin.user.id; 3]);

    // A node that holds recordings is not deleted; switched off, it takes no new ones.
    let (status, _) = admin.send(Method::DELETE, &format!("/admin/storage-nodes/{node_id}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    admin.put_json(&format!("/admin/storage-nodes/{node_id}"), json!({ "enabled": false })).await;
    let later = upload(runner, run, "t-132be6b506b3b9cb/attempt-3/video/video.webm", b"waits").await;
    assert_eq!(move_now(app).await, 0);
    assert_eq!(node_of(app, later), None);
    assert_eq!(admin.get("/admin/storage-nodes").await["nodes"][0]["status"], "disabled");

    // An empty node is deleted, and an organization that chose it follows the default again.
    admin.put_json(&format!("/admin/storage-nodes/orgs/{FIRST_ORG}"), json!({ "followDefault": false, "nodeId": second_id })).await;
    app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_artifact WHERE node_id = ?1", [second_id])?)).unwrap();
    let (status, _) = admin.send(Method::DELETE, &format!("/admin/storage-nodes/{second_id}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "files still wait to be removed");
    assert_eq!(node_transfer::remove_pending(app, Utc::now()).await.unwrap(), 1);
    admin.delete(&format!("/admin/storage-nodes/{second_id}")).await;
    let overview = admin.get("/admin/storage-nodes").await;
    assert_eq!((overview["nodes"].as_array().unwrap().len(), overview["organizations"][0]["ownChoice"].clone()), (1, json!(false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_whose_file_is_gone_and_files_the_node_will_not_remove_hold_nothing_up() {
    let hub = hub().await;
    let Hub { app, runner, node, node_id, .. } = &hub;
    let run = run_in(runner, "WEB").await;

    // More rows than a batch whose recording is under the data directory no more.
    app.db
        .write(|tx| {
            for n in 0..25 {
                tx.execute(
                    "INSERT INTO e2e_artifact (run_id, path, kind, size, stored, created_at) VALUES (?1, ?2, 'video', 10, ?3, '2026-12-01T00:00:00.000Z')",
                    rusqlite::params![run, format!("gone/{n}.webm"), format!("nothingondisk{n:02}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let artifact = upload(runner, run, VIDEO_PATH, b"a recording that is here").await;
    assert_eq!(move_now(app).await, 1);
    assert_eq!(node_of(app, artifact), Some(*node_id));

    // A file the node refuses to remove waits, behind the others, and the node is not held up.
    std::fs::create_dir_all(std::path::Path::new(&node.root_path()).join(run.to_string()).join("adirectory")).unwrap();
    app.db
        .write(|tx| {
            tx.execute("INSERT INTO e2e_storage_node_removal (node_id, run_id, stored, queued_at) VALUES (?1, ?2, 'adirectory', '2026-12-01T00:00:00.000Z')", (node_id, run))?;
            Ok(tx.execute("DELETE FROM e2e_artifact WHERE id = ?1", [artifact])?)
        })
        .unwrap();
    assert_eq!(node_transfer::remove_pending(app, Utc::now()).await.unwrap(), 1);
    assert_eq!(count(app, "SELECT attempts FROM e2e_storage_node_removal"), 1);
    assert_eq!(hub.admin.get("/admin/storage-nodes").await["nodes"][0]["status"], "ok");
    assert!(node.files().is_empty());
}
