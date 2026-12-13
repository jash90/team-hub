//! The SSH side of storage nodes (`storage_nodes.rs`): a connection to a node, made with the key
//! the server keeps for it and only to the host key the operator confirmed, and the few file
//! operations recordings need over SFTP. A node's connection is kept and used again, for the
//! player's many range requests above all, until it breaks, goes unused for five minutes or the
//! node's settings change; the next use connects again.
//!
//! Nodes are the operator's, who runs the instance: unlike the addresses an organization's owners
//! set (`hub_app::outbound`), a node may be on a private network, and often is.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use hub_core::Id;
use russh::client;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{OpenFlags, StatusCode};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

/// How long a node has to answer and to take the key.
const CONNECT_WITHIN: Duration = Duration::from_secs(8);
/// A kept connection unused this long is closed.
const IDLE: Duration = Duration::from_secs(300);
/// How long one SFTP request may wait for its answer.
const REQUEST_WITHIN_SECS: u64 = 30;
/// What the probe file of a check is called, inside the node's folder.
const PROBE_NAME: &str = ".team-hub-check";

/// Why something could not be done on a node.
#[derive(Debug, Clone, PartialEq)]
pub enum SshError {
    /// The node did not answer, the connection broke, or SSH failed on the way.
    Unreachable(String),
    /// The node showed another host key than the one the operator confirmed: nothing is sent to it.
    HostKeyChanged { seen: String },
    /// The node refused the key: its public half is not in the user's `authorized_keys`.
    KeyRefused,
    /// The node took the request and said no, as SFTP says it.
    Failed(String),
    /// There is no such file on the node.
    Missing,
}

impl SshError {
    /// The error as the operator reads it, in the node's status.
    pub fn describe(&self) -> String {
        match self {
            SshError::Unreachable(why) => format!("cannot be reached: {why}"),
            SshError::HostKeyChanged { seen } => format!("its host key changed to {seen}; confirm it again if that is expected"),
            SshError::KeyRefused => "refused the key: add the public key to the user's authorized_keys".to_string(),
            SshError::Failed(why) => why.clone(),
            SshError::Missing => "no such file".to_string(),
        }
    }
}

/// Where a node is and how to get in: what a connection is made with.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub username: String,
    /// The fingerprint of the host key the operator confirmed (`SHA256:…`).
    pub host_key: String,
    pub key: Arc<PrivateKey>,
}

/// The fingerprint of a public key as `ssh-keygen -l` prints it: `SHA256:` and base64.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// A new ed25519 key for a node: the private half in OpenSSH form, kept sealed by the server, and
/// the public half as a line of `authorized_keys`.
pub fn generate_key() -> Result<(String, String), String> {
    // 32 random bytes, from the server's own source of them (`random_token` is their hex).
    let random = hub_app::auth::random_token().map_err(|error| error.message)?;
    let seed: [u8; 32] = hex::decode(random).ok().and_then(|bytes| bytes.try_into().ok()).ok_or("no random bytes")?;
    let keypair = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed);
    let key = PrivateKey::from(keypair);
    let private = key.to_openssh(russh::keys::ssh_key::LineEnding::LF).map_err(|error| error.to_string())?;

    Ok((private.to_string(), public_line(&key)?))
}

/// The public half of `key` as a line of `authorized_keys`, named for what it is.
pub fn public_line(key: &PrivateKey) -> Result<String, String> {
    let mut public = key.public_key().clone();
    public.set_comment("team-hub-storage-node");

    public.to_openssh().map_err(|error| error.to_string())
}

/// Why a pasted private key cannot be used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyProblem {
    /// It has a passphrase: the server would have to keep the passphrase beside it.
    Passphrase,
    Unreadable,
}

/// A private key the operator pasted, in OpenSSH (or PEM) form, without a passphrase.
pub fn parse_key(text: &str) -> Result<PrivateKey, KeyProblem> {
    let key = russh::keys::decode_secret_key(text.trim(), None).map_err(|error| match error {
        russh::keys::Error::KeyIsEncrypted => KeyProblem::Passphrase,
        _ => KeyProblem::Unreadable,
    })?;

    if key.is_encrypted() {
        return Err(KeyProblem::Passphrase);
    }

    Ok(key)
}

/// Checks the node's host key against the confirmed one, and notes what it was.
struct Pinned {
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for Pinned {
    type Error = russh::Error;

    async fn check_server_key(&mut self, server_public_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let seen = fingerprint(&server_public_key.public_key());
        let matches = self.expected.as_deref().is_none_or(|expected| expected == seen);
        *self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(seen);

        Ok(matches)
    }
}

fn config() -> Arc<client::Config> {
    Arc::new(client::Config { keepalive_interval: Some(Duration::from_secs(30)), nodelay: true, ..Default::default() })
}

/// An SSH connection to `host`, made only when it shows the host key `expected` (any, for a probe),
/// and the fingerprint of the key it showed.
async fn open(host: &str, port: u16, expected: Option<&str>) -> Result<(client::Handle<Pinned>, String), SshError> {
    let seen = Arc::new(Mutex::new(None));
    let handler = Pinned { expected: expected.map(str::to_string), seen: seen.clone() };
    let connected = tokio::time::timeout(CONNECT_WITHIN, client::connect(config(), (host, port), handler)).await;
    let shown = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();

    match connected {
        Err(_) => Err(SshError::Unreachable(format!("no answer within {} s", CONNECT_WITHIN.as_secs()))),
        Ok(Ok(handle)) => Ok((handle, shown.unwrap_or_default())),
        Ok(Err(error)) => match (expected, shown) {
            (Some(expected), Some(seen)) if seen != expected => Err(SshError::HostKeyChanged { seen }),
            _ => Err(SshError::Unreachable(error.to_string())),
        },
    }
}

/// The fingerprint of the host key `host` shows, for the operator to confirm before a node is
/// saved. Nothing is sent but the handshake.
pub async fn probe(host: &str, port: u16) -> Result<String, SshError> {
    let (handle, shown) = open(host, port, None).await?;
    let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;

    Ok(shown)
}

/// A connection to a node, signed in, with its SFTP session.
pub struct Connection {
    handle: client::Handle<Pinned>,
    pub sftp: SftpSession,
    used: Mutex<Instant>,
}

impl Connection {
    fn touch(&self) {
        *self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now();
    }

    fn idle(&self) -> Duration {
        self.used.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).elapsed()
    }
}

async fn connect(target: &Target) -> Result<Connection, SshError> {
    let (mut handle, _) = open(&target.host, target.port, Some(&target.host_key)).await?;
    let broken = |error: russh::Error| SshError::Unreachable(error.to_string());
    // An RSA key signs with the best SHA-2 the node takes; this build has no SHA-1.
    let hash = match target.key.algorithm() {
        Algorithm::Rsa { .. } => handle.best_supported_rsa_hash().await.ok().flatten().flatten().or(Some(HashAlg::Sha256)),
        _ => None,
    };
    let signed_in = tokio::time::timeout(CONNECT_WITHIN, handle.authenticate_publickey(&target.username, PrivateKeyWithHashAlg::new(target.key.clone(), hash)))
        .await
        .map_err(|_| SshError::Unreachable(format!("no answer to the key within {} s", CONNECT_WITHIN.as_secs())))?
        .map_err(broken)?;

    if !signed_in.success() {
        return Err(SshError::KeyRefused);
    }

    let channel = handle.channel_open_session().await.map_err(broken)?;
    channel.request_subsystem(true, "sftp").await.map_err(broken)?;
    let sftp = SftpSession::new(channel.into_stream()).await.map_err(|error| SshError::Unreachable(format!("no SFTP: {error}")))?;
    sftp.set_timeout(REQUEST_WITHIN_SECS);

    Ok(Connection { handle, sftp, used: Mutex::new(Instant::now()) })
}

/// The connections kept, by everything they were made with: a node whose address, user, host key
/// or key changed gets a new one. Not by the node's id, which another instance in the same process
/// (the tests) gives too.
static CONNECTIONS: LazyLock<Mutex<HashMap<String, Arc<Connection>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_key(target: &Target) -> String {
    format!("{}\n{}\n{}\n{}\n{}", target.host, target.port, target.username, target.host_key, fingerprint(target.key.public_key()))
}

fn connections() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Connection>>> {
    CONNECTIONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The node's kept connection, or a new one.
pub async fn connection(target: &Target) -> Result<Arc<Connection>, SshError> {
    let key = cache_key(target);

    {
        let mut kept = connections();
        kept.retain(|_, connection| !connection.handle.is_closed() && connection.idle() < IDLE);

        if let Some(found) = kept.get(&key) {
            found.touch();
            return Ok(found.clone());
        }
    }

    let made = Arc::new(connect(target).await?);
    connections().insert(key, made.clone());

    Ok(made)
}

/// Drops the node's kept connection, after it failed: the next use connects again.
pub fn forget(target: &Target) {
    connections().remove(&cache_key(target));
}

/// What an SFTP error means; one that is not the node's answer drops the connection.
fn failed(target: &Target, error: SftpError) -> SshError {
    match error {
        SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile => SshError::Missing,
        SftpError::Status(status) => SshError::Failed(format!("{}: {}", status.status_code, status.error_message)),
        other => {
            forget(target);
            SshError::Unreachable(other.to_string())
        }
    }
}

fn io_failed(target: &Target, error: std::io::Error) -> SshError {
    forget(target);
    SshError::Unreachable(error.to_string())
}

/// The folder of run `run_id`'s files on a node whose folder is `root`.
pub fn run_folder(root: &str, run_id: Id) -> String {
    format!("{}/{run_id}", root.trim_end_matches('/'))
}

/// The place of the file `stored` of run `run_id`.
pub fn file_path(root: &str, run_id: Id, stored: &str) -> String {
    format!("{}/{stored}", run_folder(root, run_id))
}

/// Makes `folder` unless it is there already.
async fn make_folder(target: &Target, sftp: &SftpSession, folder: &str) -> Result<(), SshError> {
    match sftp.create_dir(folder).await {
        Ok(()) => Ok(()),
        Err(error) => match sftp.metadata(folder).await {
            Ok(found) if found.is_dir() => Ok(()),
            _ => Err(failed(target, error)),
        },
    }
}

/// Copies the local file `local` to the node as the file `stored` of run `run_id`: written under a
/// name of its own (`.part`), renamed into place once complete, and its size checked. Answers the
/// size on the node. A copy left by an earlier attempt is replaced.
pub async fn put_file(target: &Target, root: &str, run_id: Id, stored: &str, local: &std::path::Path) -> Result<u64, SshError> {
    let connection = connection(target).await?;
    let sftp = &connection.sftp;
    let expected = tokio::fs::metadata(local).await.map_err(|error| SshError::Failed(format!("the local file: {error}")))?.len();
    let folder = run_folder(root, run_id);
    make_folder(target, sftp, &folder).await?;

    let (part, place) = (format!("{folder}/{stored}.part"), file_path(root, run_id, stored));
    let mut source = tokio::fs::File::open(local).await.map_err(|error| SshError::Failed(format!("the local file: {error}")))?;
    let mut remote = sftp.open_with_flags(&part, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await.map_err(|error| failed(target, error))?;
    tokio::io::copy(&mut source, &mut remote).await.map_err(|error| io_failed(target, error))?;
    // Waits for every write to be acknowledged: a file merely dropped would hide a failed one.
    remote.shutdown().await.map_err(|error| io_failed(target, error))?;

    // Into place, over a copy an attempt that stopped after its rename may have left.
    if !sftp.posix_rename(&part, &place).await.map_err(|error| failed(target, error))? {
        match sftp.remove_file(&place).await {
            Ok(()) => {}
            Err(error) => match failed(target, error) {
                SshError::Missing => {}
                other => return Err(other),
            },
        }
        sftp.rename(&part, &place).await.map_err(|error| failed(target, error))?;
    }

    let size = sftp.metadata(&place).await.map_err(|error| failed(target, error))?.size.unwrap_or(0);

    if size != expected {
        return Err(SshError::Failed(format!("the copy on the node has {size} bytes, not {expected}")));
    }

    Ok(size)
}

/// Removes the file `stored` of run `run_id` from the node, any part of it an attempt to move it
/// left, and the run's folder once it is empty. A file that is not there is gone already.
pub async fn remove_file(target: &Target, root: &str, run_id: Id, stored: &str) -> Result<(), SshError> {
    let connection = connection(target).await?;

    match connection.sftp.remove_file(file_path(root, run_id, stored)).await {
        Ok(()) => {}
        Err(error) => match failed(target, error) {
            SshError::Missing => {}
            other => return Err(other),
        },
    }

    // Best effort: a part an attempt to move it left, and the run's folder, which stays while it
    // still holds files.
    let _ = connection.sftp.remove_file(format!("{}.part", file_path(root, run_id, stored))).await;
    let _ = connection.sftp.remove_dir(run_folder(root, run_id)).await;

    Ok(())
}

/// What is free on the node's file system for its user, when its SFTP server says
/// (`statvfs@openssh.com`, OpenSSH has it); none when it does not.
pub async fn free_bytes(target: &Target, root: &str) -> Result<Option<u64>, SshError> {
    let connection = connection(target).await?;
    let info = connection.sftp.fs_info(root).await.map_err(|error| failed(target, error))?;

    Ok(info.map(|info| info.blocks_avail.saturating_mul(info.fragment_size)))
}

/// The file `stored` of run `run_id` on the node, opened at `start`, and its size; with the
/// connection it is read over, which the reader keeps.
pub async fn open_at(target: &Target, root: &str, run_id: Id, stored: &str, start: u64) -> Result<(Arc<Connection>, File), SshError> {
    let connection = connection(target).await?;
    let mut file = connection.sftp.open(file_path(root, run_id, stored)).await.map_err(|error| failed(target, error))?;

    if start > 0 {
        file.seek(std::io::SeekFrom::Start(start)).await.map_err(|error| io_failed(target, error))?;
    }

    Ok((connection, file))
}

/// The size of the file `stored` of run `run_id` on the node.
pub async fn file_size(target: &Target, root: &str, run_id: Id, stored: &str) -> Result<u64, SshError> {
    let connection = connection(target).await?;
    let found = connection.sftp.metadata(file_path(root, run_id, stored)).await.map_err(|error| failed(target, error))?;

    Ok(found.size.unwrap_or(0))
}

/// Connects, writes a small file into the node's folder, reads its size back and removes it:
/// whether the node can take recordings. Answers what is free there, when the node says.
pub async fn check(target: &Target, root: &str) -> Result<Option<u64>, SshError> {
    forget(target);
    let connection = connection(target).await?;
    let sftp = &connection.sftp;
    let probe = format!("{}/{PROBE_NAME}", root.trim_end_matches('/'));
    let written = b"team-hub storage node check\n";

    let mut file = sftp.open_with_flags(&probe, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await.map_err(|error| failed(target, error))?;
    file.write_all(written).await.map_err(|error| io_failed(target, error))?;
    file.shutdown().await.map_err(|error| io_failed(target, error))?;
    let size = sftp.metadata(&probe).await.map_err(|error| failed(target, error))?.size.unwrap_or(0);
    sftp.remove_file(&probe).await.map_err(|error| failed(target, error))?;

    if size != written.len() as u64 {
        return Err(SshError::Failed(format!("a file written there has {size} bytes, not {}", written.len())));
    }

    free_bytes(target, root).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_reads_back_and_its_public_half_is_a_line_of_authorized_keys() {
        let (private, public) = generate_key().unwrap();
        assert!(private.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(public.starts_with("ssh-ed25519 ") && public.ends_with(" team-hub-storage-node"), "{public}");

        let key = parse_key(&private).unwrap();
        assert_eq!(public_line(&key).unwrap(), public);
        assert!(fingerprint(key.public_key()).starts_with("SHA256:"));

        assert_eq!(parse_key("not a key").unwrap_err(), KeyProblem::Unreadable);
    }

    #[test]
    fn files_are_kept_in_a_folder_per_run() {
        assert_eq!(file_path("/srv/recordings/", 12, "abc"), "/srv/recordings/12/abc");
        assert_eq!(run_folder("/srv/recordings", 12), "/srv/recordings/12");
    }
}
