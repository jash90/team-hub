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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::utils::{config::BundleType, platform};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use crate::{show_window, stage, Shell, TITLE};

/// The event that tells the interface an update was found without it asking: at start, or
/// from the tray menu. Its payload is an [`Offer`].
pub const FOUND: &str = "update-found";
/// The event that tells the interface how the download and the installation go. Its payload
/// is a [`Progress`].
pub const PROGRESS: &str = "update-progress";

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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// `downloading`, then `installing`, after which the app restarts; `failed` with `error`.
    pub phase: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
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

/// A sentence for the person about why looking for or installing an update failed.
pub fn explain(error: &Error) -> String {
    match error {
        // The newest published release has no `latest.json` (GitHub answers 404): it was
        // built without the signing key, or before the app could update itself.
        Error::ReleaseNotFound => {
            "The newest published release offers no update file (latest.json), so there is nothing to update to from here. Its page may still have a newer installer.".to_string()
        }
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => {
            "The newest published release has no update for this system. Its page may still have an installer for it.".to_string()
        }
        Error::Reqwest(_) | Error::Network(_) => format!("TeamHub could not reach GitHub to look for updates ({error})."),
        Error::Minisign(_) | Error::SignatureUtf8(_) | Error::Base64(_) | Error::SignedVersionMismatch { .. } => format!(
            "The update's signature does not match TeamHub's key, so it was not installed ({error})."
        ),
        _ => format!("The update failed: {error}."),
    }
}

fn current_installable() -> bool {
    installable(std::env::consts::OS, platform::bundle_type(), std::env::var("APPIMAGE").ok().as_deref())
}

/// Asks for the newest published release and keeps what it offers.
async fn look(app: &AppHandle) -> Result<Option<Offer>, String> {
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

/// The tray menu's "Check for updates": the window shows what was found; when nothing was,
/// or the look failed, a dialog says so.
pub fn look_from_tray(app: &AppHandle) {
    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        match look(&app).await {
            Ok(Some(offered)) => {
                show_window(&app);
                let _ = app.emit(FOUND, &offered);
            }
            Ok(None) => {
                let current = app.package_info().version.to_string();

                app.dialog().message(format!("TeamHub {current} is the newest version.")).title(TITLE).show(|_| {});
            }
            Err(reason) => {
                app.dialog().message(reason).title(TITLE).kind(MessageDialogKind::Warning).show(|_| {});
            }
        }
    });
}

/// What was found last, at start or by hand; none when nothing newer was.
#[tauri::command]
pub fn update_offered(webview: tauri::Webview, state: State<'_, Updates>) -> Result<Option<Offer>, String> {
    stage::local_only(&webview)?;

    Ok(state.offer())
}

/// Settings → Check for updates.
#[tauri::command]
pub async fn update_check(app: AppHandle, webview: tauri::Webview) -> Result<Option<Offer>, String> {
    stage::local_only(&webview)?;

    look(&app).await
}

/// The *Update* button: downloads the update found last, checks its signature, stops the
/// threads that work (as Quit does), installs it and restarts the app.
#[tauri::command]
pub async fn update_install(app: AppHandle, webview: tauri::Webview) -> Result<(), String> {
    stage::local_only(&webview)?;

    let updates = app.state::<Updates>();
    let Some((update, offered)) = updates.found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else {
        return Err("Look for updates first.".to_string());
    };

    if !offered.installable {
        return Err(format!("This copy of TeamHub was installed by a package; get {} from {}.", offered.version, offered.page));
    }

    if updates.installing.swap(true, Ordering::SeqCst) {
        return Err("The update is being installed already.".to_string());
    }

    let outcome = install(&app, &update).await;

    updates.installing.store(false, Ordering::SeqCst);

    if let Err(reason) = &outcome {
        let _ = app.emit(PROGRESS, Progress { phase: "failed", downloaded: 0, total: None, error: Some(reason.clone()) });
    }

    outcome
}

async fn install(app: &AppHandle, update: &Update) -> Result<(), String> {
    let mut downloaded = 0u64;
    let mut shown = Instant::now();
    let bytes = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;

                if shown.elapsed() >= Duration::from_millis(150) {
                    shown = Instant::now();
                    let _ = app.emit(PROGRESS, Progress { phase: "downloading", downloaded, total, error: None });
                }
            },
            || {},
        )
        .await
        .map_err(|error| explain(&error))?;

    let _ = app.emit(PROGRESS, Progress { phase: "installing", downloaded: bytes.len() as u64, total: Some(bytes.len() as u64), error: None });

    // On Windows the plugin starts the installer and ends this process, so the threads are
    // stopped first; the installer starts the new version. If it cannot start, the app
    // starts again as it was, since its core is closed by then.
    if cfg!(windows) {
        app.state::<Shell>().desktop.shutdown().await;

        if let Err(error) = update.install(&bytes) {
            let reason = explain(&error);
            let again = app.clone();

            app.dialog()
                .message(format!("{reason}\n\nTeamHub starts again as it was."))
                .title(TITLE)
                .kind(MessageDialogKind::Warning)
                .show(move |_| {
                    again.restart();
                });

            return Err(reason);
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
    fn the_reasons_say_what_happened() {
        assert!(explain(&Error::ReleaseNotFound).contains("no update file (latest.json)"));
        assert!(explain(&Error::TargetsNotFound(vec!["linux-x86_64".into()])).contains("no update for this system"));
        assert!(explain(&Error::Network("timed out".into())).starts_with("TeamHub could not reach GitHub"));
        assert!(explain(&Error::SignatureUtf8("x".into())).contains("does not match TeamHub's key"));
        assert!(explain(&Error::SignedVersionMismatch { signed: "0.7.1".into(), announced: "0.7.2".into() }).contains("was not installed"));
        assert!(explain(&Error::UnsupportedOs).starts_with("The update failed:"));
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
