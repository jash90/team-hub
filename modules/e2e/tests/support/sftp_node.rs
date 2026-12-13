//! A storage node for tests: an SSH server with SFTP, in this process, on its own runtime, that
//! keeps its files in a temporary folder. It takes only the keys it is told to authorize, can be
//! stopped (connections in use are cut too) and started again on the same port, with the same host
//! key or a new one.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::{PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode, Version};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Shared {
    root: PathBuf,
    authorized: Mutex<Vec<PublicKey>>,
    stopped: AtomicBool,
    sessions: Mutex<Vec<russh::server::Handle>>,
}

pub struct TestNode {
    pub port: u16,
    shared: Arc<Shared>,
    host_key: PrivateKey,
    runtime: Option<tokio::runtime::Runtime>,
    listening: Option<tokio::task::JoinHandle<()>>,
}

fn random_key() -> PrivateKey {
    let mut seed = [0u8; 32];
    let token = hub_app::auth::random_token().unwrap();
    seed.copy_from_slice(&hex::decode(token).unwrap());

    PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed))
}

impl TestNode {
    pub fn start() -> TestNode {
        let root = std::env::temp_dir().join(format!("team-hub-node-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("recordings")).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let shared = Arc::new(Shared { root, authorized: Mutex::new(Vec::new()), stopped: AtomicBool::new(false), sessions: Mutex::new(Vec::new()) });
        let mut node = TestNode { port: 0, shared, host_key: random_key(), runtime: Some(runtime), listening: None };
        node.listen();

        node
    }

    /// Where recordings go on the node: the folder its storage node is set up with.
    pub fn root_path(&self) -> String {
        self.shared.root.join("recordings").to_string_lossy().into_owned()
    }

    pub fn fingerprint(&self) -> String {
        hub_mod_e2e::sftp::fingerprint(self.host_key.public_key())
    }

    /// Takes the key of this line of `authorized_keys`.
    pub fn authorize(&self, line: &str) {
        let key = PublicKey::from_openssh(line.trim()).expect("a public key line");
        self.shared.authorized.lock().unwrap().push(key);
    }

    fn listen(&mut self) {
        let runtime = self.runtime.as_ref().unwrap();
        let _entered = runtime.enter();
        let listener = std::net::TcpListener::bind(("127.0.0.1", self.port)).expect("the node's port");
        listener.set_nonblocking(true).unwrap();
        self.port = listener.local_addr().unwrap().port();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let config = Arc::new(russh::server::Config {
            keys: vec![self.host_key.clone()],
            auth_rejection_time: Duration::ZERO,
            auth_rejection_time_initial: Some(Duration::ZERO),
            ..Default::default()
        });
        let shared = self.shared.clone();
        shared.stopped.store(false, Ordering::SeqCst);

        self.listening = Some(runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let handler = SshSession { shared: shared.clone(), channels: HashMap::new() };

                if let Ok(running) = russh::server::run_stream(config.clone(), stream, handler).await {
                    shared.sessions.lock().unwrap().push(running.handle());
                    tokio::spawn(async move {
                        let _ = running.await;
                    });
                }
            }
        }));
    }

    /// Stops answering: no new connection is taken, and those open are cut.
    pub fn stop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);

        if let Some(listening) = self.listening.take() {
            listening.abort();
        }

        let sessions: Vec<russh::server::Handle> = std::mem::take(&mut *self.shared.sessions.lock().unwrap());
        let runtime = self.runtime.as_ref().unwrap();

        for session in sessions {
            runtime.spawn(async move {
                let _ = session.disconnect(russh::Disconnect::ByApplication, "stopped".to_string(), "en".to_string()).await;
            });
        }

        // The listener goes with its task; give the runtime a moment to drop it.
        std::thread::sleep(Duration::from_millis(100));
    }

    /// Answers again on the same port, with the same host key.
    pub fn restart(&mut self) {
        self.listen();
    }

    /// Answers again on the same port, with another host key.
    pub fn restart_with_another_host_key(&mut self) {
        self.stop();
        self.host_key = random_key();
        self.listen();
    }

    /// The files on the node, as paths inside its recordings folder, sorted.
    pub fn files(&self) -> Vec<String> {
        fn walk(folder: &Path, base: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();

                if path.is_dir() {
                    walk(&path, base, found);
                } else {
                    found.push(path.strip_prefix(base).unwrap().to_string_lossy().into_owned());
                }
            }
        }

        let base = PathBuf::from(self.root_path());
        let mut found = Vec::new();
        walk(&base, &base, &mut found);
        found.sort();

        found
    }

    /// The folders of runs on the node.
    pub fn folders(&self) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(self.root_path())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();

        found
    }

    pub fn read(&self, relative: &str) -> Vec<u8> {
        std::fs::read(Path::new(&self.root_path()).join(relative)).unwrap()
    }
}

impl Drop for TestNode {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }

        let _ = std::fs::remove_dir_all(&self.shared.root);
    }
}

struct SshSession {
    shared: Arc<Shared>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl russh::server::Handler for SshSession {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, _user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let known = self.shared.authorized.lock().unwrap().iter().any(|authorized| authorized.key_data() == key.public_key.key_data());

        Ok(if known && !self.shared.stopped.load(Ordering::SeqCst) { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;

        Ok(())
    }

    async fn subsystem_request(&mut self, channel_id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&channel_id)) {
            ("sftp", Some(channel)) => {
                session.channel_success(channel_id)?;
                russh_sftp::server::run(channel.into_stream(), Files { shared: self.shared.clone(), open: HashMap::new(), next: 0 }).await;
            }
            _ => session.channel_failure(channel_id)?,
        }

        Ok(())
    }
}

/// SFTP over the real file system, under the node's folder.
struct Files {
    shared: Arc<Shared>,
    open: HashMap<Vec<u8>, std::fs::File>,
    next: u64,
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".to_string(), language_tag: "en-US".to_string() }
}

fn code(error: std::io::Error) -> StatusCode {
    match error.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl Files {
    /// A path the client names, when it is inside the node's folder.
    fn place(&self, path: &str) -> Result<PathBuf, StatusCode> {
        if self.shared.stopped.load(Ordering::SeqCst) {
            return Err(StatusCode::ConnectionLost);
        }

        let place = PathBuf::from(path);

        if !place.starts_with(&self.shared.root) || path.contains("..") {
            return Err(StatusCode::PermissionDenied);
        }

        Ok(place)
    }

    fn file(&mut self, handle: &SftpHandle) -> Result<&mut std::fs::File, StatusCode> {
        if self.shared.stopped.load(Ordering::SeqCst) {
            return Err(StatusCode::ConnectionLost);
        }

        self.open.get_mut(handle.as_bytes()).ok_or(StatusCode::Failure)
    }
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _version: u32, _extensions: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn open(&mut self, id: u32, filename: String, pflags: OpenFlags, _attrs: FileAttributes) -> Result<Handle, Self::Error> {
        let place = self.place(&filename)?;
        let file = std::fs::OpenOptions::new()
            .read(pflags.contains(OpenFlags::READ) || !pflags.contains(OpenFlags::WRITE))
            .write(pflags.contains(OpenFlags::WRITE))
            .create(pflags.contains(OpenFlags::CREATE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE))
            .open(place)
            .map_err(code)?;
        self.next += 1;
        let handle = self.next.to_string().into_bytes();
        self.open.insert(handle.clone(), file);

        Ok(Handle { id, handle: SftpHandle::from(handle) })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.open.remove(handle.as_bytes());

        Ok(ok(id))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        let mut data = vec![0u8; len as usize];
        let read = file.read(&mut data).map_err(code)?;

        if read == 0 {
            return Err(StatusCode::Eof);
        }

        data.truncate(read);

        Ok(Data { id, data })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        file.write_all(&data).map_err(code)?;

        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let metadata = std::fs::metadata(self.place(&path)?).map_err(code)?;

        Ok(Attrs { id, attrs: FileAttributes::from(&metadata) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let metadata = std::fs::symlink_metadata(self.place(&path)?).map_err(code)?;

        Ok(Attrs { id, attrs: FileAttributes::from(&metadata) })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let metadata = self.file(&handle)?.metadata().map_err(code)?;

        Ok(Attrs { id, attrs: FileAttributes::from(&metadata) })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        std::fs::remove_file(self.place(&filename)?).map_err(code)?;

        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: String, _attrs: FileAttributes) -> Result<Status, Self::Error> {
        std::fs::create_dir(self.place(&path)?).map_err(code)?;

        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        std::fs::remove_dir(self.place(&path)?).map_err(code)?;

        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, oldpath: String, newpath: String) -> Result<Status, Self::Error> {
        let (from, to) = (self.place(&oldpath)?, self.place(&newpath)?);

        // As SFTP version 3 renames: never over a file that is there.
        if to.exists() {
            return Err(StatusCode::Failure);
        }

        std::fs::rename(from, to).map_err(code)?;

        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        Ok(Name { id, files: vec![File::dummy(path)] })
    }
}
