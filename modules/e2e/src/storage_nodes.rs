//! Storage nodes: Linux servers reached over SSH where the recordings of test runs are kept instead
//! of under the data directory (docs/e2e-jobs.md → "Artifacts", docs/architecture.md → "Storage
//! and quotas"). They are the instance operator's: added, checked and switched here, by routes only
//! the operator may call, and chosen per organization (or for every organization at once, the
//! instance's default). The data directory stays where every upload lands and is checked against
//! the disk reserve and the organization's quota; a recording moves to its node afterwards
//! (`node_transfer::move_recordings`), so nothing about uploading changes with nodes, and the quota,
//! a sum of rows, counts it the same wherever its bytes are.
//!
//! The server signs in to a node with a key of its own: made here when the node is added, unless
//! the operator pastes one, kept sealed (`hub_app::secrets`) and never answered by any route; the
//! operator puts its public half into the node user's `authorized_keys`. It talks only to the host
//! key the operator confirmed after a probe, so a node that shows another one is refused until the
//! operator confirms that one.

use axum::extract::{Path, State};
use axum::routing::{post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hub_app::app::{get_setting, set_setting};
use hub_app::db::{query_all, query_one};
use hub_app::secrets::{clear_secret, get_secret, set_secret};
use hub_app::services::audit::{self, Target as AuditTarget};
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::{AuditKind, Id};
use rusqlite::{Connection, Row};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::sftp::{self, SshError, Target};
use crate::types::{E2eOrgStorageNode, E2eStorageNode, E2eStorageNodeCheck, E2eStorageNodeProbe, E2eStorageNodeStatus, E2eStorageNodes};

/// The instance's default node, for organizations without one of their own; none: the data directory.
pub const DEFAULT_SETTING: &str = "e2e:default_storage_node";
/// How long a node that failed is left alone before the mover and the removal worker try it again.
pub const BACKOFF_SECONDS: i64 = 300;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin/storage-nodes", post(create).get(list))
        .route("/admin/storage-nodes/probe", post(probe))
        .route("/admin/storage-nodes/default", put(set_default))
        .route("/admin/storage-nodes/orgs/{org_id}", put(assign))
        .route("/admin/storage-nodes/{id}", put(update).delete(remove))
        .route("/admin/storage-nodes/{id}/check", post(check))
}

/// A node as its row has it.
#[derive(Debug, Clone)]
pub struct Node {
    pub id: Id,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub root_path: String,
    pub host_key: String,
    pub reserve_bytes: i64,
    pub enabled: bool,
    pub last_ok_at: Option<String>,
    pub last_error: Option<String>,
    pub retry_after: Option<String>,
    pub host_key_seen: Option<String>,
    pub created_at: String,
}

const COLUMNS: &str = "id, name, host, port, username, root_path, host_key_sha256, reserve_bytes, enabled, last_ok_at, last_error, retry_after, host_key_seen, created_at";

fn node_of(row: &Row) -> rusqlite::Result<Node> {
    Ok(Node {
        id: row.get(0)?,
        name: row.get(1)?,
        host: row.get(2)?,
        port: u16::try_from(row.get::<_, i64>(3)?).unwrap_or(22),
        username: row.get(4)?,
        root_path: row.get(5)?,
        host_key: row.get(6)?,
        reserve_bytes: row.get(7)?,
        enabled: row.get(8)?,
        last_ok_at: row.get(9)?,
        last_error: row.get(10)?,
        retry_after: row.get(11)?,
        host_key_seen: row.get(12)?,
        created_at: row.get(13)?,
    })
}

pub fn node(connection: &Connection, id: Id) -> ApiResult<Option<Node>> {
    query_one(connection, &format!("SELECT {COLUMNS} FROM e2e_storage_node WHERE id = ?1"), [id], node_of)
}

fn existing(connection: &Connection, id: Id) -> ApiResult<Node> {
    node(connection, id)?.ok_or_else(|| ApiError::not_found("Storage node"))
}

/// Where every node keeps its recordings (`user@host:port/folder`), for whoever backs the instance up: a
/// copy of the database names those files and does not have them. The database may be of a version
/// that has no nodes yet.
pub fn places(connection: &Connection) -> Vec<String> {
    query_all(connection, "SELECT username || '@' || host || ':' || port || root_path FROM e2e_storage_node ORDER BY id", [], |row| row.get(0)).unwrap_or_default()
}

/// The name of the sealed secret that holds the private key of node `id`.
fn key_secret(id: Id) -> String {
    format!("e2e_storage_node:{id}:key")
}

/// What a connection to `node` is made with: its address, its confirmed host key and its key.
pub fn target(app: &App, connection: &Connection, node: &Node) -> ApiResult<Target> {
    let text = get_secret(connection, &app.config.secret_key, &key_secret(node.id))?
        .ok_or_else(|| ApiError::internal(format!("storage node {} has no key", node.id)))?;
    let key = sftp::parse_key(&text).map_err(|_| ApiError::internal(format!("the key of storage node {} cannot be read", node.id)))?;

    Ok(Target { host: node.host.clone(), port: node.port, username: node.username.clone(), host_key: node.host_key.clone(), key: std::sync::Arc::new(key) })
}

fn text_of(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Notes that `node_id` worked just now.
pub fn mark_ok(app: &App, node_id: Id, now: DateTime<Utc>) -> ApiResult<()> {
    app.db.write(|tx| {
        tx.execute(
            "UPDATE e2e_storage_node SET last_ok_at = ?2, last_error = NULL, retry_after = NULL, host_key_seen = NULL WHERE id = ?1",
            (node_id, text_of(now)),
        )?;
        Ok(())
    })
}

/// Notes that `node_id` failed with `error`: it is left alone for `BACKOFF_SECONDS`, and a host key
/// that changed is remembered for the operator to see.
pub fn mark_failed(app: &App, node_id: Id, error: &SshError, now: DateTime<Utc>) -> ApiResult<()> {
    let seen = match error {
        SshError::HostKeyChanged { seen } => Some(seen.clone()),
        _ => None,
    };
    let retry = text_of(now + chrono::Duration::seconds(BACKOFF_SECONDS));
    tracing::warn!("storage node {node_id} {}", error.describe());

    app.db.write(|tx| {
        tx.execute(
            "UPDATE e2e_storage_node SET last_error = ?2, retry_after = ?3, host_key_seen = coalesce(?4, host_key_seen) WHERE id = ?1",
            (node_id, error.describe(), retry, seen),
        )?;
        Ok(())
    })
}

pub fn default_node(connection: &Connection) -> ApiResult<Option<Id>> {
    get_setting::<Id>(connection, DEFAULT_SETTING)
}

fn status_of(node: &Node) -> E2eStorageNodeStatus {
    if node.host_key_seen.is_some() {
        E2eStorageNodeStatus::HostKeyChanged
    } else if node.last_error.is_some() {
        E2eStorageNodeStatus::Failing
    } else if !node.enabled {
        E2eStorageNodeStatus::Disabled
    } else if node.last_ok_at.is_none() {
        E2eStorageNodeStatus::Unchecked
    } else {
        E2eStorageNodeStatus::Ok
    }
}

fn count(connection: &Connection, sql: &str, id: Id) -> ApiResult<i64> {
    Ok(connection.query_row(sql, [id], |row| row.get(0))?)
}

/// A node as the operator sees it: never its private key, only the public half to authorize.
fn shown(app: &App, connection: &Connection, node: Node, default: Option<Id>) -> ApiResult<E2eStorageNode> {
    let public_key = match get_secret(connection, &app.config.secret_key, &key_secret(node.id))? {
        Some(text) => sftp::parse_key(&text).ok().and_then(|key| sftp::public_line(&key).ok()).unwrap_or_default(),
        None => String::new(),
    };
    // What waits to move to it: the recordings of the organizations that chose it, and of those
    // that follow the default when it is the default.
    let pending_moves: i64 = connection.query_row(
        "SELECT count(*) FROM e2e_artifact a LEFT JOIN e2e_org_storage_node o ON o.org_id = a.org_id
         WHERE a.node_id IS NULL AND a.kind = 'video' AND (CASE WHEN o.org_id IS NULL THEN ?2 ELSE o.node_id END) = ?1",
        (node.id, default),
        |row| row.get(0),
    )?;
    let (files, bytes): (i64, i64) =
        connection.query_row("SELECT count(*), coalesce(sum(size), 0) FROM e2e_artifact WHERE node_id = ?1", [node.id], |row| Ok((row.get(0)?, row.get(1)?)))?;

    Ok(E2eStorageNode {
        status: status_of(&node),
        id: node.id,
        name: node.name,
        host: node.host,
        port: i64::from(node.port),
        username: node.username,
        root_path: node.root_path,
        host_key_sha256: node.host_key,
        reserve_bytes: node.reserve_bytes,
        enabled: node.enabled,
        public_key,
        last_ok_at: node.last_ok_at,
        last_error: node.last_error,
        retry_after: node.retry_after,
        host_key_seen: node.host_key_seen,
        created_at: node.created_at,
        files,
        bytes,
        pending_moves,
        pending_removals: count(connection, "SELECT count(*) FROM e2e_storage_node_removal WHERE node_id = ?1", node.id)?,
        is_default: default == Some(node.id),
    })
}

/// Every node, the default, and which node each organization's recordings go to.
pub fn overview(app: &App, connection: &Connection) -> ApiResult<E2eStorageNodes> {
    let default = default_node(connection)?;
    let nodes = query_all(connection, &format!("SELECT {COLUMNS} FROM e2e_storage_node ORDER BY name COLLATE NOCASE, id"), [], node_of)?
        .into_iter()
        .map(|node| shown(app, connection, node, default))
        .collect::<ApiResult<Vec<_>>>()?;
    let organizations = query_all(
        connection,
        "SELECT o.id, o.name, a.org_id IS NOT NULL, a.node_id FROM organization o LEFT JOIN e2e_org_storage_node a ON a.org_id = o.id
         ORDER BY o.name COLLATE NOCASE, o.id",
        [],
        |row| Ok(E2eOrgStorageNode { org_id: row.get(0)?, name: row.get(1)?, own_choice: row.get(2)?, node_id: row.get(3)? }),
    )?;

    Ok(E2eStorageNodes { nodes, default_node_id: default, organizations })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeRequest {
    host: String,
    #[serde(default)]
    port: Option<i64>,
}

fn checked_host(host: &str) -> ApiResult<String> {
    let host = host.trim();

    if host.is_empty() || host.len() > 253 || host.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '\\')) {
        return Err(ApiError::bad_request("The host is a name or an address, such as storage-1.example.com"));
    }

    Ok(host.to_string())
}

fn checked_port(port: Option<i64>) -> ApiResult<u16> {
    let port = port.unwrap_or(22);

    u16::try_from(port).ok().filter(|port| *port > 0).ok_or_else(|| ApiError::bad_request("The port is a number from 1 to 65535"))
}

/// The host key `host` shows, for the operator to confirm before saving the node.
async fn probe(user: AuthUser, Json(request): Json<ProbeRequest>) -> ApiResult<Json<E2eStorageNodeProbe>> {
    user.require_operator()?;
    let (host, port) = (checked_host(&request.host)?, checked_port(request.port)?);
    let shown = sftp::probe(&host, port).await.map_err(|error| ApiError::upstream(format!("{host} cannot be reached over SSH: {}", error.describe())))?;

    Ok(Json(E2eStorageNodeProbe { host_key_sha256: shown }))
}

/// A node as the operator saves it: everything for a new one; what is given, for a change.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NodeRequest {
    name: Option<String>,
    host: Option<String>,
    port: Option<i64>,
    username: Option<String>,
    root_path: Option<String>,
    host_key_sha256: Option<String>,
    reserve_bytes: Option<i64>,
    enabled: Option<bool>,
    /// A private key the operator pastes instead of the one the server makes (OpenSSH form, no
    /// passphrase). Written to the sealed secret and never answered.
    private_key: Option<String>,
}

fn required(value: Option<&str>) -> ApiResult<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 200 && !value.chars().any(char::is_control))
        .map(str::to_string)
        .ok_or_else(|| ApiError::bad_request("A storage node needs a name, a host, a user and a folder"))
}

fn checked_folder(folder: &str) -> ApiResult<String> {
    let folder = folder.trim().trim_end_matches('/');

    if !folder.starts_with('/') || folder.split('/').any(|part| part == "." || part == "..") || folder.chars().any(char::is_control) || folder.contains('\\') {
        return Err(ApiError::bad_request("The folder is an absolute path on the node, such as /srv/recordings"));
    }

    Ok(folder.to_string())
}

fn checked_host_key(text: Option<&str>) -> ApiResult<String> {
    let text = text.map(str::trim).unwrap_or("");
    let digest = text.strip_prefix("SHA256:").unwrap_or("");

    if digest.len() < 40 || digest.len() > 50 || !digest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')) {
        return Err(ApiError::bad_request("Confirm the node's host key: probe the node and confirm the fingerprint it shows"));
    }

    Ok(text.to_string())
}

fn checked_reserve(reserve: Option<i64>) -> ApiResult<i64> {
    let reserve = reserve.unwrap_or(0);

    if !(0..=1 << 50).contains(&reserve) {
        return Err(ApiError::bad_request("The reserve is a number of bytes, 0 or more"));
    }

    Ok(reserve)
}

/// The private key pasted, checked and written back in OpenSSH form; or a new one when none is.
fn key_text(pasted: Option<&str>) -> ApiResult<Option<String>> {
    let Some(pasted) = pasted.map(str::trim).filter(|text| !text.is_empty()) else { return Ok(None) };

    match sftp::parse_key(pasted) {
        Ok(key) => Ok(Some(key.to_openssh(russh::keys::ssh_key::LineEnding::LF).map_err(|error| ApiError::internal(error.to_string()))?.to_string())),
        Err(sftp::KeyProblem::Passphrase) => Err(ApiError::bad_request("This private key has a passphrase; paste one without")),
        Err(sftp::KeyProblem::Unreadable) => Err(ApiError::bad_request("This private key cannot be read; paste it in OpenSSH form")),
    }
}

async fn list(State(app): State<App>, user: AuthUser) -> ApiResult<Json<E2eStorageNodes>> {
    user.require_operator()?;
    app.run(|app| app.read(|connection| overview(app, connection))).await.map(Json)
}

async fn create(State(app): State<App>, user: AuthUser, Json(request): Json<NodeRequest>) -> ApiResult<Json<E2eStorageNode>> {
    user.require_operator()?;
    let name = required(request.name.as_deref())?;
    let host = checked_host(&required(request.host.as_deref())?)?;
    let port = checked_port(request.port)?;
    let username = required(request.username.as_deref())?;
    let root_path = checked_folder(&required(request.root_path.as_deref())?)?;
    let host_key = checked_host_key(request.host_key_sha256.as_deref())?;
    let reserve = checked_reserve(request.reserve_bytes)?;
    let key = match key_text(request.private_key.as_deref())? {
        Some(pasted) => pasted,
        None => sftp::generate_key().map_err(ApiError::internal)?.0,
    };

    app.run(move |app| {
        let id = app.db.write(|tx| {
            tx.execute(
                "INSERT INTO e2e_storage_node (name, host, port, username, root_path, host_key_sha256, reserve_bytes, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                (&name, &host, port, &username, &root_path, &host_key, reserve, request.enabled.unwrap_or(true), text_of(Utc::now())),
            )?;
            let id = tx.last_insert_rowid();
            set_secret(tx, &app.config.secret_key, &key_secret(id), &key)?;

            Ok(id)
        })?;
        tracing::info!("storage node {id} ({name}) added: {username}@{host}:{port}{root_path}");

        app.read(|connection| shown(app, connection, existing(connection, id)?, default_node(connection)?))
    })
    .await
    .map(Json)
}

/// Changes a node. A new host key confirmed clears the mark of one that changed; a new private key
/// replaces the old one, whose public half then no longer gets in.
async fn update(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(request): Json<NodeRequest>) -> ApiResult<Json<E2eStorageNode>> {
    user.require_operator()?;
    let key = key_text(request.private_key.as_deref())?;

    app.run(move |app| {
        app.db.write(|tx| {
            let mut node = existing(tx, id)?;

            if let Some(name) = request.name.as_deref() {
                node.name = required(Some(name))?;
            }

            if let Some(host) = request.host.as_deref() {
                node.host = checked_host(host)?;
            }

            if request.port.is_some() {
                node.port = checked_port(request.port)?;
            }

            if let Some(username) = request.username.as_deref() {
                node.username = required(Some(username))?;
            }

            if let Some(folder) = request.root_path.as_deref() {
                node.root_path = checked_folder(folder)?;
            }

            if request.reserve_bytes.is_some() {
                node.reserve_bytes = checked_reserve(request.reserve_bytes)?;
            }

            if let Some(enabled) = request.enabled {
                node.enabled = enabled;
            }

            // A changed address or key is tried at once, and judged afresh.
            let fresh = request.host_key_sha256.is_some() || request.host.is_some() || request.port.is_some() || request.username.is_some() || key.is_some();

            if let Some(host_key) = request.host_key_sha256.as_deref() {
                node.host_key = checked_host_key(Some(host_key))?;
            }

            tx.execute(
                "UPDATE e2e_storage_node SET name = ?2, host = ?3, port = ?4, username = ?5, root_path = ?6, host_key_sha256 = ?7, reserve_bytes = ?8, enabled = ?9
                 WHERE id = ?1",
                (id, &node.name, &node.host, node.port, &node.username, &node.root_path, &node.host_key, node.reserve_bytes, node.enabled),
            )?;

            if fresh {
                tx.execute("UPDATE e2e_storage_node SET last_error = NULL, retry_after = NULL, host_key_seen = NULL WHERE id = ?1", [id])?;
            }

            if let Some(key) = &key {
                set_secret(tx, &app.config.secret_key, &key_secret(id), key)?;
            }

            Ok(())
        })?;

        app.read(|connection| shown(app, connection, existing(connection, id)?, default_node(connection)?))
    })
    .await
    .map(Json)
}

/// Deletes a node that holds nothing any more: no recording on it and no file waiting to be removed
/// from it. Organizations that chose it follow the instance's default again; a default that was it
/// is cleared.
async fn remove(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> ApiResult<Json<Value>> {
    user.require_operator()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let node = existing(tx, id)?;

            if count(tx, "SELECT count(*) FROM e2e_artifact WHERE node_id = ?1", id)? > 0 {
                return Err(ApiError::conflict("Recordings are still kept on this storage node; switch it off instead, so that it takes no new ones"));
            }

            if count(tx, "SELECT count(*) FROM e2e_storage_node_removal WHERE node_id = ?1", id)? > 0 {
                return Err(ApiError::conflict("Files on this storage node still wait to be removed; delete it once they are gone"));
            }

            let chosen: Vec<Id> = query_all(tx, "SELECT org_id FROM e2e_org_storage_node WHERE node_id = ?1", [id], |row| row.get(0))?;

            for org_id in chosen {
                set_assignment(tx, &user, org_id, Assignment::Default)?;
            }

            if default_node(tx)? == Some(id) {
                tx.execute("DELETE FROM setting WHERE key = ?1", [DEFAULT_SETTING])?;
            }

            tx.execute("DELETE FROM e2e_storage_node WHERE id = ?1", [id])?;
            clear_secret(tx, &key_secret(id))?;
            tracing::info!("storage node {id} ({}) deleted", node.name);

            Ok(())
        })
    })
    .await?;

    Ok(Json(Value::Null))
}

/// Connects to the node, writes a file there and removes it: whether it can take recordings, and
/// what is free on it. The node's status says the same afterwards.
async fn check(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> ApiResult<Json<E2eStorageNodeCheck>> {
    user.require_operator()?;
    let (node, target) = app
        .run(move |app| {
            app.read(|connection| {
                let node = existing(connection, id)?;
                let target = target(app, connection, &node)?;
                Ok((node, target))
            })
        })
        .await?;
    let checked = sftp::check(&target, &node.root_path).await;
    let now = Utc::now();

    let answer = match checked {
        Ok(free) => {
            mark_ok(&app, id, now)?;
            E2eStorageNodeCheck { ok: true, error: None, free_bytes: free.map(|free| i64::try_from(free).unwrap_or(i64::MAX)) }
        }
        Err(error) => {
            mark_failed(&app, id, &error, now)?;
            E2eStorageNodeCheck { ok: false, error: Some(error.describe()), free_bytes: None }
        }
    };

    Ok(Json(answer))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultRequest {
    node_id: Option<Id>,
}

/// The node the recordings of organizations without a choice of their own go to; none: the data
/// directory. Recordings already on another node stay there.
async fn set_default(State(app): State<App>, user: AuthUser, Json(request): Json<DefaultRequest>) -> ApiResult<Json<E2eStorageNodes>> {
    user.require_operator()?;
    app.run(move |app| {
        app.db.write(|tx| {
            match request.node_id {
                Some(id) => {
                    existing(tx, id)?;
                    set_setting(tx, DEFAULT_SETTING, &id)?;
                }
                None => {
                    tx.execute("DELETE FROM setting WHERE key = ?1", [DEFAULT_SETTING])?;
                }
            }

            Ok(())
        })?;

        app.read(|connection| overview(app, connection))
    })
    .await
    .map(Json)
}

/// Where an organization's recordings go.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Assignment {
    /// The instance's default.
    Default,
    /// The data directory, whatever the default.
    Local,
    Node(Id),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignRequest {
    /// True: the organization follows the instance's default, and `node_id` is not read.
    follow_default: bool,
    /// The node; none: the data directory.
    #[serde(default)]
    node_id: Option<Id>,
}

/// How the organization's audit log names a choice.
fn named(connection: &Connection, assignment: Assignment) -> ApiResult<Value> {
    Ok(match assignment {
        Assignment::Default => json!("the instance's default"),
        Assignment::Local => json!("the server's data directory"),
        Assignment::Node(id) => json!(node(connection, id)?.map(|node| node.name).unwrap_or_else(|| format!("node {id}"))),
    })
}

/// Sets where `org_id`'s recordings go, and writes the change to its audit log as the operator's.
fn set_assignment(tx: &hub_app::Tx, user: &AuthUser, org_id: Id, assignment: Assignment) -> ApiResult<()> {
    let org_name: String = query_one(tx, "SELECT name FROM organization WHERE id = ?1", [org_id], |row| row.get(0))?.ok_or_else(|| ApiError::not_found("Organization"))?;
    let before = match query_one(tx, "SELECT node_id FROM e2e_org_storage_node WHERE org_id = ?1", [org_id], |row| row.get::<_, Option<Id>>(0))? {
        None => Assignment::Default,
        Some(None) => Assignment::Local,
        Some(Some(id)) => Assignment::Node(id),
    };

    if before == assignment {
        return Ok(());
    }

    let detail = json!({ "changes": { "storageNode": audit::change(named(tx, before)?, named(tx, assignment)?) } });

    match assignment {
        Assignment::Default => tx.execute("DELETE FROM e2e_org_storage_node WHERE org_id = ?1", [org_id])?,
        Assignment::Local => tx.execute(
            "INSERT INTO e2e_org_storage_node (org_id, node_id) VALUES (?1, NULL) ON CONFLICT (org_id) DO UPDATE SET node_id = NULL",
            [org_id],
        )?,
        Assignment::Node(id) => tx.execute(
            "INSERT INTO e2e_org_storage_node (org_id, node_id) VALUES (?1, ?2) ON CONFLICT (org_id) DO UPDATE SET node_id = excluded.node_id",
            (org_id, id),
        )?,
    };

    let shown = audit::as_operator(tx, &user.actor(), org_id)?;
    let target = AuditTarget::new("settings", Some(org_id), format!("Storage of test recordings ({org_name})"));
    audit::record(tx, &shown, org_id, AuditKind::SettingsChanged, target, detail)
}

/// Where one organization's recordings go: the instance's default, the data directory, or a node.
/// Recordings already on a node stay where they are.
async fn assign(State(app): State<App>, user: AuthUser, Path(org_id): Path<Id>, Json(request): Json<AssignRequest>) -> ApiResult<Json<E2eStorageNodes>> {
    user.require_operator()?;
    app.run(move |app| {
        app.write(user.actor(), |tx| {
            let assignment = match (request.follow_default, request.node_id) {
                (true, _) => Assignment::Default,
                (false, None) => Assignment::Local,
                (false, Some(id)) => {
                    existing(tx, id)?;
                    Assignment::Node(id)
                }
            };

            set_assignment(tx, &user, org_id, assignment)
        })?;

        app.read(|connection| overview(app, connection))
    })
    .await
    .map(Json)
}
