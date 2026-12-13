//! Recordings on their way to storage nodes and back (`storage_nodes.rs`): the mover that copies
//! them there from the data directory, the worker that removes from a node the files whose rows
//! are gone, and serving a recording from its node, a byte range at a time.
//!
//! A node that cannot be reached costs nothing but time: its recordings wait under the data
//! directory and are moved once it answers again, the files it should drop wait in the removal
//! journal, and a recording already on it is answered with 503 saying which node it is on. The
//! mover and the worker leave a node that failed alone for `storage_nodes::BACKOFF_SECONDS`.

use std::collections::BTreeMap;

use axum::body::{Body, Bytes};
use axum::http::header::{HeaderValue, ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use hub_app::db::query_all;
use hub_app::{ApiError, ApiResult, App};
use hub_core::Id;
use tokio::io::AsyncReadExt;

use crate::artifacts::{self, Kind};
use crate::sftp::{self, SshError};
use crate::storage_nodes::{self, mark_failed, mark_ok};

/// Recordings the mover copies at most in one turn, so that a turn ends in reasonable time.
const MOVE_BATCH: i64 = 20;
/// Files the removal worker removes at most in one turn.
const REMOVAL_BATCH: i64 = 200;
/// What one read from a node and one piece of a response hold.
const CHUNK: usize = 64 * 1024;

fn text_of(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A name the server made for a file: letters, digits, `-` and `_`. Nothing else is ever sent to a node.
fn plain(stored: &str) -> bool {
    !stored.is_empty() && stored.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

struct Waiting {
    id: Id,
    run_id: Id,
    stored: String,
    size: i64,
}

/// Copies recordings still under the data directory to the node their organization's choice (or
/// the instance's default) names, a batch at a time: each to `<run>/<name>.part` on the node,
/// renamed into place, its size checked, then the row marked as on the node and the local file
/// removed. A row that went meanwhile leaves its copy to the removal journal. A node that is off,
/// failed lately, or would have less free than its reserve takes nothing; its recordings stay where
/// they are. Answers how many moved: `MOVE_BATCH` at most, past any number of rows whose file is not
/// under the data directory (those are passed over, never moved, and must not hold up the rest).
pub async fn move_recordings(app: &App, now: DateTime<Utc>) -> ApiResult<usize> {
    let (mut moved, mut after) = (0, 0);

    while moved < MOVE_BATCH as usize {
        match move_page(app, now, after).await? {
            (_, None) => break,
            (page, Some(last)) => {
                moved += page;
                after = last;
            }
        }
    }

    Ok(moved)
}

/// One page of `move_recordings`: the waiting recordings with ids above `after`. Answers how many
/// moved and the last id looked at, none when there was nothing left to look at.
async fn move_page(app: &App, now: DateTime<Utc>, after: Id) -> ApiResult<(usize, Option<Id>)> {
    let waiting: Vec<(Id, Waiting)> = app.read(|connection| {
        let default = storage_nodes::default_node(connection)?;

        query_all(
            connection,
            "SELECT n.id, a.id, a.run_id, a.stored, a.size FROM e2e_artifact a
             LEFT JOIN e2e_org_storage_node o ON o.org_id = a.org_id
             JOIN e2e_storage_node n ON n.id = (CASE WHEN o.org_id IS NULL THEN ?1 ELSE o.node_id END)
             WHERE a.node_id IS NULL AND a.kind = ?2 AND n.enabled AND (n.retry_after IS NULL OR n.retry_after <= ?3) AND a.id > ?5
             ORDER BY a.id LIMIT ?4",
            (default, Kind::Video.as_str(), text_of(now), MOVE_BATCH, after),
            |row| Ok((row.get(0)?, Waiting { id: row.get(1)?, run_id: row.get(2)?, stored: row.get(3)?, size: row.get(4)? })),
        )
    })?;
    let Some(last) = waiting.iter().map(|(_, file)| file.id).max() else { return Ok((0, None)) };
    let mut by_node: BTreeMap<Id, Vec<Waiting>> = BTreeMap::new();

    for (node_id, file) in waiting {
        by_node.entry(node_id).or_default().push(file);
    }

    let mut moved = 0;

    for (node_id, files) in by_node {
        let Some(node) = app.read(|connection| storage_nodes::node(connection, node_id))? else { continue };
        let target = app.read(|connection| storage_nodes::target(app, connection, &node))?;

        let mut room = match sftp::free_bytes(&target, &node.root_path).await {
            Ok(free) => free.map(|free| free.saturating_sub(u64::try_from(node.reserve_bytes).unwrap_or(0))),
            Err(error) => {
                mark_failed(app, node_id, &error, now)?;
                continue;
            }
        };
        let mut failed = false;

        for file in files {
            let size = u64::try_from(file.size).unwrap_or(0);

            if room.is_some_and(|room| size > room) {
                let short = SshError::Failed(format!("has less free than its reserve of {} bytes; recordings wait under the data directory", node.reserve_bytes));
                mark_failed(app, node_id, &short, now)?;
                failed = true;
                break;
            }

            let local = artifacts::run_dir(app, file.run_id).join(&file.stored);

            // A row whose file is not here (not a plain name, or gone) is not the node's problem.
            if !plain(&file.stored) || !std::fs::symlink_metadata(&local).is_ok_and(|metadata| metadata.file_type().is_file()) {
                continue;
            }

            if let Err(error) = sftp::put_file(&target, &node.root_path, file.run_id, &file.stored, &local).await {
                mark_failed(app, node_id, &error, now)?;
                failed = true;
                break;
            }

            let kept = app.db.write(|tx| {
                let marked = tx.execute("UPDATE e2e_artifact SET node_id = ?1 WHERE id = ?2 AND node_id IS NULL", (node_id, file.id))?;

                if marked == 0 {
                    tx.execute(
                        "INSERT INTO e2e_storage_node_removal (node_id, run_id, stored, queued_at) VALUES (?1, ?2, ?3, ?4)",
                        (node_id, file.run_id, &file.stored, text_of(now)),
                    )?;
                }

                Ok(marked == 1)
            })?;

            if kept {
                artifacts::remove_stored(app, file.run_id, &file.stored);
                moved += 1;
            }

            room = room.map(|room| room.saturating_sub(size));
        }

        if !failed {
            mark_ok(app, node_id, now)?;
        }
    }

    Ok((moved, Some(last)))
}

/// Removes from their nodes the files whose rows went (`e2e_storage_node_removal`), and each run's
/// folder there once it is empty. A file that is not there any more counts as removed. A node that
/// cannot be reached keeps its files in the journal, and is tried again after its backoff, switched
/// off or not; a file the node refuses to remove waits too, behind the others, without holding up
/// the node. Answers how many went.
pub async fn remove_pending(app: &App, now: DateTime<Utc>) -> ApiResult<usize> {
    let pending: Vec<(Id, Id, Id, String)> = app.read(|connection| {
        query_all(
            connection,
            "SELECT r.node_id, r.id, r.run_id, r.stored FROM e2e_storage_node_removal r JOIN e2e_storage_node n ON n.id = r.node_id
             WHERE n.retry_after IS NULL OR n.retry_after <= ?1 ORDER BY r.attempts, r.id LIMIT ?2",
            (text_of(now), REMOVAL_BATCH),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
    })?;
    let mut by_node: BTreeMap<Id, Vec<(Id, Id, String)>> = BTreeMap::new();

    for (node_id, id, run_id, stored) in pending {
        by_node.entry(node_id).or_default().push((id, run_id, stored));
    }

    let mut removed = 0;

    for (node_id, files) in by_node {
        let Some(node) = app.read(|connection| storage_nodes::node(connection, node_id))? else { continue };
        let target = app.read(|connection| storage_nodes::target(app, connection, &node))?;
        let mut failed = false;

        for (id, run_id, stored) in files {
            let outcome = if plain(&stored) { sftp::remove_file(&target, &node.root_path, run_id, &stored).await } else { Ok(()) };

            match outcome {
                Ok(()) => {
                    app.db.write(|tx| Ok(tx.execute("DELETE FROM e2e_storage_node_removal WHERE id = ?1", [id])?))?;
                    removed += 1;
                }
                Err(error) => {
                    app.db.write(|tx| {
                        Ok(tx.execute("UPDATE e2e_storage_node_removal SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1", (id, error.describe()))?)
                    })?;

                    // The node said no about this one file (permission denied, say): the next ones
                    // are tried, and the node is not left alone for it, so that moves go on. Only a
                    // node that cannot be talked to waits.
                    if matches!(error, SshError::Failed(_)) {
                        continue;
                    }

                    mark_failed(app, node_id, &error, now)?;
                    failed = true;
                    break;
                }
            }
        }

        if !failed {
            mark_ok(app, node_id, now)?;
        }
    }

    Ok(removed)
}

/// What a `Range` header asks of a file of `size` bytes: one range only (`bytes=a-b`, `a-`, `-n`);
/// anything else is answered whole, as a server may.
#[derive(Debug, PartialEq)]
enum Wanted {
    Whole,
    Part(u64, u64),
    Unsatisfiable,
}

fn wanted(header: Option<&str>, size: u64) -> Wanted {
    let Some(spec) = header.and_then(|header| header.trim().strip_prefix("bytes=")) else { return Wanted::Whole };
    let Some((from, to)) = spec.split_once('-').filter(|_| !spec.contains(',')) else { return Wanted::Whole };
    let number = |text: &str| text.trim().parse::<u64>().ok();

    match (from.trim().is_empty(), to.trim().is_empty()) {
        // The last `n` bytes.
        (true, false) => match number(to) {
            None => Wanted::Whole,
            Some(0) => Wanted::Unsatisfiable,
            Some(_) if size == 0 => Wanted::Unsatisfiable,
            Some(last) => Wanted::Part(size.saturating_sub(last), size - 1),
        },
        (false, true) => match number(from) {
            None => Wanted::Whole,
            Some(start) if start >= size => Wanted::Unsatisfiable,
            Some(start) => Wanted::Part(start, size - 1),
        },
        (false, false) => match (number(from), number(to)) {
            (Some(start), Some(end)) if start <= end => {
                if start >= size {
                    Wanted::Unsatisfiable
                } else {
                    Wanted::Part(start, end.min(size - 1))
                }
            }
            _ => Wanted::Whole,
        },
        (true, true) => Wanted::Whole,
    }
}

/// The recording is on a node that cannot be reached: said with its name, so that whoever watches
/// knows it is not lost.
fn unreachable(name: &str) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "storage_node_unreachable", format!("The recording is on storage node {name}, which cannot be reached now"))
}

/// Serves the file `stored` of run `run_id` from node `node_id`, whole or the one byte range
/// `range` asks for (200 or 206, 416 past its end), streamed as it is read. The caller adds the
/// headers every artifact gets.
pub async fn serve(app: &App, node_id: Id, run_id: Id, stored: &str, range: Option<&HeaderValue>) -> ApiResult<Response> {
    let (node, target) = app
        .run(move |app| {
            app.read(|connection| {
                let node = storage_nodes::node(connection, node_id)?.ok_or_else(|| ApiError::not_found("Artifact"))?;
                let target = storage_nodes::target(app, connection, &node)?;

                Ok((node, target))
            })
        })
        .await?;
    let failed = |error: SshError| match error {
        SshError::Missing => ApiError::not_found("Artifact"),
        other => {
            tracing::warn!("a recording on storage node {node_id} could not be read: {}", other.describe());
            unreachable(&node.name)
        }
    };

    if !plain(stored) {
        return Err(ApiError::not_found("Artifact"));
    }

    let size = sftp::file_size(&target, &node.root_path, run_id, stored).await.map_err(failed)?;
    let range = wanted(range.and_then(|value| value.to_str().ok()), size);

    if range == Wanted::Unsatisfiable {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(CONTENT_RANGE, format!("bytes */{size}"))
            .header(ACCEPT_RANGES, "bytes")
            .body(Body::empty())
            .map_err(|error| ApiError::internal(error.to_string()));
    }

    let (status, start, length) = match range {
        Wanted::Part(start, end) => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        _ => (StatusCode::OK, 0, size),
    };
    let (connection, file) = sftp::open_at(&target, &node.root_path, run_id, stored, start).await.map_err(failed)?;
    // The connection goes with the stream, so that it is kept while the bytes flow.
    let stream = futures_util::stream::unfold((connection, file, length), |(connection, mut file, left)| async move {
        if left == 0 {
            return None;
        }

        let mut buffer = vec![0u8; CHUNK.min(usize::try_from(left).unwrap_or(CHUNK))];

        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buffer)), (connection, file, left - read as u64)))
            }
            Err(error) => Some((Err(error), (connection, file, 0))),
        }
    });

    let mut answer = Response::builder().status(status).header(CONTENT_LENGTH, length).header(ACCEPT_RANGES, "bytes");

    if status == StatusCode::PARTIAL_CONTENT {
        answer = answer.header(CONTENT_RANGE, format!("bytes {start}-{}/{size}", start + length - 1));
    }

    answer.body(Body::from_stream(stream)).map_err(|error| ApiError::internal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_one_part_of_the_file_or_the_whole_of_it() {
        assert_eq!(wanted(None, 100), Wanted::Whole);
        assert_eq!(wanted(Some("bytes=0-9"), 100), Wanted::Part(0, 9));
        assert_eq!(wanted(Some("bytes=90-200"), 100), Wanted::Part(90, 99));
        assert_eq!(wanted(Some("bytes=10-"), 100), Wanted::Part(10, 99));
        assert_eq!(wanted(Some("bytes=-10"), 100), Wanted::Part(90, 99));
        assert_eq!(wanted(Some("bytes=-500"), 100), Wanted::Part(0, 99));
        assert_eq!(wanted(Some("bytes=100-"), 100), Wanted::Unsatisfiable);
        assert_eq!(wanted(Some("bytes=150-160"), 100), Wanted::Unsatisfiable);
        assert_eq!(wanted(Some("bytes=-0"), 100), Wanted::Unsatisfiable);
        assert_eq!(wanted(Some("bytes=0-"), 0), Wanted::Unsatisfiable);
        // What cannot be read, or several ranges, is answered whole.
        assert_eq!(wanted(Some("bytes=9-0"), 100), Wanted::Whole);
        assert_eq!(wanted(Some("bytes=0-1,5-6"), 100), Wanted::Whole);
        assert_eq!(wanted(Some("items=0-1"), 100), Wanted::Whole);
        assert_eq!(wanted(Some("bytes=a-b"), 100), Wanted::Whole);
        assert_eq!(wanted(Some("bytes=-"), 100), Wanted::Whole);
    }

    #[test]
    fn only_names_the_server_made_go_to_a_node() {
        assert!(plain("a1B2-c_3"));
        assert!(!plain(""));
        assert!(!plain("../x"));
        assert!(!plain("a/b"));
    }
}
