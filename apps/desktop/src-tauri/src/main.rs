//! The window. Everything the app's own interface can do is a command of `hub-desktop-core`,
//! forwarded by name; this crate adds only what needs a desktop: the tray, system
//! notifications, keeping the window's size, and the server's web interface shown in the
//! same window (`stage.rs`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The agent bridge drives the app from outside without a password; an installed app must
// never carry it (TEAM-121).
#[cfg(all(feature = "agent-bridge", not(debug_assertions)))]
compile_error!("The agent bridge is for debug builds only: build a release without `--features agent-bridge`.");

#[cfg(all(debug_assertions, feature = "agent-bridge"))]
mod agent_bridge;
mod environment;
mod runtime;
mod stage;
mod update;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_desktop_core::config::{self, Paths};
use hub_desktop_core::model::AppEvent;
use hub_desktop_core::secrets::OsKeychain;
use hub_desktop_core::{commands, helpers, Desktop, OpenOptions};
use serde_json::Value;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent, Wry};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::broadcast::error::RecvError;

/// The name of the event the interface listens to; its payload is an `AppEvent`.
const EVENT: &str = "hub";

/// Run from a terminal, the app fetches the agent runtime, prints what npm says, and ends.
const FETCH_FLAG: &str = "--fetch-agent-runtime";
const TITLE: &str = "TeamHub";
const NO_THREADS: [&str; 2] = ["TeamHub: agent threads cannot start", "TeamHub: nie można uruchomić wątków agenta"];

/// The words in the interface's language, out of the English and the Polish ones. English when
/// the interface has not said yet which language it is in.
fn in_language<T>(language: Option<&str>, [english, polish]: [T; 2]) -> T {
    if language == Some("pl") {
        polish
    } else {
        english
    }
}

fn say<T>(app: &AppHandle, words: [T; 2]) -> T {
    in_language(app.state::<Shell>().desktop.core().settings().language.as_deref(), words)
}

/// The agent runtime of an installed app (see `runtime.rs`), and how fetching it is going.
struct Fetch {
    plan: runtime::Plan,
    node: String,
    fetching: AtomicBool,
    /// Why the last try did not end with a runtime, in English and in Polish.
    failure: Mutex<Option<[String; 2]>>,
}

impl Fetch {
    /// Why a thread cannot start right now, when it cannot. Looks at the disk, so a runtime
    /// that was removed while the app runs is noticed. In English and in Polish.
    fn in_the_way(&self) -> Option<[String; 2]> {
        let fetching = self.fetching.load(Ordering::SeqCst);

        if self.plan.is_ready() {
            // Placed, but a fetch has not ended yet: the core may still be looking for the Codex
            // helper the runtime brings, and a Codex thread started now would find none (TEAM-117).
            return fetching.then(|| {
                [
                    "TeamHub is getting the agent runtime ready. Start the thread again in a moment.",
                    "TeamHub przygotowuje środowisko agenta. Uruchom wątek ponownie za chwilę.",
                ]
                .map(String::from)
            });
        }

        let last = self.failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();

        Some(match last.filter(|_| !fetching) {
            Some([reason, reason_pl]) => [
                format!("The agent runtime is not on this computer. The last try ended with: {reason} TeamHub is trying again now and will say how it went."),
                format!("Na tym komputerze nie ma środowiska agenta. Ostatnia próba skończyła się tak: {reason_pl} TeamHub właśnie próbuje ponownie i powie, jak poszło."),
            ],
            None => {
                let [what, what_pl] = runtime::WHAT;

                [
                    format!("TeamHub is downloading {what}. Start the thread again when it says the runtime is ready."),
                    format!("TeamHub pobiera {what_pl}. Uruchom wątek ponownie, gdy powie, że środowisko jest gotowe."),
                ]
            }
        })
    }
}

pub(crate) struct Shell {
    pub(crate) desktop: Desktop,
    /// None when the helper does not come from a fetched runtime: `TEAM_HUB_SIDECAR`, or a
    /// run from the source tree with `sidecar/node_modules` in it.
    fetch: Option<Arc<Fetch>>,
    /// The runner's rounds start when the server was tried and the runtime is settled, so
    /// that no delegated run is claimed only to fail for want of a runtime being downloaded.
    connected: AtomicBool,
    settled: AtomicBool,
    background: AtomicBool,
}

/// The one command: a command of the core by name. See `hub_desktop_core::commands`.
#[tauri::command]
async fn hub(app: AppHandle, webview: tauri::Webview, state: State<'_, Shell>, command: String, args: Option<Value>) -> Result<Value, String> {
    // The server's web interface is in the same window and must not reach the core.
    stage::local_only(&webview)?;

    // The two commands that start the helper look for the runtime first. Without it they say
    // so, instead of a thread failing, and the download is started if it is not under way.
    if matches!(command.as_str(), "start_thread" | "say_to_thread") {
        if let Some(reason) = state.fetch.as_deref().and_then(Fetch::in_the_way) {
            fetch_runtime(&app, true);

            return Err(say(&app, reason));
        }
    }

    commands::invoke(&state.desktop, &command, args.unwrap_or(Value::Null)).await
}

pub(crate) fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_window(stage::LOCAL) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Passes the core's events to the window, and raises a system notification for the ones
/// that need the person.
fn forward_events(app: AppHandle, desktop: &Desktop) {
    let mut events = desktop.subscribe();

    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let AppEvent::Notify { title, body, .. } = &event {
                        let _ = app.notification().builder().title(title).body(body).show();
                    }

                    let _ = app.emit(EVENT, &event);
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}

fn tray_menu(app: &AppHandle, fetches: bool) -> tauri::Result<Menu<Wry>> {
    let item = |id: &str, words: [&str; 2]| MenuItem::with_id(app, id, say(app, words), true, None::<&str>);
    let open = item("open", ["Open TeamHub", "Otwórz TeamHub"])?;
    let runtime = item("runtime", ["Download the agent runtime", "Pobierz środowisko agenta"])?;
    let updates = item("updates", ["Check for updates", "Sprawdź aktualizacje"])?;
    let quit = item("quit", ["Quit (stops working threads)", "Zakończ (zatrzymuje pracujące wątki)"])?;

    if fetches {
        Menu::with_items(app, &[&open, &runtime, &updates, &quit])
    } else {
        Menu::with_items(app, &[&open, &updates, &quit])
    }
}

/// The interface says which language it is in, when it loads and when the person chooses
/// another: the tray menu follows at once. The language is kept, because at the next start the
/// tray menu and the first dialogs come before the interface.
pub(crate) async fn speak(app: &AppHandle, language: String) -> Result<(), String> {
    let shell = app.state::<Shell>();

    if shell.desktop.core().settings().language.as_ref() == Some(&language) {
        return Ok(());
    }

    let kept = shell.desktop.run(move |core| core.set_language(&language)).await;

    if let Some(tray) = app.tray_by_id("main") {
        tray_menu(app, shell.fetch.is_some()).and_then(|menu| tray.set_menu(Some(menu))).map_err(|error| error.to_string())?;
    }

    kept.map_err(|error| error.to_string())
}

/// At the first start the interface has not said its language yet, and a dialog that did not wait
/// would be in English whatever it is. Not for the main thread, which the interface needs to load.
fn wait_for_language(app: &AppHandle) {
    let since = Instant::now();

    while app.state::<Shell>().desktop.core().settings().language.is_none() && since.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn tray(app: &AppHandle, fetches: bool) -> tauri::Result<()> {
    let menu = tray_menu(app, fetches)?;
    let mut builder = TrayIconBuilder::with_id("main").tooltip(TITLE).menu(&menu).on_menu_event(|app, event| match event.id.as_ref() {
        "open" => show_window(app),
        "runtime" => fetch_runtime(app, true),
        "updates" => update::look_from_tray(app),
        "quit" => {
            let app = app.clone();

            // No agent keeps working after the app is gone.
            tauri::async_runtime::spawn(async move {
                app.state::<Shell>().desktop.shutdown().await;
                app.exit(0);
            });
        }
        _ => {}
    });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;

    Ok(())
}

/// Where the agent runtime of this app is or will be: named after the helper the installer
/// carries (`bundle.resources` in `tauri.conf.json`), under the app's data folder. None when
/// the installed files are not there.
fn planned(resources: Option<PathBuf>, paths: &Paths) -> Option<runtime::Plan> {
    // On Windows the resource folder comes in the `\\?\` form, which Node does not take.
    let bundled = environment::plain_path(&resources?.join("sidecar"));
    let data = paths.state.parent()?;

    runtime::Plan::new(&bundled, data).ok().filter(|plan| plan.launcher().is_file())
}

/// Whether `TEAM_HUB_SIDECAR` or `TEAM_HUB_SIDECAR_CLAUDE_CODE` replaces the helper, read the
/// way the core reads them.
fn helper_is_replaced() -> bool {
    helpers::default_is_named(std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))))
}

/// Whether this program was built from a source tree that is here and has the helper's
/// dependencies installed: a development run, which then needs no download. In an installed
/// app the folder named is the build machine's.
fn source_tree_has_the_runtime() -> bool {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sidecar/node_modules/@anthropic-ai/claude-agent-sdk/package.json").is_file()
}

/// The program a person would start from a terminal.
fn this_program() -> String {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .map_or_else(|| "team-hub-desktop".to_string(), |path| path.display().to_string())
}

/// Shows how the download is going where it can always be seen: the window's title and the
/// tray's tooltip. None puts both back.
fn show_progress(app: &AppHandle, line: Option<&str>) {
    let title = match line {
        Some(line) => {
            let downloading = say(app, ["downloading the agent runtime…", "pobieranie środowiska agenta…"]);

            format!("{TITLE} · {downloading} {}", line.trim_start_matches("npm http ").chars().take(90).collect::<String>())
        }
        None => TITLE.to_string(),
    };

    if let Some(window) = app.get_window(stage::LOCAL) {
        let _ = window.set_title(&title);
    }

    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(&title));
    }
}

/// Starts what runs for as long as the app does, once, when both the server was tried and
/// the agent runtime is settled one way or the other.
fn start_background_when_due(app: &AppHandle) {
    let shell = app.state::<Shell>();

    if shell.connected.load(Ordering::SeqCst) && shell.settled.load(Ordering::SeqCst) && !shell.background.swap(true, Ordering::SeqCst) {
        let desktop = shell.desktop.clone();

        tauri::async_runtime::spawn(async move { desktop.start_background() });
    }
}

/// Makes sure the agent runtime is on this computer, on a thread of its own, and tells the
/// person what happens: a dialog when a download starts, its progress in the window's title,
/// a notification when it is there, and the reason with a Retry button when it failed. With
/// the runtime already there it only puts this app's helper beside it, without the network.
fn fetch_runtime(app: &AppHandle, announce: bool) {
    let Some(fetch) = app.state::<Shell>().fetch.clone() else { return };

    if fetch.fetching.swap(true, Ordering::SeqCst) {
        return;
    }

    let app = app.clone();

    std::thread::spawn(move || {
        // Until this ends, Settings → Codex says Codex comes with the runtime (TEAM-117).
        app.state::<Shell>().desktop.core().agent_runtime_fetching();
        wait_for_language(&app);

        let npm = runtime::Npm::for_node(&fetch.node);
        let was_there = fetch.plan.is_complete();
        let outcome = if let Some(problem) = environment::node_problem(&fetch.node) {
            Err(problem)
        } else if was_there {
            fetch.plan.place_helper().map_err(|error| {
                let folder = fetch.plan.folder().display();

                [
                    format!("The agent's helper could not be copied beside the runtime in {folder} ({error})."),
                    format!("Nie udało się skopiować plików procesu pomocniczego do środowiska agenta w {folder} ({error})."),
                ]
            })
        } else {
            if announce {
                let [what, what_pl] = runtime::WHAT;
                let root = fetch.plan.root().display();
                let words = [
                    format!("TeamHub is downloading {what}.\n\nIt is fetched with your npm, from the registry npm is set up with, and kept in {root}. You can use the app meanwhile; agent threads can start when the window's title stops saying \"downloading\" and a notification says the runtime is ready."),
                    format!("TeamHub pobiera {what_pl}.\n\nUżywa do tego Twojego npm i rejestru, z którego npm korzysta, a środowisko trzyma w {root}. W tym czasie możesz korzystać z aplikacji; wątki agenta będzie można uruchomić, gdy z tytułu okna zniknie „pobieranie”, a powiadomienie powie, że środowisko jest gotowe."),
                ];

                app.dialog()
                    .message(say(&app, words))
                    .title(say(&app, ["TeamHub: downloading the agent runtime", "TeamHub: pobieranie środowiska agenta"]))
                    .kind(MessageDialogKind::Info)
                    .show(|_| {});
            }

            show_progress(&app, Some(""));

            let mut shown = Instant::now();
            let outcome = fetch.plan.install(&npm, &mut |line| {
                if shown.elapsed() >= Duration::from_millis(200) {
                    shown = Instant::now();
                    show_progress(&app, Some(line));
                }
            });

            show_progress(&app, None);

            outcome.map_err(|failure| {
                let runtime::Failure { reason: [reason, reason_pl], detail } = failure;
                let command = fetch.plan.command_line(&npm);
                let root = fetch.plan.root().display();
                let log = fetch.plan.log();
                let log = log.display();
                let program = this_program();

                [
                    format!("The agent runtime could not be downloaded: {reason}\n\n{detail}\n\nTeamHub ran `{command}` in a folder of its own under {root}; everything npm printed is in {log}.\nTo try from a terminal:\n    \"{program}\" {FETCH_FLAG}\n\nUntil then agent threads cannot start; the rest of the app works."),
                    format!("Nie udało się pobrać środowiska agenta: {reason_pl}\n\n{detail}\n\nTeamHub uruchomił `{command}` we własnym folderze w {root}; wszystko, co wypisał npm, jest w {log}.\nAby spróbować z terminala:\n    \"{program}\" {FETCH_FLAG}\n\nDo tego czasu nie można uruchamiać wątków agenta; reszta aplikacji działa."),
                ]
            })
        };

        // The core opened before the runtime's helper folder was placed: the Codex helper in it is
        // looked for again now, so that Codex is offered without a restart and the runner's first
        // heartbeat already announces it (TEAM-117). Before `fetching` is cleared, so that no
        // thread passes `hub`'s gate before the look ends, and a fetch started next cannot have
        // its own "fetching" cleared by this one.
        app.state::<Shell>().desktop.core().agent_runtime_settled();
        fetch.fetching.store(false, Ordering::SeqCst);

        match outcome {
            Ok(()) => {
                *fetch.failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;

                if !was_there {
                    let ready =
                        ["The agent runtime is ready. Agent threads can start.", "Środowisko agenta jest gotowe. Można uruchamiać wątki agenta."];
                    let _ = app.notification().builder().title(TITLE).body(say(&app, ready)).show();
                } else if announce && app.state::<Shell>().background.load(Ordering::SeqCst) {
                    // Asked for from the tray menu with nothing to do.
                    let folder = fetch.plan.folder().display();
                    let there = [
                        format!("The agent runtime is on this computer, in {folder}."),
                        format!("Środowisko agenta jest już na tym komputerze, w folderze {folder}."),
                    ];

                    app.dialog().message(say(&app, there)).title(TITLE).show(|_| {});
                }
            }
            Err(problem) => {
                *fetch.failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(problem.each_ref().map(|said| said.lines().next().unwrap_or_default().to_string()));

                let again = app.clone();
                let [retry, close] = say(&app, [["Retry", "Close"], ["Ponów", "Zamknij"]]);

                app.dialog()
                    .message(say(&app, problem))
                    .title(say(&app, NO_THREADS))
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom(retry.to_string(), close.to_string()))
                    .show(move |retry| {
                        if retry {
                            fetch_runtime(&again, false);
                        }
                    });
            }
        }

        app.state::<Shell>().settled.store(true, Ordering::SeqCst);
        start_background_when_due(&app);
    });
}

/// `team-hub-desktop --fetch-agent-runtime`: the same download without a window, for a
/// terminal and for the release's check of what it packaged. The exit code says how it went.
/// In English, like what npm prints there.
fn fetch_from_a_terminal(package: &tauri::PackageInfo) -> i32 {
    let plan = Paths::from_env().ok().and_then(|paths| {
        let node = config::load_settings(&paths).map(|settings| settings.node_command).unwrap_or_else(|_| "node".to_string());
        let resources = tauri::utils::platform::resource_dir(package, &tauri::Env::default()).ok();

        planned(resources, &paths).map(|plan| (plan, node))
    });
    let Some((plan, node)) = plan else {
        eprintln!("The helper's files are not among the app's installed files, or the app has no data folder.");

        return 2;
    };

    if let Some([problem, _]) = environment::node_problem(&node) {
        eprintln!("{problem}");

        return 1;
    }

    if plan.is_complete() {
        return match plan.place_helper() {
            Ok(()) => {
                println!("The agent runtime is on this computer already: {}", plan.folder().display());

                0
            }
            Err(error) => {
                eprintln!("The agent's helper could not be copied beside the runtime in {} ({error}).", plan.folder().display());

                1
            }
        };
    }

    let npm = runtime::Npm::for_node(&node);

    println!("Downloading {} into {}", runtime::WHAT[0], plan.root().display());
    println!("$ {}", plan.command_line(&npm));

    match plan.install(&npm, &mut |line| println!("{line}")) {
        Ok(()) => {
            println!("The agent runtime is ready: {}", plan.folder().display());

            0
        }
        Err(failure) => {
            eprintln!("The agent runtime could not be downloaded: {}\nEverything npm printed is in {}.", failure.reason[0], plan.log().display());

            1
        }
    }
}

/// Says so in a dialog when the Node of the settings is missing or cannot run the helper,
/// instead of leaving it to the first thread to fail. Asked on a thread of its own, so the
/// window does not wait for Node to answer.
fn warn_about_node(app: AppHandle, node: String) {
    std::thread::spawn(move || {
        if let Some(problem) = environment::node_problem(&node) {
            wait_for_language(&app);
            app.dialog().message(say(&app, problem)).title(say(&app, NO_THREADS)).kind(MessageDialogKind::Warning).show(|_| {});
        }
    });
}

fn main() {
    // Before anything else runs: it changes this process's environment.
    environment::adopt_shell_path();

    let context = tauri::generate_context!();

    if std::env::args().any(|argument| argument == FETCH_FLAG) {
        std::process::exit(fetch_from_a_terminal(context.package_info()));
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let paths = Paths::from_env()?;

            paths.create()?;

            // Where the agent bridge of a debug build says how to reach it.
            #[cfg(all(debug_assertions, feature = "agent-bridge"))]
            let state = paths.state.clone();
            let node = config::load_settings(&paths)?.node_command;
            let replaced = helper_is_replaced();
            let plan = if replaced || source_tree_has_the_runtime() { None } else { planned(app.path().resource_dir().ok(), &paths) };
            // The core starts tasks when it opens, so it opens inside the runtime.
            let mut options = OpenOptions::new(paths, Arc::new(OsKeychain));

            // An installed app runs the launcher it carries, which runs the helper from the
            // runtime fetched into the data folder, or tells the thread why it cannot. Both
            // paths are known now, whether or not the runtime is there yet. Nothing is
            // written into the app's own folder: on macOS that is the signed bundle,
            // elsewhere it is often not the person's to write to. Without a plan the core
            // decides: `TEAM_HUB_SIDECAR` (or `TEAM_HUB_SIDECAR_CLAUDE_CODE`), or the source tree it was built from.
            if let Some(plan) = &plan {
                options.helper =
                    Some((node.clone(), vec![plan.launcher().to_string_lossy().into_owned(), plan.script().to_string_lossy().into_owned()]));
                options.fetches_agent_runtime = true;
            }

            let desktop = tauri::async_runtime::block_on(async { Desktop::open(options) })?;
            let fetch = plan.map(|plan| Arc::new(Fetch { plan, node: node.clone(), fetching: AtomicBool::new(false), failure: Mutex::new(None) }));
            let fetches = fetch.is_some();

            forward_events(app.handle().clone(), &desktop);
            app.manage(Shell {
                desktop: desktop.clone(),
                fetch,
                connected: AtomicBool::new(false),
                settled: AtomicBool::new(!fetches),
                background: AtomicBool::new(false),
            });
            app.manage(stage::Stage::default());
            app.manage(update::Updates::default());
            stage::open_window(app.handle(), TITLE)?;
            #[cfg(all(debug_assertions, feature = "agent-bridge"))]
            agent_bridge::start(app.handle(), &state);
            tray(app.handle(), fetches)?;
            update::look_at_start(app.handle());

            let connecting = app.handle().clone();

            tauri::async_runtime::spawn(async move {
                let _ = desktop.run(|core| Ok(core.reconnect())).await;

                connecting.state::<Shell>().connected.store(true, Ordering::SeqCst);
                start_background_when_due(&connecting);
            });

            if fetches {
                fetch_runtime(app.handle(), true);
            } else if !replaced {
                warn_about_node(app.handle().clone(), node);
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window leaves the app in the tray, where it keeps acting as a runner.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();

                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            hub,
            stage::web_show,
            stage::web_hide,
            stage::web_open,
            stage::web_location,
            stage::web_go,
            stage::web_set,
            stage::web_forget,
            stage::sign_in,
            update::update_offered,
            update::update_check,
            update::update_install
        ])
        .run(context)
        .expect("the team-hub desktop app could not start");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runtime with its dependencies and this app's helper in place, in a folder of its own.
    fn ready_fetch(label: &str) -> (Fetch, PathBuf) {
        let base = std::env::temp_dir().join(format!("team-hub-{label}-{}", std::process::id()));
        let bundled = base.join("bundled");

        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(bundled.join("src")).unwrap();
        std::fs::write(bundled.join("package.json"), "{}").unwrap();
        std::fs::write(bundled.join("package-lock.json"), "{}").unwrap();
        std::fs::write(bundled.join("src/main.ts"), "").unwrap();

        let plan = runtime::Plan::new(&bundled, &base.join("data")).unwrap();
        let sdk = plan.folder().join("node_modules/@anthropic-ai/claude-agent-sdk/package.json");

        std::fs::create_dir_all(sdk.parent().unwrap()).unwrap();
        std::fs::write(&sdk, "{}").unwrap();
        std::fs::write(plan.folder().join(".complete"), "").unwrap();
        plan.place_helper().unwrap();
        assert!(plan.is_ready());

        (Fetch { plan, node: "node".to_string(), fetching: AtomicBool::new(false), failure: Mutex::new(None) }, base)
    }

    /// TEAM-121: the agent bridge is a debug-only cargo feature. Only `npm run tauri:agent`
    /// (a `tauri dev`) names it; the default features, the Tauri configuration and the release
    /// workflows never do, so no installer carries it. (A release build that names it does not
    /// compile: see the `compile_error!` at the top of this file.)
    #[test]
    fn no_release_build_carries_the_agent_bridge() {
        const FEATURE: &str = "agent-bridge";

        let manifest = include_str!("../Cargo.toml");
        let default = manifest.lines().find(|line| line.trim_start().starts_with("default =")).expect("Cargo.toml lists default features");

        assert!(!default.contains(FEATURE), "{default}");
        assert!(manifest.contains(&format!("{FEATURE} = [")), "the feature is declared, so the dev script can name it");

        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();

        assert!(!config["build"].to_string().contains(FEATURE), "tauri.conf.json's build names no feature: {}", config["build"]);

        for (name, workflow) in [
            ("desktop-release.yml", include_str!("../../../../.github/workflows/desktop-release.yml")),
            ("desktop-release-draft.yml", include_str!("../../../../.github/workflows/desktop-release-draft.yml")),
        ] {
            assert!(!workflow.contains(FEATURE), "{name} must not build the agent bridge");
        }

        let package: Value = serde_json::from_str(include_str!("../../package.json")).unwrap();
        let naming: Vec<(&String, &str)> =
            package["scripts"].as_object().unwrap().iter().filter_map(|(name, script)| Some((name, script.as_str()?))).filter(|(_, script)| script.split(|c: char| c.is_whitespace() || c == ',' || c == '=').any(|word| word == FEATURE)).collect();

        assert!(!naming.is_empty(), "a script starts the app with the bridge");

        for (name, script) in naming {
            assert!(script.starts_with("tauri dev ") && !script.contains("--release"), "the script {name} builds the bridge into something that is not a debug run: {script}");
        }

        // The module is compiled only into debug builds, and a release that names the feature stops.
        let source = include_str!("main.rs");

        assert!(source.contains("#[cfg(all(feature = \"agent-bridge\", not(debug_assertions)))]\ncompile_error!("), "the release guard is in place");
        assert!(source.contains("#[cfg(all(debug_assertions, feature = \"agent-bridge\"))]\nmod agent_bridge;"), "the module is debug-only");
    }

    /// TEAM-117: until a fetch has ended, the core may still be looking for the Codex helper the
    /// placed runtime brings, so a thread is not let through even though the runtime is ready.
    #[test]
    fn a_ready_runtime_lets_threads_start_only_once_its_fetch_has_ended() {
        let (fetch, base) = ready_fetch("in-the-way");

        fetch.fetching.store(true, Ordering::SeqCst);

        let [reason, _] = fetch.in_the_way().expect("a fetch that has not ended is in the way");

        assert!(reason.contains("getting the agent runtime ready"), "{reason}");

        fetch.fetching.store(false, Ordering::SeqCst);

        assert_eq!(fetch.in_the_way(), None);

        let _ = std::fs::remove_dir_all(base);
    }

    /// TEAM-123: the tray menu and the native dialogs are in the language the interface said.
    #[test]
    fn the_shell_speaks_the_language_of_the_interface() {
        let words = ["Close", "Zamknij"];

        assert_eq!(in_language(Some("pl"), words), "Zamknij");
        assert_eq!(in_language(Some("en"), words), "Close");
        assert_eq!(in_language(None, words), "Close", "nothing was said yet");
        assert_eq!(in_language(Some("de"), words), "Close", "a language the shell has no words in");
    }
}
