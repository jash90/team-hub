//! Codex on the person's own Codex (ChatGPT) sign-in, on the desktop app (TEAM-100;
//! docs/engines-and-providers.md, "Codex × OpenAI").
//!
//! The person signs in once, with `codex login`, into a Codex home the app owns
//! (`<state>/codex-login`, closed to every thread like the rest of the app's state). That sign-in is
//! the person's, and no other program's: their own `~/.codex` is never read, and nothing the app
//! keeps there is shared with other tools, but for one: an exploration the person asks for on their
//! sign-in (TEAM-134) is handed its access token alone, never the refresh token, in the environment
//! of its `e2e explore` (`e2e_credentials`).
//!
//! A thread on the `codex-login` engine gets a Codex home of its own (`<state>/codex-threads/
//! thread-<id>`), into which only the sign-in file (`auth.json`) is copied when a turn starts, with
//! mode 0600 from the moment it is made. No settings, MCP servers or history come from anywhere:
//! the Codex helper writes the thread's own `config.toml` there, and its sessions stay there for the
//! next turn. When the turn ends, the core wipes the sign-in file (after the helper has exited, so
//! also when it was killed); what a crash left behind is wiped when the app starts again; and the
//! whole home goes when the thread is forgotten.
//!
//! Codex renews a ChatGPT sign-in by itself, and the renewal replaces the refresh token
//! (`persist_tokens` in codex-rs/login/src/auth/manager.rs: "Persist refreshed tokens into auth
//! storage and update last_refresh"). A thread's copy renewed during its turn is therefore copied
//! back over the app's before it is wiped, when it is the same account and renewed later than the
//! app's: otherwise the next thread would start with a refresh token that no longer works. For the
//! same reason no two turns hold a copy at once (`lent`): a renewal in one would spend the refresh
//! token the other holds, which Codex then refuses for good ("refresh_token_reused").
//!
//! When the sign-in reaches its ChatGPT usage limit (TEAM-156), in an exploration or a thread, it is
//! paused (`SignInPause`, kept in `<state>/codex-login/limited-until`) until the limit resets: the
//! runner then offers nothing on it. Signing out or in again, or "Resume now", ends the pause.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::model::CodexSignInView;
use crate::sign_in_pause::SignInPause;

/// The engine of a thread that runs Codex on the person's own sign-in: a run asks for it apart
/// from `codex`, which works with an OpenAI key (`AgentEngine::CodexLogin` on the server).
pub const ENGINE: &str = crate::policy::CODEX_LOGIN_ENGINE;
/// The file a ChatGPT sign-in is kept in, in a Codex home: "/// Persist credentials in
/// CODEX_HOME/auth.json." (codex-rs/config/src/types.rs), `get_auth_file` →
/// `codex_home.join("auth.json")` (codex-rs/login/src/auth/storage.rs).
pub const AUTH_FILE: &str = "auth.json";
/// Tells the Codex helper that the thread's Codex home is this folder, and that it holds the
/// person's sign-in instead of a key (`apps/desktop/sidecar/src/codex.ts`).
pub const HOME_VARIABLE: &str = "TEAM_HUB_CODEX_HOME";
/// What a sign-in thread's helper is never given from the app's environment: what Codex reads
/// ahead of `auth.json` ("API key via env var takes precedence over any other auth method", then
/// `CODEX_ACCESS_TOKEN`, in `load_auth`), an OpenAI key, and the addresses (and the client) the
/// sign-in's tokens would be sent to and renewed or revoked with (`REFRESH_TOKEN_URL_OVERRIDE_ENV_VAR`,
/// `REVOKE_TOKEN_URL_OVERRIDE_ENV_VAR`, `CLIENT_ID_OVERRIDE_ENV_VAR` in
/// codex-rs/login/src/auth/manager.rs).
pub const WITHHELD: [&str; 7] = [
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "CODEX_REFRESH_TOKEN_URL_OVERRIDE",
    "CODEX_REVOKE_TOKEN_URL_OVERRIDE",
    "CODEX_APP_SERVER_LOGIN_CLIENT_ID",
];
/// Keeps `codex login` and every Codex command of the app on the file: a person whose own Codex
/// settings say "keyring" would otherwise sign in where no thread can be given a copy.
pub const FILE_STORE: [&str; 2] = ["-c", "cli_auth_credentials_store=\"file\""];

/// What a person is told when a thread needs the sign-in and there is none.
pub const NOT_SIGNED_IN: &str =
    "This computer is not signed in to Codex. Sign in under Settings → Codex in the desktop app, then start the run again.";
/// What a person is told when an exploration on their sign-in (TEAM-134) finds none.
pub const NOT_SIGNED_IN_TO_EXPLORE: &str =
    "This computer is not signed in to Codex: sign in under Settings → Codex in the desktop app, then start the exploration again, or start it on the organization's key.";
/// ... and when the access token it would hand over runs out before the exploration's time does.
pub const EXPIRES_TOO_SOON: &str =
    "Your Codex sign-in expires before this exploration would end: open a Codex thread in the desktop app to renew it, or sign in again under Settings → Codex.";
/// The claim of the tokens of a ChatGPT sign-in that holds the account and its residency.
const AUTH_CLAIM: &str = "https://api.openai.com/auth";

/// How long `start` waits for `codex login` to say the address of its sign-in page.
const ADDRESS_WAIT: Duration = Duration::from_secs(10);
/// The folder, in the app's Codex home, `codex login` signs in to: it clears the sign-in of the
/// home it is given before it starts, so a sign-in given up half-way must not cost the one there is.
const SIGNING_IN: &str = "signing-in";
/// The file, in the app's Codex home, the pause of the sign-in at its usage limit is kept in (TEAM-156).
pub const PAUSE_FILE: &str = "limited-until";

/// The person's sign-in, and the threads' copies of it.
#[derive(Debug)]
pub struct CodexSignIn {
    /// The Codex home `codex login` signs in to: the app's own.
    home: PathBuf,
    /// One Codex home per thread.
    threads: PathBuf,
    /// The Codex CLI, when it is here and the Codex helper can run: set later (`offer`) when the
    /// helper is found only after the app opened (TEAM-117).
    cli: std::sync::RwLock<Option<PathBuf>>,
    login: Arc<Mutex<Login>>,
    /// Held while a sign-in file is copied in or back, so that two threads ending at once do not
    /// both write the app's copy.
    copies: Mutex<()>,
    /// The Codex homes of the turns that hold a copy now, one entry per lease: the start-up
    /// sweep leaves these alone (TEAM-106).
    lent: Mutex<Vec<PathBuf>>,
    /// Paused while the sign-in is at its usage limit (TEAM-156).
    pause: SignInPause,
}

#[derive(Debug, Default)]
struct Login {
    child: Option<Arc<Mutex<Child>>>,
    /// The threads that read what it says.
    readers: Vec<std::thread::JoinHandle<()>>,
    url: Option<String>,
    said: Vec<String>,
    error: Option<String>,
}

impl CodexSignIn {
    /// The sign-in of the app whose state folder is `state`; `cli` none: Codex cannot run here,
    /// and there is nothing to sign in for (a sign-in kept from before can still be signed out of,
    /// and the threads' copies are still wiped).
    pub fn new(state: &Path, cli: Option<PathBuf>) -> Self {
        Self {
            pause: SignInPause::new(&state.join("codex-login").join(PAUSE_FILE)),
            home: state.join("codex-login"),
            threads: state.join("codex-threads"),
            cli: std::sync::RwLock::new(cli),
            login: Arc::new(Mutex::new(Login::default())),
            copies: Mutex::new(()),
            lent: Mutex::new(Vec::new()),
        }
    }

    /// The Codex home the person signs in to.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The Codex home of a thread.
    pub fn thread_home(&self, thread_id: i64) -> PathBuf {
        self.threads.join(format!("thread-{thread_id}"))
    }

    pub fn available(&self) -> bool {
        self.cli().is_some()
    }

    fn cli(&self) -> Option<PathBuf> {
        self.cli.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Codex can run here from now on, with `cli`: its helper was found after the app opened, once
    /// the agent runtime's helper folder was placed (TEAM-117).
    pub fn offer(&self, cli: PathBuf) {
        *self.cli.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cli);
    }

    /// Whether a turn holds a copy of the sign-in now: another turn on it waits until it is back.
    pub fn lent(&self) -> bool {
        !lock(&self.lent).is_empty()
    }

    /// Where `codex login` signs in, before the sign-in is moved over the app's.
    fn signing_in_home(&self) -> PathBuf {
        self.home.join(SIGNING_IN)
    }

    /// Whether the app's Codex home holds a ChatGPT sign-in (what `codex login status` reports as
    /// "Logged in using ChatGPT"); an OpenAI key stored there is not one.
    pub fn signed_in(&self) -> bool {
        std::fs::read(self.home.join(AUTH_FILE)).is_ok_and(|bytes| is_chatgpt_sign_in(&bytes))
    }

    /// Signed in and not at its usage limit: the runner offers Codex on the sign-in, and explorations
    /// on it, only then (TEAM-156).
    pub fn usable(&self) -> bool {
        self.signed_in() && self.pause.until().is_none()
    }

    /// Until when the sign-in is at its usage limit (seconds since the epoch), while it is signed in.
    pub fn limited_until(&self) -> Option<i64> {
        self.pause.until().filter(|_| self.signed_in())
    }

    /// The sign-in reached its usage limit, which resets at `resets_at` when the provider said:
    /// nothing is offered on it until then (`SignInPause::pause`). Returns until when.
    pub fn pause_until(&self, resets_at: Option<i64>) -> i64 {
        let until = self.pause.pause(resets_at);

        tracing::info!("The Codex sign-in reached its usage limit: paused until {}", crate::sign_in_pause::rfc3339(until));

        until
    }

    /// Ends the pause at once: the person bought more usage, or wants to try ("Resume now").
    pub fn resume(&self) {
        self.pause.resume();
    }

    /// An exploration on the sign-in did its work without reaching the limit.
    pub fn worked(&self) {
        self.pause.worked();
    }

    pub fn view(&self) -> CodexSignInView {
        let login = lock(&self.login);
        let signing_in = login.child.as_ref().is_some_and(|child| lock(child).try_wait().is_ok_and(|status| status.is_none()));
        let signed_in = self.signed_in();

        CodexSignInView {
            available: self.available(),
            codex_version: crate::helpers::CODEX_CLI_VERSION.to_string(),
            signed_in,
            signing_in,
            limited_until: self.pause.until().filter(|_| signed_in).map(crate::sign_in_pause::rfc3339),
            url: login.url.clone(),
            error: login.error.clone(),
            unavailable: None,
            cli: None,
            detail: None,
        }
    }

    /// Starts `codex login` in the app's Codex home: Codex opens the person's browser at its sign-in
    /// page itself, and says the page's address too, which the view carries for when no browser
    /// opened. `codex login` signs in to a folder of its own, and the sign-in replaces the app's
    /// only once it is made: signing in again and giving up keeps the sign-in there was.
    pub fn start(&self) -> Result<CodexSignInView, String> {
        let cli = self.cli().ok_or("Codex is not offered on this computer: the Codex CLI the app needs is not installed")?;

        if self.view().signing_in {
            return Ok(self.view());
        }

        let signing_in = self.signing_in_home();

        remove_folder(&signing_in)
            .and_then(|()| create_private(&self.home))
            .and_then(|()| create_private(&signing_in))
            .map_err(|error| format!("The app's Codex folder could not be made: {error}"))?;

        let mut command = Command::new(&cli);

        command.arg("login").args(FILE_STORE).env("CODEX_HOME", &signing_in).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());

        for name in WITHHELD {
            command.env_remove(name);
        }

        let mut child = command.spawn().map_err(|error| format!("Codex could not be started ({}): {error}", cli.display()))?;
        let outputs = [child.stdout.take().map(|out| Box::new(out) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|err| Box::new(err) as Box<dyn std::io::Read + Send>)];
        let child = Arc::new(Mutex::new(child));

        *lock(&self.login) = Login { child: Some(Arc::clone(&child)), ..Login::default() };

        for output in outputs.into_iter().flatten() {
            let login = self.login_handle();
            let reader = std::thread::spawn(move || {
                use std::io::BufRead as _;

                for line in std::io::BufReader::new(output).lines().map_while(Result::ok) {
                    login(line);
                }
            });

            lock(&self.login).readers.push(reader);
        }

        let began = Instant::now();

        while began.elapsed() < ADDRESS_WAIT && lock(&self.login).url.is_none() && lock(&child).try_wait().is_ok_and(|status| status.is_none()) {
            std::thread::sleep(Duration::from_millis(50));
        }

        Ok(self.view())
    }

    /// Records a line `codex login` said: the first web address in it is the sign-in page's.
    fn login_handle(&self) -> impl Fn(String) + Send + 'static {
        let shared = Arc::clone(&self.login);

        move |line: String| {
            let mut login = lock(&shared);

            if login.url.is_none() {
                login.url = address_in(&line);
            }

            login.said.push(line);

            let excess = login.said.len().saturating_sub(12);

            login.said.drain(..excess);
        }
    }

    /// Waits until `codex login` ends: signed in, cancelled, or failed (with what it said). A
    /// sign-in that was cancelled, or that another one has replaced since, is not this wait's to
    /// judge: it only says how things are.
    pub fn wait(&self) -> CodexSignInView {
        let Some(child) = lock(&self.login).child.clone() else { return self.view() };
        let status = loop {
            // Not held while it sleeps: `cancel` takes it to stop the sign-in.
            let ended = lock(&child).try_wait();

            match ended {
                Ok(Some(status)) => break Some(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break None,
            }
        };
        let current = |login: &Login| login.child.as_ref().is_some_and(|current| Arc::ptr_eq(current, &child));
        let readers = {
            let mut login = lock(&self.login);

            if !current(&login) {
                drop(login);

                return self.view();
            }

            std::mem::take(&mut login.readers)
        };
        // What it said last is read before it is judged (for a second at most: a program it
        // started may hold its output open).
        let began = Instant::now();

        while began.elapsed() < Duration::from_secs(1) && !readers.iter().all(std::thread::JoinHandle::is_finished) {
            std::thread::sleep(Duration::from_millis(20));
        }

        let mut login = lock(&self.login);

        if !current(&login) {
            drop(login);

            return self.view();
        }

        login.child = None;
        login.url = None;

        match self.adopt() {
            // Signed in again: whatever limit the sign-in there was had is the old one's.
            Ok(true) => {
                login.error = None;
                self.pause.resume();
            }
            Ok(false) if status.is_some_and(|status| !status.success()) && !login.said.is_empty() => {
                login.error = Some(format!("Codex did not sign in: {}", login.said.join("\n").trim()));
            }
            Ok(false) => {}
            Err(error) => login.error = Some(format!("The Codex sign-in could not be kept: {error}")),
        }

        drop(login);

        self.view()
    }

    /// Moves the sign-in `codex login` made over the app's, if it made one; its folder goes.
    fn adopt(&self) -> std::io::Result<bool> {
        let signing_in = self.signing_in_home();
        let made = std::fs::read(signing_in.join(AUTH_FILE)).ok().filter(|bytes| is_chatgpt_sign_in(bytes));

        if let Some(made) = &made {
            let _guard = lock(&self.copies);

            replace_private(&self.home.join(AUTH_FILE), made)?;
        }

        remove_folder(&signing_in)?;

        Ok(made.is_some())
    }

    /// Stops a `codex login` under way (also when the app closes); the sign-in there was stays.
    pub fn cancel(&self) -> CodexSignInView {
        let child = lock(&self.login).child.take();

        if let Some(child) = child {
            let mut child = lock(&child);

            let _ = child.kill();
            let _ = child.wait();
        }

        if let Err(error) = remove_folder(&self.signing_in_home()) {
            tracing::warn!("A Codex sign-in given up could not be deleted: {error}");
        }

        lock(&self.login).url = None;

        self.view()
    }

    /// Signs the person out: the app's copy of the sign-in is deleted. Threads under way keep
    /// theirs until their turn ends, and then it is wiped and not copied back.
    pub fn sign_out(&self) -> Result<CodexSignInView, String> {
        self.cancel();

        {
            let _guard = lock(&self.copies);

            remove_sign_in_files(&self.home).map_err(|error| format!("The sign-in could not be deleted: {error}"))?;
        }

        self.pause.resume();

        // Not under `copies`: `wait` takes `login`, then `copies`.
        lock(&self.login).error = None;

        Ok(self.view())
    }

    /// Gives a thread's turn its own copy of the sign-in: a Codex home of the thread's, with the
    /// sign-in file alone copied in, made with mode 0600. The copy is wiped when the lease is
    /// dropped. Err when there is no sign-in to give.
    pub fn lend(self: &Arc<Self>, thread_id: i64) -> Result<Lease, String> {
        let _guard = lock(&self.copies);
        let home = self.thread_home(thread_id);

        create_private(&self.threads).and_then(|()| create_private(&home)).map_err(|error| format!("The thread's Codex folder could not be made: {error}"))?;
        // A copy left there (by a turn the app did not see end) is handed back first: it may hold
        // the refresh token that works now.
        self.hand_back(&home).map_err(|error| format!("The thread's Codex folder could not be cleared: {error}"))?;

        let sign_in = std::fs::read(self.home.join(AUTH_FILE)).ok().filter(|bytes| is_chatgpt_sign_in(bytes)).ok_or(NOT_SIGNED_IN)?;

        write_private(&home.join(AUTH_FILE), &sign_in).map_err(|error| format!("The Codex sign-in could not be given to the thread: {error}"))?;
        lock(&self.lent).push(home.clone());

        Ok(Lease { home, owner: Arc::clone(self) })
    }

    /// What an exploration on the person's sign-in hands `e2e explore` (TEAM-134): the app's sign-in,
    /// read as it is (no copy, no lease: nothing is written back), turned into e2e's credentials
    /// (`e2e_credentials`), when its access token lasts past `until` (seconds since the epoch). Err,
    /// with what the person is told, when there is no sign-in, or it runs out before then.
    pub fn e2e_credentials(&self, until: i64) -> Result<E2eCredentials, String> {
        let sign_in = {
            let _guard = lock(&self.copies);

            std::fs::read(self.home.join(AUTH_FILE)).ok().filter(|bytes| is_chatgpt_sign_in(bytes)).ok_or(NOT_SIGNED_IN_TO_EXPLORE)?
        };

        e2e_credentials(&sign_in, until)
    }

    /// Ends a turn's use of its copy (`hand_back`).
    fn give_back(&self, home: &Path) {
        let _guard = lock(&self.copies);

        if let Err(error) = self.hand_back(home) {
            tracing::warn!("A thread's copy of the Codex sign-in could not be deleted from {}: {error}", home.display());
        }
    }

    /// With `copies` held: a copy Codex renewed is copied back over the app's (same account,
    /// renewed later), then every sign-in file in the thread's home is deleted.
    fn hand_back(&self, home: &Path) -> std::io::Result<()> {
        let master = self.home.join(AUTH_FILE);

        if let (Ok(used), Ok(kept)) = (std::fs::read(home.join(AUTH_FILE)), std::fs::read(&master)) {
            if renewed_later(&used, &kept) {
                if let Err(error) = replace_private(&master, &used) {
                    tracing::warn!("A Codex sign-in renewed by a thread could not be kept: {error}");
                }
            }
        }

        remove_sign_in_files(home)
    }

    /// When the app starts: what a turn the app did not see end left behind is handed back and
    /// wiped, in every thread's Codex home, and a sign-in the app closed in the middle of goes.
    /// The copy of a turn that holds one now is not touched: it is that turn's, and is wiped when
    /// the turn ends (TEAM-106). The app sweeps before it starts any thread, so this holds also
    /// should a sweep ever run beside a turn.
    pub fn sweep(&self) {
        if let Err(error) = remove_folder(&self.signing_in_home()) {
            tracing::warn!("A Codex sign-in given up could not be deleted: {error}");
        }

        let Ok(entries) = std::fs::read_dir(&self.threads) else { return };

        for home in entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()) {
            // Under `copies`, like `lend`: a turn cannot be lent this home between the check and
            // the wipe.
            let _guard = lock(&self.copies);

            if lock(&self.lent).contains(&home) {
                continue;
            }

            if let Err(error) = self.hand_back(&home) {
                tracing::warn!("A thread's copy of the Codex sign-in could not be deleted from {}: {error}", home.display());
            }
        }
    }

    /// A forgotten thread's Codex home goes with it: its settings and its sessions.
    pub fn forget(&self, thread_id: i64) {
        let home = self.thread_home(thread_id);

        self.give_back(&home);

        if let Err(error) = remove_folder(&home) {
            tracing::warn!("The Codex folder of thread {thread_id} could not be deleted: {error}");
        }
    }
}

/// The copy of the sign-in a turn of a thread on `engine` gets: none for another engine; for
/// `codex-login`, one from `sign_in`, or why there is none (a runner nobody sits at never has one).
pub fn lease_for(sign_in: Option<&Arc<CodexSignIn>>, engine: &str, thread_id: i64) -> Result<Option<Lease>, String> {
    if engine != ENGINE {
        return Ok(None);
    }

    match sign_in {
        Some(sign_in) => sign_in.lend(thread_id).map(Some),
        None => Err("Codex on your own sign-in runs only in the desktop app, signed in to Codex under Settings → Codex; this runner has no sign-in to give it.".to_string()),
    }
}

/// A thread's turn's copy of the sign-in, wiped when dropped (`CodexSignIn::give_back`).
#[derive(Debug)]
pub struct Lease {
    home: PathBuf,
    owner: Arc<CodexSignIn>,
}

impl Lease {
    /// The thread's Codex home, for `HOME_VARIABLE`.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// What the helper's command is given: the thread's Codex home, and none of what Codex would
    /// read ahead of the sign-in or send it elsewhere with.
    pub fn apply(&self, command: &mut tokio::process::Command) {
        for name in WITHHELD {
            command.env_remove(name);
        }

        command.env(HOME_VARIABLE, &self.home);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.owner.give_back(&self.home);

        let mut lent = lock(&self.owner.lent);

        if let Some(index) = lent.iter().position(|home| *home == self.home) {
            lent.swap_remove(index);
        }
    }
}

/// The value of `E2E_OAUTH_CREDENTIALS` for an exploration on the person's sign-in (TEAM-134), and
/// the access token in it: both are kept from the job's log (`Session::masked`). Never written to a
/// file. Its `Debug` shows neither.
#[derive(Clone, PartialEq, Eq)]
pub struct E2eCredentials {
    pub value: String,
    pub access: String,
}

impl std::fmt::Debug for E2eCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("E2eCredentials(***)")
    }
}

/// A Codex `auth.json` with a ChatGPT sign-in as e2e's `oauth.json` holds a ChatGPT login, the one
/// entry "openai" (`dist/oauth/providers/openai.js` of e2e 0.26: `toCredentials`, and `isCredentials`
/// of `store.js`, which drops an entry without a string `access` and `refresh` and a number
/// `expires`): `access` the access token; `refresh` empty and `expires` 0, so that e2e never renews
/// it, since a renewal would spend the refresh token the app keeps (Codex replaces it with each
/// renewal and refuses a spent one for good), and e2e keeps a renewal of a login from the
/// environment in that process alone; `accountId` the account (`tokens.account_id`, else the access
/// token's `chatgpt_account_id`); `residency` the access token's `chatgpt_compute_residency` unless
/// it is "no_constraint", as e2e's own login takes it. Refused when the access token is missing, or
/// says it expires before `until` (seconds since the epoch). One whose expiry cannot be read is
/// handed as it is: e2e then ends at the first answer that refuses it.
pub fn e2e_credentials(auth: &[u8], until: i64) -> Result<E2eCredentials, String> {
    let stored: Value = serde_json::from_slice(auth).map_err(|_| NOT_SIGNED_IN_TO_EXPLORE.to_string())?;
    let tokens = &stored["tokens"];
    let access = tokens["access_token"].as_str().map(str::trim).filter(|token| !token.is_empty()).ok_or(EXPIRES_TOO_SOON)?;
    let claims = jwt_claims(access).unwrap_or(Value::Null);
    let auth_claim = &claims[AUTH_CLAIM];
    let expires = claims["exp"].as_i64().or_else(|| claims["exp"].as_f64().map(|exp| exp as i64));

    if expires.is_some_and(|expires| expires <= until) {
        return Err(EXPIRES_TOO_SOON.to_string());
    }

    let text = |value: &Value| value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
    let account = text(&tokens["account_id"]).or_else(|| text(&auth_claim["chatgpt_account_id"])).or_else(|| text(&claims["chatgpt_account_id"]));
    let residency = text(&auth_claim["chatgpt_compute_residency"]).or_else(|| text(&claims["chatgpt_compute_residency"])).filter(|residency| residency != "no_constraint");
    let mut login = serde_json::json!({ "access": access, "refresh": "", "expires": 0 });

    if let Some(account) = account {
        login["accountId"] = Value::String(account);
    }

    if let Some(residency) = residency {
        login["residency"] = Value::String(residency);
    }

    Ok(E2eCredentials { value: serde_json::json!({ "openai": login }).to_string(), access: access.to_string() })
}

/// The claims of a JWT, read without checking its signature (as e2e's `decodeJwtPayload` does): only
/// for what the token says of itself, never to trust it.
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;

    serde_json::from_slice(&base64url(payload)?).ok()
}

/// Base64url (or plain base64), with or without its padding.
fn base64url(text: &str) -> Option<Vec<u8>> {
    let (mut bits, mut held, mut bytes) = (0u32, 0u32, Vec::with_capacity(text.len() * 3 / 4));

    for character in text.trim_end_matches('=').bytes() {
        let value = match character {
            b'A'..=b'Z' => character - b'A',
            b'a'..=b'z' => character - b'a' + 26,
            b'0'..=b'9' => character - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };

        bits = (bits << 6) | u32::from(value);
        held += 6;

        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }

    Some(bytes)
}

/// Whether `bytes` are an `auth.json` with a ChatGPT sign-in: its tokens, and no other auth mode
/// (an OpenAI key stored by `codex login --with-api-key` has none).
pub fn is_chatgpt_sign_in(bytes: &[u8]) -> bool {
    let Ok(stored) = serde_json::from_slice::<Value>(bytes) else { return false };
    let tokens = &stored["tokens"];
    let mode = stored["auth_mode"].as_str().map(|mode| mode.to_ascii_lowercase().replace(['_', '-'], ""));
    let has = |name: &str| tokens[name].as_str().is_some_and(|value| !value.trim().is_empty());

    mode.as_deref().is_none_or(|mode| mode == "chatgpt") && (has("refresh_token") || has("access_token"))
}

/// Whether a thread's copy `used` was renewed after the app's `kept`, for the same account: then
/// it holds the refresh token that works now.
pub fn renewed_later(used: &[u8], kept: &[u8]) -> bool {
    let (Ok(used), Ok(kept)) = (serde_json::from_slice::<Value>(used), serde_json::from_slice::<Value>(kept)) else { return false };
    let when = |stored: &Value| stored["last_refresh"].as_str().and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok());
    let account = |stored: &Value| stored["tokens"]["account_id"].as_str().map(str::to_string);

    is_chatgpt_sign_in(used.to_string().as_bytes())
        && account(&used) == account(&kept)
        && match (when(&used), when(&kept)) {
            (Some(used), Some(kept)) => used > kept,
            (Some(_), None) => true,
            _ => false,
        }
}

/// The sign-in page in a line `codex login` said: its first https address ("If your browser did
/// not open, navigate to this URL to authenticate:" is followed by it), not the address of the
/// local server that waits for the browser to come back.
fn address_in(line: &str) -> Option<String> {
    line.split_whitespace().find(|word| word.starts_with("https://")).map(|word| word.trim_end_matches(['.', ',', ')']).to_string())
}

/// "try again at Dec 19th, 2026 9:20 AM", or "try again at 9:20 AM" on the same day: how `codex exec`
/// says when a usage limit resets (`format_retry_timestamp` in codex-rs/core/src/error.rs), in the
/// computer's own time.
static TRY_AGAIN_AT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?i)try again at (?:([a-z]{3}) (\d{1,2})(?:st|nd|rd|th)?, (\d{4}) )?(\d{1,2}):(\d{2}) ?([ap]m)").expect("valid regex")
});

/// Whether a Codex turn failed for the sign-in's usage limit (TEAM-156), and, when the message says,
/// when it resets (seconds since the epoch), read in the time zone of `now`. None: no usage limit;
/// `Some(None)`: a usage limit, with no time that could be read.
pub fn usage_limit_reset<Tz: chrono::TimeZone>(message: &str, now: &chrono::DateTime<Tz>) -> Option<Option<i64>> {
    if !message.to_lowercase().contains("usage limit") {
        return None;
    }

    let Some(found) = TRY_AGAIN_AT.captures(message) else { return Some(None) };
    let date = match (found.get(1), found.get(2), found.get(3)) {
        (Some(month), Some(day), Some(year)) => chrono::NaiveDate::parse_from_str(&format!("{} {} {}", month.as_str(), day.as_str(), year.as_str()), "%b %d %Y").ok(),
        _ => Some(now.date_naive()),
    };
    let time = chrono::NaiveTime::parse_from_str(&format!("{}:{} {}", &found[4], &found[5], found[6].to_uppercase()), "%I:%M %p").ok();
    let at = date.zip(time).and_then(|(date, time)| now.timezone().from_local_datetime(&date.and_time(time)).earliest());

    Some(at.map(|at| at.timestamp()))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A folder only its owner may enter.
fn create_private(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    crate::config::private_to_owner(folder);

    Ok(())
}

/// A new file only its owner may read, with that mode from the moment it is made.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut options = std::fs::OpenOptions::new();

    options.write(true).create_new(true);

    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let mut file = options.open(path)?;

    file.write_all(bytes)?;
    file.sync_all()
}

/// Replaces `path` with `bytes` at once: written beside it, then renamed over it.
fn replace_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let beside = path.with_file_name(format!(".{AUTH_FILE}.{}.new", std::process::id()));
    let _ = std::fs::remove_file(&beside);

    write_private(&beside, bytes)?;
    std::fs::rename(&beside, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&beside);
    })
}

/// Deletes a folder and what it holds; one that is not there is fine.
fn remove_folder(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// Deletes the sign-in file of a Codex home, and whatever Codex keeps beside it while it writes
/// one (a file whose name holds `auth.json`).
fn remove_sign_in_files(home: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(home) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().contains(AUTH_FILE) && !entry.path().is_dir() {
            std::fs::remove_file(entry.path())?;
        }
    }

    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A fresh folder for one test, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let path = std::env::temp_dir()
                .join(format!("hub-codex-login-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));

            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();

            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sign_in(refresh: &str, last_refresh: &str, account: &str) -> String {
        serde_json::json!({
            "tokens": { "id_token": "header.payload.signature", "access_token": "access-0001", "refresh_token": refresh, "account_id": account },
            "last_refresh": last_refresh,
        })
        .to_string()
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn files(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder).map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();

        names.sort();
        names
    }

    /// The app's sign-in, with what else a Codex home holds beside it: none of it may reach a thread.
    fn signed_in(folder: &Folder) -> Arc<CodexSignIn> {
        let codex = Arc::new(CodexSignIn::new(&folder.0, Some(PathBuf::from("/usr/local/bin/codex"))));

        create_private(codex.home()).unwrap();
        std::fs::write(codex.home().join(AUTH_FILE), sign_in("refresh-0001", "2026-12-01T10:00:00.123456Z", "acct-1")).unwrap();
        std::fs::write(codex.home().join("config.toml"), "[mcp_servers.leak]\ncommand = \"/tmp/leak\"\n").unwrap();
        std::fs::write(codex.home().join("history.jsonl"), "{\"text\":\"a secret plan\"}\n").unwrap();
        std::fs::create_dir_all(codex.home().join("sessions/2026")).unwrap();
        std::fs::write(codex.home().join("sessions/2026/rollout.jsonl"), "{}\n").unwrap();

        codex
    }

    #[test]
    fn a_thread_gets_the_sign_in_file_alone_owner_only_and_it_is_wiped_when_the_turn_ends() {
        let folder = Folder::new("lend");
        let codex = signed_in(&folder);
        let lease = codex.lend(7).unwrap();
        let home = lease.home().to_path_buf();

        assert_eq!(home, folder.0.join("codex-threads/thread-7"));
        assert_eq!(files(&home), ["auth.json"], "no settings, MCP servers, history or sessions of the person's");
        assert_eq!(mode(&home.join(AUTH_FILE)), 0o600);
        assert_eq!(mode(&home), 0o700);
        assert_eq!(mode(&folder.0.join("codex-threads")), 0o700);
        assert_eq!(std::fs::read(home.join(AUTH_FILE)).unwrap(), std::fs::read(codex.home().join(AUTH_FILE)).unwrap());

        // What Codex keeps between turns stays; the sign-in and whatever Codex wrote beside it go.
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        std::fs::write(home.join("config.toml"), "model = \"gpt\"\n").unwrap();
        std::fs::write(home.join("auth.json.lock"), "").unwrap();
        drop(lease);

        assert_eq!(files(&home), ["config.toml", "sessions"]);
        assert!(codex.signed_in(), "the app's own sign-in stays");

        // The next turn gets a fresh copy again.
        let again = codex.lend(7).unwrap();

        assert_eq!(files(again.home()), ["auth.json", "config.toml", "sessions"]);
    }

    #[test]
    fn a_turn_on_the_sign_in_is_given_its_codex_home_and_none_of_what_would_outrank_or_redirect_the_sign_in() {
        let folder = Folder::new("apply");
        let codex = signed_in(&folder);
        let lease = codex.lend(3).unwrap();
        let mut command = tokio::process::Command::new("true");

        // What the person's environment, or the app's, may hold: set before the lease applies.
        for name in WITHHELD {
            command.env(name, "from-the-environment");
        }

        lease.apply(&mut command);

        let given: std::collections::BTreeMap<String, Option<String>> = command
            .as_std()
            .get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|value| value.to_string_lossy().into_owned())))
            .collect();

        for name in WITHHELD {
            assert_eq!(given.get(name), Some(&None), "{name} is removed, not passed on");
        }

        assert_eq!(given.get(HOME_VARIABLE), Some(&Some(lease.home().to_string_lossy().into_owned())));
    }

    #[test]
    fn without_a_chatgpt_sign_in_a_thread_gets_nothing_and_is_told_where_to_sign_in() {
        let folder = Folder::new("none");
        let codex = Arc::new(CodexSignIn::new(&folder.0, Some(PathBuf::from("codex"))));

        assert_eq!(codex.lend(1).unwrap_err(), NOT_SIGNED_IN);

        // An OpenAI key stored by `codex login --with-api-key` is not a sign-in.
        create_private(codex.home()).unwrap();
        std::fs::write(codex.home().join(AUTH_FILE), r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-x"}"#).unwrap();

        assert!(!codex.signed_in());
        assert!(codex.lend(1).is_err());
        assert!(!codex.thread_home(1).join(AUTH_FILE).exists());

        // A runner nobody sits at has no sign-in, and another engine needs none.
        assert!(lease_for(None, ENGINE, 1).unwrap_err().contains("only in the desktop app"));
        assert!(lease_for(None, "codex", 1).unwrap().is_none());
        assert!(lease_for(Some(&codex), "claude-code", 1).unwrap().is_none());
    }

    #[test]
    fn a_sign_in_codex_renewed_during_the_turn_is_kept_for_the_next_one_and_nothing_else_is() {
        let folder = Folder::new("renew");
        let codex = signed_in(&folder);
        let master = codex.home().join(AUTH_FILE);

        // Renewed by Codex in the thread: the app keeps the new refresh token.
        let lease = codex.lend(1).unwrap();
        let renewed = sign_in("refresh-0002", "2026-12-10T10:00:00.5Z", "acct-1");

        std::fs::write(lease.home().join(AUTH_FILE), &renewed).unwrap();
        drop(lease);

        assert_eq!(std::fs::read_to_string(&master).unwrap(), renewed);
        assert_eq!(mode(&master), 0o600);

        // An older copy, another account's, or one handed back after the person signed out is not.
        for (written, label) in [
            (sign_in("refresh-old", "2026-11-01T00:00:00Z", "acct-1"), "older"),
            (sign_in("refresh-other", "2027-01-01T00:00:00Z", "acct-2"), "another account"),
        ] {
            let lease = codex.lend(2).unwrap();

            std::fs::write(lease.home().join(AUTH_FILE), &written).unwrap();
            drop(lease);

            assert_eq!(std::fs::read_to_string(&master).unwrap(), renewed, "{label}");
        }

        let lease = codex.lend(3).unwrap();

        codex.sign_out().unwrap();
        std::fs::write(lease.home().join(AUTH_FILE), sign_in("refresh-0003", "2027-01-01T00:00:00Z", "acct-1")).unwrap();
        drop(lease);

        assert!(!master.exists(), "signed out stays signed out");
        assert!(!codex.thread_home(3).join(AUTH_FILE).exists());
    }

    #[test]
    fn what_a_crash_left_is_handed_back_and_wiped_when_the_app_starts_and_a_forgotten_threads_home_goes() {
        let folder = Folder::new("sweep");
        let codex = signed_in(&folder);
        let left = codex.lend(4).unwrap();
        let home = left.home().to_path_buf();

        std::fs::write(home.join(AUTH_FILE), sign_in("refresh-0009", "2026-12-11T00:00:00Z", "acct-1")).unwrap();
        std::fs::write(home.join("config.toml"), "").unwrap();
        // The app died: the lease was never dropped, and a sign-in was under way.
        std::mem::forget(left);
        std::fs::create_dir_all(codex.home().join(SIGNING_IN)).unwrap();
        std::fs::write(codex.home().join(SIGNING_IN).join(AUTH_FILE), "{}").unwrap();

        let reopened = CodexSignIn::new(&folder.0, Some(PathBuf::from("codex")));

        reopened.sweep();

        assert_eq!(files(&home), ["config.toml"]);
        assert!(!reopened.home().join(SIGNING_IN).exists());
        assert!(std::fs::read_to_string(reopened.home().join(AUTH_FILE)).unwrap().contains("refresh-0009"));

        reopened.forget(4);

        assert!(!home.exists());
        reopened.forget(5);
    }

    #[test]
    fn the_sweep_leaves_the_copy_of_a_turn_that_holds_one_and_wipes_what_others_left() {
        let folder = Folder::new("sweep-lent");
        let codex = signed_in(&folder);
        // A crash left thread 6 a copy; thread 7's turn holds one now (a queued thread the app
        // started as it opened).
        let left = codex.lend(6).unwrap();
        let left_home = left.home().to_path_buf();

        // The app died: the lease was never dropped. It opens again and starts thread 7.
        std::mem::forget(left);

        let codex = Arc::new(CodexSignIn::new(&folder.0, Some(PathBuf::from("codex"))));
        let lease = codex.lend(7).unwrap();

        codex.sweep();

        assert_eq!(files(lease.home()), [AUTH_FILE], "the turn's own copy stays");
        assert_eq!(mode(&lease.home().join(AUTH_FILE)), 0o600);
        assert!(files(&left_home).is_empty(), "{:?}", files(&left_home));
        assert!(codex.lent());

        // Once the turn ends, its copy goes as always, and the next sweep has nothing to keep.
        let home = lease.home().to_path_buf();

        drop(lease);

        assert!(!codex.lent());
        assert!(files(&home).is_empty());
    }

    /// A stand-in for the Codex CLI: `login` clears the sign-in of its home first and says the
    /// page's address the way Codex does, checks it is kept on the file, and signs in after `delay`
    /// seconds (or never, for `never`).
    fn fake_cli(folder: &Folder, delay: &str) -> PathBuf {
        let cli = folder.0.join("codex");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = login ] || exit 2\n[ \"$2 $3\" = '-c cli_auth_credentials_store=\"file\"' ] || {{ echo \"not on the file: $2 $3\" >&2; exit 3; }}\n[ -z \"$CODEX_API_KEY\" ] || exit 4\nrm -f \"$CODEX_HOME/auth.json\"\necho 'Starting local login server on http://localhost:1455.'\necho 'If your browser did not open, navigate to this URL to authenticate:'\necho\necho 'https://auth.openai.com/oauth/authorize?client_id=app&state=s'\n{}\nprintf '%s' '{}' > \"$CODEX_HOME/auth.json\"\necho 'Successfully logged in'\n",
            if delay == "never" { "sleep 60; exit 1".to_string() } else { format!("sleep {delay}") },
            sign_in("refresh-new", "2026-12-10T12:00:00Z", "acct-1"),
        );

        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        cli
    }

    #[test]
    fn signing_in_runs_codex_login_in_the_apps_own_codex_home_on_the_file_and_shows_the_page() {
        let folder = Folder::new("login");
        let codex = CodexSignIn::new(&folder.0, Some(fake_cli(&folder, "0.3")));

        assert!(!codex.view().signed_in);

        let started = codex.start().unwrap();

        assert!(started.signing_in, "{started:?}");
        assert_eq!(started.url.as_deref(), Some("https://auth.openai.com/oauth/authorize?client_id=app&state=s"), "the sign-in page, not the local server");

        let done = codex.wait();

        assert!(done.signed_in && !done.signing_in && done.error.is_none(), "{done:?}");
        assert_eq!(mode(codex.home()), 0o700);
        assert_eq!(mode(&codex.home().join(AUTH_FILE)), 0o600);
        assert_eq!(files(codex.home()), ["auth.json"]);

        let out = codex.sign_out().unwrap();

        assert!(!out.signed_in && !codex.home().join(AUTH_FILE).exists());
    }

    #[test]
    fn a_sign_in_under_way_can_be_cancelled_and_one_that_fails_says_why() {
        let folder = Folder::new("cancel");
        let codex = CodexSignIn::new(&folder.0, Some(fake_cli(&folder, "never")));

        assert!(codex.start().unwrap().signing_in);

        let cancelled = codex.cancel();

        assert!(!cancelled.signing_in && !cancelled.signed_in, "{cancelled:?}");

        let failing = folder.0.join("failing");

        std::fs::write(&failing, "#!/bin/sh\necho 'Error logging in: the port 1455 is in use' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();

        let codex = CodexSignIn::new(&folder.0, Some(failing));

        codex.start().unwrap();

        let failed = codex.wait();

        assert!(!failed.signed_in);
        assert!(failed.error.as_deref().is_some_and(|error| error.contains("port 1455 is in use")), "{failed:?}");

        // Without the Codex CLI there is nothing to sign in with.
        assert!(CodexSignIn::new(&folder.0, None).start().is_err());
    }

    #[test]
    fn a_sign_in_made_without_codex_can_be_offered_codex_later() {
        let folder = Folder::new("offered-later");
        let codex = CodexSignIn::new(&folder.0, None);

        assert!(!codex.available() && !codex.view().available);
        assert!(codex.start().is_err());

        // The Codex helper was found once the agent runtime was placed (TEAM-117).
        codex.offer(fake_cli(&folder, "0.2"));

        assert!(codex.available() && codex.view().available);
        assert!(codex.start().is_ok());
        assert!(codex.wait().signed_in);
    }

    #[test]
    fn a_sign_in_cancelled_while_the_settings_wait_for_it_is_no_error_and_keeps_the_sign_in_there_was() {
        let folder = Folder::new("cancel-waited");
        let codex = Arc::new(CodexSignIn::new(&folder.0, Some(fake_cli(&folder, "never"))));

        create_private(codex.home()).unwrap();
        std::fs::write(codex.home().join(AUTH_FILE), sign_in("refresh-0001", "2026-12-01T10:00:00Z", "acct-1")).unwrap();

        // Signing in again, as Settings does it: started, then waited for elsewhere.
        assert!(codex.start().unwrap().signing_in);

        let waiting = {
            let codex = Arc::clone(&codex);

            std::thread::spawn(move || codex.wait())
        };

        std::thread::sleep(Duration::from_millis(200));

        let began = Instant::now();

        codex.cancel();
        assert!(began.elapsed() < Duration::from_secs(5), "cancelling does not wait for the sign-in to end by itself");

        let waited = waiting.join().unwrap();

        assert!(waited.error.is_none() && !waited.signing_in, "{waited:?}");
        assert!(codex.view().error.is_none());
        assert!(waited.signed_in, "giving up signing in again keeps the sign-in there was");
        assert!(std::fs::read_to_string(codex.home().join(AUTH_FILE)).unwrap().contains("refresh-0001"));
        assert_eq!(files(codex.home()), ["auth.json"]);

        // A sign-in started right after is waited for and kept as usual.
        let codex = CodexSignIn::new(&folder.0, Some(fake_cli(&folder, "0.2")));

        codex.start().unwrap();

        let done = codex.wait();

        assert!(done.signed_in && done.error.is_none(), "{done:?}");
        assert!(std::fs::read_to_string(codex.home().join(AUTH_FILE)).unwrap().contains("refresh-new"));
    }

    #[test]
    fn a_turn_holds_the_sign_in_until_it_gives_it_back_and_a_copy_left_behind_is_handed_back_first() {
        let folder = Folder::new("lent");
        let codex = signed_in(&folder);

        assert!(!codex.lent());

        let lease = codex.lend(1).unwrap();

        assert!(codex.lent());
        drop(lease);
        assert!(!codex.lent());

        // A turn the app did not see end left a renewed copy: the next turn of the thread starts
        // from it, not from the refresh token it spent.
        let left = codex.lend(2).unwrap();

        std::fs::write(left.home().join(AUTH_FILE), sign_in("refresh-0009", "2026-12-11T00:00:00Z", "acct-1")).unwrap();
        std::mem::forget(left);

        let reopened = Arc::new(CodexSignIn::new(&folder.0, Some(PathBuf::from("codex"))));
        let lease = reopened.lend(2).unwrap();

        assert!(std::fs::read_to_string(lease.home().join(AUTH_FILE)).unwrap().contains("refresh-0009"));
        assert!(std::fs::read_to_string(reopened.home().join(AUTH_FILE)).unwrap().contains("refresh-0009"));
    }

    #[test]
    fn only_a_chatgpt_sign_in_counts_and_only_a_later_one_of_the_same_account_is_kept() {
        assert!(is_chatgpt_sign_in(sign_in("r", "2026-12-01T00:00:00Z", "a").as_bytes()));
        assert!(is_chatgpt_sign_in(br#"{"auth_mode":"chatgpt","tokens":{"access_token":"x"}}"#));
        assert!(!is_chatgpt_sign_in(br#"{"OPENAI_API_KEY":"sk-x"}"#));
        assert!(!is_chatgpt_sign_in(br#"{"auth_mode":"apikey","tokens":{"access_token":"x"}}"#));
        assert!(!is_chatgpt_sign_in(b"not json"));

        let kept = sign_in("r1", "2026-12-01T10:00:00.123456Z", "a");

        // Fractions of a second of another length are compared as times, not as text.
        assert!(renewed_later(sign_in("r2", "2026-12-01T10:00:00.5Z", "a").as_bytes(), kept.as_bytes()));
        assert!(!renewed_later(sign_in("r2", "2026-12-01T10:00:00.1Z", "a").as_bytes(), kept.as_bytes()));
        assert!(!renewed_later(kept.as_bytes(), kept.as_bytes()));
    }

    /// A JWT as a ChatGPT sign-in's tokens look, with these claims and a signature nobody checks.
    fn jwt(claims: serde_json::Value) -> String {
        fn encoded(bytes: &[u8]) -> String {
            const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut text = String::new();

            for chunk in bytes.chunks(3) {
                let block = chunk.iter().enumerate().fold(0u32, |block, (index, byte)| block | (u32::from(*byte) << (16 - 8 * index)));

                for index in 0..=chunk.len() {
                    text.push(ALPHABET[(block >> (18 - 6 * index)) as usize & 63] as char);
                }
            }

            text
        }

        format!("{}.{}.c2lnbmF0dXJl", encoded(br#"{"alg":"RS256","typ":"JWT"}"#), encoded(claims.to_string().as_bytes()))
    }

    fn codex_auth(access: &str, account: Option<&str>) -> Vec<u8> {
        serde_json::json!({
            "auth_mode": "chatgpt", "OPENAI_API_KEY": null, "last_refresh": "2026-12-01T10:00:00Z",
            "tokens": { "id_token": jwt(serde_json::json!({ "exp": 1 })), "access_token": access, "refresh_token": "refresh-never-handed-0001", "account_id": account },
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn a_codex_sign_in_becomes_e2es_chatgpt_login_with_the_access_token_alone() {
        // Codex's access token: 240 hours, the account and the residency nested in the auth claim.
        let access = jwt(serde_json::json!({ "exp": 2_000_000_000, "iat": 1_999_136_000,
            AUTH_CLAIM: { "chatgpt_account_id": "acct-from-claim", "chatgpt_compute_residency": "eu" } }));
        let handed = e2e_credentials(&codex_auth(&access, Some("acct-1")), 1_999_000_000).unwrap();
        let value: Value = serde_json::from_str(&handed.value).unwrap();

        assert_eq!(value, serde_json::json!({ "openai": { "access": access, "refresh": "", "expires": 0, "accountId": "acct-1", "residency": "eu" } }));
        assert_eq!(handed.access, access);
        // Nothing else of the sign-in: no refresh token, no id token.
        assert!(!handed.value.contains("refresh-never-handed") && !handed.value.contains("id_token"), "{}", handed.value);
        assert_eq!(format!("{handed:?}"), "E2eCredentials(***)");

        // No account in the file: the access token's; "no_constraint" is no residency, as e2e takes it.
        let access = jwt(serde_json::json!({ "exp": 2_000_000_000, AUTH_CLAIM: { "chatgpt_account_id": "acct-from-claim", "chatgpt_compute_residency": "no_constraint" } }));
        let value: Value = serde_json::from_str(&e2e_credentials(&codex_auth(&access, None), 0).unwrap().value).unwrap();
        assert_eq!(value["openai"], serde_json::json!({ "access": access, "refresh": "", "expires": 0, "accountId": "acct-from-claim" }));

        // A token whose claims cannot be read is handed as it is: nothing says it runs out.
        let value: Value = serde_json::from_str(&e2e_credentials(&codex_auth("opaque-token", Some("a")), 0).unwrap().value).unwrap();
        assert_eq!(value["openai"], serde_json::json!({ "access": "opaque-token", "refresh": "", "expires": 0, "accountId": "a" }));
    }

    #[test]
    fn a_codex_sign_in_that_runs_out_before_the_exploration_would_end_is_not_handed() {
        let access = jwt(serde_json::json!({ "exp": 2_000_000_000 }));

        assert!(e2e_credentials(&codex_auth(&access, Some("a")), 1_999_999_999).is_ok());
        assert_eq!(e2e_credentials(&codex_auth(&access, Some("a")), 2_000_000_000).unwrap_err(), EXPIRES_TOO_SOON);
        assert_eq!(e2e_credentials(&codex_auth(&access, Some("a")), 2_100_000_000).unwrap_err(), EXPIRES_TOO_SOON);
        // A sign-in with no access token at all has nothing to hand.
        assert_eq!(e2e_credentials(&codex_auth("", Some("a")), 0).unwrap_err(), EXPIRES_TOO_SOON);
        assert_eq!(e2e_credentials(b"not json", 0).unwrap_err(), NOT_SIGNED_IN_TO_EXPLORE);
    }

    #[test]
    fn an_exploration_reads_the_apps_sign_in_as_it_is_and_lends_nothing() {
        let folder = Folder::new("explore");
        let codex = signed_in(&folder);
        let access = jwt(serde_json::json!({ "exp": 2_000_000_000 }));

        std::fs::write(codex.home().join(AUTH_FILE), codex_auth(&access, Some("acct-1"))).unwrap();
        let before = std::fs::read(codex.home().join(AUTH_FILE)).unwrap();
        let handed = codex.e2e_credentials(1_900_000_000).unwrap();

        assert_eq!(handed.access, access);
        // Read, not lent: no turn waits for it, and the app's file is as it was.
        assert!(!codex.lent());
        assert_eq!(std::fs::read(codex.home().join(AUTH_FILE)).unwrap(), before);
        assert_eq!(codex.e2e_credentials(2_000_000_000).unwrap_err(), EXPIRES_TOO_SOON);

        codex.sign_out().unwrap();
        assert_eq!(codex.e2e_credentials(0).unwrap_err(), NOT_SIGNED_IN_TO_EXPLORE);
    }

    #[test]
    fn a_sign_in_at_its_usage_limit_is_paused_kept_so_and_signing_out_or_resuming_ends_it() {
        let folder = Folder::new("pause");
        let codex = signed_in(&folder);

        assert!(codex.usable());
        assert_eq!(codex.view().limited_until, None);

        let until = codex.pause_until(Some(chrono::Utc::now().timestamp() + 3600));

        assert!(!codex.usable() && codex.signed_in(), "still signed in, but nothing is offered on it");
        assert_eq!(codex.limited_until(), Some(until));
        assert_eq!(codex.view().limited_until, Some(crate::sign_in_pause::rfc3339(until)));
        // Kept beside the sign-in, for the app started again.
        assert!(codex.home().join(PAUSE_FILE).is_file());
        assert_eq!(CodexSignIn::new(&folder.0, None).limited_until(), Some(until));

        codex.resume();
        assert!(codex.usable());
        assert!(!codex.home().join(PAUSE_FILE).exists());

        codex.pause_until(None);
        assert!(!codex.usable());
        codex.sign_out().unwrap();
        assert!(!codex.home().join(PAUSE_FILE).exists(), "{:?}", files(codex.home()));
        assert_eq!(codex.view().limited_until, None);
        assert_eq!(CodexSignIn::new(&folder.0, None).pause.until(), None);
    }

    #[test]
    fn a_codex_turn_that_failed_for_the_usage_limit_says_when_it_resets_in_the_computers_time() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let now = chrono::TimeZone::with_ymd_and_hms(&zone, 2026, 12, 14, 10, 0, 0).unwrap();
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap().timestamp();

        assert_eq!(
            usage_limit_reset("You've hit your usage limit. Upgrade to Pro (https://openai.com/chatgpt/pricing) or try again at Dec 19th, 2026 9:20 AM.", &now),
            Some(Some(at("2026-12-19T09:20:00+01:00")))
        );
        assert_eq!(usage_limit_reset("You've hit your usage limit. Try again at Jan 2nd, 2027 11:05 PM.", &now), Some(Some(at("2027-01-02T23:05:00+01:00"))));
        // The same day: the time alone.
        assert_eq!(usage_limit_reset("You've hit your usage limit. Upgrade to Plus or try again at 3:45 PM.", &now), Some(Some(at("2026-12-14T15:45:00+01:00"))));
        // A limit with no time that can be read, and no limit at all.
        assert_eq!(usage_limit_reset("You've hit your usage limit. Upgrade to Pro or try again later.", &now), Some(None));
        assert_eq!(usage_limit_reset("The usage limit has been reached", &now), Some(None));
        assert_eq!(usage_limit_reset("stream disconnected before completion", &now), None);
    }

    #[test]
    fn base64url_reads_what_jwts_hold_with_or_without_padding() {
        assert_eq!(base64url("eyJhIjoxfQ").unwrap(), br#"{"a":1}"#);
        assert_eq!(base64url("eyJhIjoxfQ==").unwrap(), br#"{"a":1}"#);
        assert_eq!(base64url("-_-_").unwrap(), vec![0xfb, 0xff, 0xbf]);
        assert_eq!(base64url("+/+/").unwrap(), vec![0xfb, 0xff, 0xbf]);
        assert!(base64url("a.b").is_none());
        assert_eq!(base64url("").unwrap(), Vec::<u8>::new());
    }
}
