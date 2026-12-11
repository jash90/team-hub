//! Updating the app from the newest published `desktop-v*` release (Tauri's updater plugin).
//!
//! The plugin reads `latest.json` from the release GitHub calls the latest one
//! (`plugins.updater.endpoints` in `tauri.conf.json`), which is never a draft: a release is
//! offered only once a person has published it. It offers only a version newer than this
//! one, and installs only a file signed with the key whose public half is
//! `plugins.updater.pubkey`.
//!
//! The app looks once at start, quietly, and when asked (Settings, the tray menu); it never
//! installs without the person's click. The macOS `.app`, the Windows installer and the Linux
//! AppImage are replaced in place. A `.deb` or `.rpm` belongs to the system's package
//! manager: the app only says that a new version exists and where its release is.
//!
//! What went wrong reaches the interface as a [`Failure`]: a [`Reason`] code and the library's
//! own words, which the interface puts into a sentence in its language
//! (`ui/src/views/updates.tsx`). Nothing here shows a native dialog, since only the interface
//! knows which language the person chose; the English sentences of [`Failure`]'s `Display` are
//! for the log.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::utils::{config::BundleType, platform};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use crate::{show_window, stage, Shell};

/// The event that tells the interface an update was found without it asking: at start, or
/// from the tray menu. Its payload is an [`Offer`].
pub const FOUND: &str = "update-found";
/// The event that tells the interface how the download and the installation go. Its payload
/// is a [`Progress`].
pub const PROGRESS: &str = "update-progress";
/// The event that tells the interface what the tray menu's "Check for updates" found when it
/// found nothing to offer: this is the newest version, or the look failed. Its payload is a
/// [`Looked`]. An offer goes out as [`FOUND`].
pub const LOOKED: &str = "update-looked";

/// How long a Windows app whose installer could not start shows why before it starts again.
const RESTART_AFTER: Duration = Duration::from_secs(10);

/// Where the releases are, for the page an offer links to.
const RELEASES: &str = "https://github.com/jash90/team-hub/releases";

/// What the interface is told about a newer release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub version: String,
    /// The version running now.
    pub current: String,
    pub notes: Option<String>,
    /// When the release was published, as `latest.json` says it (RFC 3339).
    pub date: Option<String>,
    /// Whether this copy of the app can replace itself. False for a `.deb` or `.rpm`.
    pub installable: bool,
    /// The release's page on GitHub.
    pub page: String,
}

/// Why looking for or installing an update did not work. The interface has a sentence for
/// each, in its language; the serialized names are what it matches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// The newest published release has no `latest.json` (GitHub answers 404): it was built
    /// without the signing key, or before the app could update itself.
    NoUpdateFile,
    /// Its `latest.json` names no file for this system.
    NoUpdateForSystem,
    /// GitHub could not be reached.
    Network,
    /// The file's signature does not match the key in `tauri.conf.json`.
    Signature,
    /// Anything else; `detail` says what.
    Other,
    /// *Update* was clicked before a look found anything.
    NotLooked,
    /// A `.deb` or `.rpm` install, which the system's package manager updates.
    Package,
    /// An installation is already under way.
    Busy,
}

/// What the interface is told when looking for or installing an update did not work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub reason: Reason,
    /// The library's own words (English), for the reasons whose sentence quotes them:
    /// `network`, `signature` and `other`; for `noUpdateForSystem`, the names of the systems
    /// the updater asked for, which only the log shows.
    pub detail: Option<String>,
}

impl Failure {
    fn new(reason: Reason) -> Self {
        Failure { reason, detail: None }
    }

    fn with(reason: Reason, detail: impl fmt::Display) -> Self {
        Failure { reason, detail: Some(detail.to_string()) }
    }
}

/// A refusal from elsewhere, such as [`stage::local_only`]'s.
impl From<String> for Failure {
    fn from(detail: String) -> Self {
        Failure::with(Reason::Other, detail)
    }
}

/// The English sentence, for the log.
impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = self.detail.as_deref().unwrap_or("no details");

        match self.reason {
            Reason::NoUpdateFile => formatter.write_str("The newest published release offers no update file (latest.json), so there is nothing to update to from here. Its page may still have a newer installer."),
            Reason::NoUpdateForSystem => write!(formatter, "The newest published release has no update for this system ({detail}). Its page may still have an installer for it."),
            Reason::Network => write!(formatter, "TeamHub could not reach GitHub to look for updates ({detail})."),
            Reason::Signature => write!(formatter, "The update's signature does not match TeamHub's key, so it was not installed ({detail})."),
            Reason::Other => write!(formatter, "The update failed: {detail}."),
            Reason::NotLooked => formatter.write_str("Look for updates first."),
            Reason::Package => formatter.write_str("This copy of TeamHub was installed by a package; get the new version from its release page."),
            Reason::Busy => formatter.write_str("The update is being installed already."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// `downloading`, then `installing`, after which the app restarts; `failed` with `failure`.
    pub phase: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub failure: Option<Failure>,
    /// With `failed`: the app starts again as it was by itself in a few seconds (Windows, when
    /// the installer could not start after the threads were stopped).
    pub restarts: bool,
}

impl Progress {
    fn going(phase: &'static str, downloaded: u64, total: Option<u64>) -> Self {
        Progress { phase, downloaded, total, failure: None, restarts: false }
    }

    fn failed(failure: Failure, restarts: bool) -> Self {
        Progress { phase: "failed", downloaded: 0, total: None, failure: Some(failure), restarts }
    }
}

/// What the tray menu's look found when it had nothing to offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Looked {
    /// The version running now.
    pub current: String,
    /// None: it is the newest version.
    pub failure: Option<Failure>,
}

/// An installation that did not happen.
struct Stopped {
    failure: Failure,
    /// The app starts again by itself (see [`Progress::restarts`]).
    restarts: bool,
}

impl From<Failure> for Stopped {
    fn from(failure: Failure) -> Self {
        Stopped { failure, restarts: false }
    }
}

/// The update found last, kept for the click that installs it.
#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<(Update, Offer)>>,
    installing: AtomicBool,
}

impl Updates {
    fn offer(&self) -> Option<Offer> {
        self.found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref().map(|(_, offer)| offer.clone())
    }

    fn keep(&self, found: Option<(Update, Offer)>) {
        *self.found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = found;
    }
}

/// Whether this copy of the app can replace itself. On Linux only an AppImage can: the
/// plugin picks how to install from the bundle type the bundler marked in the binary, and
/// replaces the file `APPIMAGE` names (the AppImage runtime sets it to its own path). A
/// `.deb` or `.rpm` install is the package manager's, even when it was started from another
/// AppImage that passed its `APPIMAGE` on.
pub fn installable(os: &str, bundle: Option<BundleType>, appimage: Option<&str>) -> bool {
    match os {
        "linux" => bundle == Some(BundleType::AppImage) && appimage.is_some_and(|path| !path.trim().is_empty()),
        "macos" | "windows" => true,
        _ => false,
    }
}

/// The release page of a version.
pub fn release_page(version: &str) -> String {
    format!("{RELEASES}/tag/desktop-v{version}")
}

/// What is offered for a release the plugin found newer than this app.
pub fn offer(version: &str, current: &str, notes: Option<&str>, manifest: &Value, installable: bool) -> Offer {
    Offer {
        version: version.to_string(),
        current: current.to_string(),
        notes: notes.map(str::trim).filter(|notes| !notes.is_empty()).map(str::to_string),
        date: manifest.get("pub_date").and_then(Value::as_str).map(str::to_string),
        installable,
        page: release_page(version),
    }
}

/// Why looking for or installing an update failed, as the interface is told it.
pub fn explain(error: &Error) -> Failure {
    match error {
        Error::ReleaseNotFound => Failure::new(Reason::NoUpdateFile),
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => Failure::with(Reason::NoUpdateForSystem, error),
        Error::Reqwest(_) | Error::Network(_) => Failure::with(Reason::Network, error),
        Error::Minisign(_) | Error::SignatureUtf8(_) | Error::Base64(_) | Error::SignedVersionMismatch { .. } => Failure::with(Reason::Signature, error),
        _ => Failure::with(Reason::Other, error),
    }
}

fn current_installable() -> bool {
    installable(std::env::consts::OS, platform::bundle_type(), std::env::var("APPIMAGE").ok().as_deref())
}

/// Asks for the newest published release and keeps what it offers.
async fn look(app: &AppHandle) -> Result<Option<Offer>, Failure> {
    let found = app.updater().map_err(|error| explain(&error))?.check().await.map_err(|error| explain(&error))?;
    let found = found.map(|update| {
        let offered = offer(&update.version, &update.current_version, update.body.as_deref(), &update.raw_json, current_installable());

        (update, offered)
    });
    let offered = found.as_ref().map(|(_, offered)| offered.clone());

    app.state::<Updates>().keep(found);

    Ok(offered)
}

/// The look at start, once the window is there. A failure is only logged: nobody asked.
pub fn look_at_start(app: &AppHandle) {
    // A development build is not what the releases replace.
    if cfg!(debug_assertions) {
        return;
    }

    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        match look(&app).await {
            Ok(Some(offered)) => {
                let _ = app.emit(FOUND, &offered);
            }
            Ok(None) => {}
            Err(reason) => eprintln!("TeamHub: looking for an update at start failed: {reason}"),
        }
    });
}

/// The tray menu's "Check for updates": the window comes up and shows what was found, an offer
/// as at start, or else that this is the newest version or why the look failed, in the
/// interface's language (no native dialog: only the interface knows the language).
pub fn look_from_tray(app: &AppHandle) {
    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        let outcome = look(&app).await;

        show_window(&app);

        match outcome {
            Ok(Some(offered)) => {
                let _ = app.emit(FOUND, &offered);
            }
            Ok(None) => {
                let _ = app.emit(LOOKED, Looked { current: app.package_info().version.to_string(), failure: None });
            }
            Err(failure) => {
                eprintln!("TeamHub: looking for an update from the tray failed: {failure}");
                let _ = app.emit(LOOKED, Looked { current: app.package_info().version.to_string(), failure: Some(failure) });
            }
        }
    });
}

/// What was found last, at start or by hand; none when nothing newer was.
#[tauri::command]
pub fn update_offered(webview: tauri::Webview, state: State<'_, Updates>) -> Result<Option<Offer>, Failure> {
    stage::local_only(&webview)?;

    Ok(state.offer())
}

/// Settings → Check for updates.
#[tauri::command]
pub async fn update_check(app: AppHandle, webview: tauri::Webview) -> Result<Option<Offer>, Failure> {
    stage::local_only(&webview)?;

    look(&app).await
}

/// The *Update* button: downloads the update found last, checks its signature, stops the
/// threads that work (as Quit does), installs it and restarts the app.
#[tauri::command]
pub async fn update_install(app: AppHandle, webview: tauri::Webview) -> Result<(), Failure> {
    stage::local_only(&webview)?;

    let updates = app.state::<Updates>();
    let Some((update, offered)) = updates.found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else {
        return Err(Failure::new(Reason::NotLooked));
    };

    if !offered.installable {
        return Err(Failure::new(Reason::Package));
    }

    if updates.installing.swap(true, Ordering::SeqCst) {
        return Err(Failure::new(Reason::Busy));
    }

    let outcome = install(&app, &update).await;

    updates.installing.store(false, Ordering::SeqCst);

    outcome.map_err(|stopped| {
        eprintln!("TeamHub: installing the update failed: {}", stopped.failure);
        let _ = app.emit(PROGRESS, Progress::failed(stopped.failure.clone(), stopped.restarts));

        stopped.failure
    })
}

async fn install(app: &AppHandle, update: &Update) -> Result<(), Stopped> {
    let mut downloaded = 0u64;
    let mut shown = Instant::now();
    let bytes = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;

                if shown.elapsed() >= Duration::from_millis(150) {
                    shown = Instant::now();
                    let _ = app.emit(PROGRESS, Progress::going("downloading", downloaded, total));
                }
            },
            || {},
        )
        .await
        .map_err(|error| explain(&error))?;

    let _ = app.emit(PROGRESS, Progress::going("installing", bytes.len() as u64, Some(bytes.len() as u64)));

    // On Windows the plugin starts the installer and ends this process, so the threads are
    // stopped first; the installer starts the new version. If it cannot start, the window
    // says why (the interface knows the person's language, a native dialog would not) and the
    // app starts again as it was a few seconds later, since its core is closed by then.
    if cfg!(windows) {
        app.state::<Shell>().desktop.shutdown().await;

        if let Err(error) = update.install(&bytes) {
            let again = app.clone();

            std::thread::spawn(move || {
                std::thread::sleep(RESTART_AFTER);
                again.restart();
            });

            return Err(Stopped { failure: explain(&error), restarts: true });
        }

        return Ok(());
    }

    // Elsewhere the new app replaces the old one on disk while this one runs, so a failure
    // leaves it working as it was.
    update.install(&bytes).map_err(|error| explain(&error))?;
    app.state::<Shell>().desktop.shutdown().await;
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_appimage_replaces_itself_on_linux() {
        let appimage = Some("/home/a/TeamHub.AppImage");

        assert!(installable("linux", Some(BundleType::AppImage), appimage));
        assert!(!installable("linux", Some(BundleType::AppImage), None));
        assert!(!installable("linux", Some(BundleType::AppImage), Some("  ")));
        // Started from another AppImage (a terminal in an AppImage editor) that passed its
        // APPIMAGE on: the plugin would install a .deb or .rpm, or replace that other file.
        assert!(!installable("linux", Some(BundleType::Deb), appimage));
        assert!(!installable("linux", Some(BundleType::Rpm), appimage));
        assert!(!installable("linux", None, appimage), "a binary the bundler did not mark");
        assert!(!installable("linux", Some(BundleType::Deb), None));
        assert!(installable("macos", Some(BundleType::App), None));
        assert!(installable("windows", Some(BundleType::Nsis), None));
        assert!(!installable("freebsd", None, None));
    }

    #[test]
    fn an_offer_carries_the_release_page_the_date_and_trimmed_notes() {
        let manifest = json!({ "version": "0.7.2", "pub_date": "2026-12-12T10:00:00Z", "platforms": {} });
        let offered = offer("0.7.2", "0.7.1", Some("  TeamHub desktop 0.7.2.\n"), &manifest, false);

        assert_eq!(
            offered,
            Offer {
                version: "0.7.2".into(),
                current: "0.7.1".into(),
                notes: Some("TeamHub desktop 0.7.2.".into()),
                date: Some("2026-12-12T10:00:00Z".into()),
                installable: false,
                page: "https://github.com/jash90/team-hub/releases/tag/desktop-v0.7.2".into(),
            }
        );
        assert_eq!(offer("1.0.0", "0.9.0", Some(" "), &json!({}), true).notes, None);
        assert_eq!(offer("1.0.0", "0.9.0", None, &json!({}), true).date, None);
    }

    #[test]
    fn each_error_of_the_plugin_has_its_reason_and_keeps_its_words_where_they_are_quoted() {
        assert_eq!(explain(&Error::ReleaseNotFound), Failure { reason: Reason::NoUpdateFile, detail: None });
        // The log names the system the updater asked for; the interface's sentence leaves it out.
        for (missing, name) in [(explain(&Error::TargetsNotFound(vec!["linux-x86_64".into()])), "linux-x86_64"), (explain(&Error::TargetNotFound("darwin-aarch64-app".into())), "darwin-aarch64-app")] {
            assert_eq!(missing.reason, Reason::NoUpdateForSystem);
            assert!(missing.detail.as_deref().is_some_and(|detail| detail.contains(name)), "{missing:?}");
        }
        assert!(explain(&Error::TargetNotFound("darwin-aarch64-app".into())).to_string().contains("darwin-aarch64-app"));

        let network = explain(&Error::Network("timed out".into()));

        assert_eq!(network.reason, Reason::Network);
        assert!(network.detail.as_deref().is_some_and(|detail| detail.contains("timed out")), "{network:?}");
        assert_eq!(explain(&Error::SignatureUtf8("x".into())).reason, Reason::Signature);
        assert_eq!(explain(&Error::SignedVersionMismatch { signed: "0.7.1".into(), announced: "0.7.2".into() }).reason, Reason::Signature);

        let other = explain(&Error::UnsupportedOs);

        assert_eq!(other.reason, Reason::Other);
        assert!(other.detail.is_some());
        // A refusal from elsewhere (stage::local_only) is shown as it was said.
        assert_eq!(Failure::from("Only the app's own interface can do this.".to_string()), Failure { reason: Reason::Other, detail: Some("Only the app's own interface can do this.".into()) });
    }

    /// Every reason there is, for the checks below.
    const REASONS: [Reason; 8] =
        [Reason::NoUpdateFile, Reason::NoUpdateForSystem, Reason::Network, Reason::Signature, Reason::Other, Reason::NotLooked, Reason::Package, Reason::Busy];

    /// A reason added to the enum but not to `REASONS` stops this from compiling.
    fn listed(reason: Reason) -> bool {
        match reason {
            Reason::NoUpdateFile | Reason::NoUpdateForSystem | Reason::Network | Reason::Signature | Reason::Other | Reason::NotLooked | Reason::Package | Reason::Busy => {
                REASONS.contains(&reason)
            }
        }
    }

    fn code(reason: Reason) -> String {
        serde_json::to_value(reason).unwrap().as_str().unwrap().to_string()
    }

    /// The interface matches on these names; it cannot see the enum.
    #[test]
    fn the_interface_gets_the_reasons_by_these_names() {
        assert!(REASONS.into_iter().all(listed));
        assert_eq!(
            REASONS.map(code),
            ["noUpdateFile", "noUpdateForSystem", "network", "signature", "other", "notLooked", "package", "busy"].map(String::from)
        );
        assert_eq!(
            serde_json::to_value(Progress::failed(Failure::with(Reason::Network, "timed out"), true)).unwrap(),
            json!({ "phase": "failed", "downloaded": 0, "total": null, "failure": { "reason": "network", "detail": "timed out" }, "restarts": true })
        );
        assert_eq!(serde_json::to_value(Looked { current: "0.7.1".into(), failure: None }).unwrap(), json!({ "current": "0.7.1", "failure": null }));
    }

    /// Each reason has its own sentence in the interface, which `npm run i18n` checks has Polish.
    #[test]
    fn the_interface_has_a_sentence_for_every_reason() {
        let interface = include_str!("../../ui/src/views/updates.tsx");

        for reason in REASONS {
            let case = format!("case '{}':", code(reason));

            assert!(interface.contains(&case), "ui/src/views/updates.tsx has no `{case}` for {reason:?}");
        }
    }

    /// The log keeps the English sentences, with the library's words where they belong.
    #[test]
    fn the_log_says_it_in_english() {
        assert!(Failure::new(Reason::NoUpdateFile).to_string().contains("no update file (latest.json)"));
        assert!(Failure::new(Reason::NoUpdateForSystem).to_string().contains("no update for this system"));
        assert_eq!(Failure::with(Reason::Network, "timed out").to_string(), "TeamHub could not reach GitHub to look for updates (timed out).");
        assert!(Failure::with(Reason::Signature, "bad").to_string().contains("does not match TeamHub's key"));
        assert_eq!(Failure::with(Reason::Other, "disk full").to_string(), "The update failed: disk full.");
        assert_eq!(Failure::new(Reason::Busy).to_string(), "The update is being installed already.");
    }

    /// The configuration the installed apps will trust for as long as they are installed.
    #[test]
    fn the_configuration_names_the_key_the_releases_and_the_artifacts() {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let updater = &config["plugins"]["updater"];

        assert_eq!(
            updater["pubkey"],
            "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDU0NkE5NTQ3QTUyM0U3MzgKUldRNDV5T2xSNVZxVkFBNnF1TVNxc3ZodHhvQUZiV3IxUDcwZWJScExMWTJieklPcjNtVkhSV2EK"
        );
        assert_eq!(updater["endpoints"], json!(["https://github.com/jash90/team-hub/releases/latest/download/latest.json"]));
        assert_eq!(config["bundle"]["createUpdaterArtifacts"], true);
        // The plugin's default: only a newer version is offered.
        assert!(updater.get("allowDowngrades").is_none());
        // The signature carries the version it was signed for (the CLI writes it into the trusted
        // comment), so a latest.json pairing a new version with an older, genuinely signed file is
        // refused: no forced downgrade through a tampered endpoint response.
        assert_eq!(updater["requireSignedVersion"], json!(true));

        // What a release build without the signing key merges in (desktop-release.yml).
        let off: Value = serde_json::from_str(include_str!("../no-updater-artifacts.json")).unwrap();

        assert_eq!(off, json!({ "bundle": { "createUpdaterArtifacts": false } }));
    }
}
