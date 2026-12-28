use std::path::{Path, PathBuf};

use hub_app::config::{self, FreeSpace};
use hub_app::services::{backups, invitations};
use hub_app::{App, Config};
use hub_server::{build_router, modules};

/// The system's allocator, telling the child that compares files when an allocation failed under its
/// memory limit (`compare_process::WatchedAllocator`).
#[cfg(feature = "e2e")]
#[global_allocator]
static ALLOCATOR: hub_mod_e2e::compare_process::WatchedAllocator = hub_mod_e2e::compare_process::WatchedAllocator;

/// The version of the server (docs/server-releases.md), as `/api/bootstrap` says it too.
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    // The child process the server compares a scenario's downloaded file in (`compare_process`), started
    // by the server with a command nobody else needs. First of all: its stdout carries only its answer,
    // so no log is set up, and it starts no thread.
    #[cfg(feature = "e2e")]
    if std::env::args_os().nth(1).is_some_and(|command| command == hub_mod_e2e::compare_process::SUBCOMMAND) {
        std::process::exit(hub_mod_e2e::compare_process::serve());
    }

    tracing_subscriber::fmt().with_target(false).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None => start(),
        Some("reset-password") => reset_password(args.get(1).map(String::as_str)),
        Some("backup") => backup(&args[1..]),
        Some("--version") => {
            println!("team-hub {VERSION}");
            Ok(())
        }
        Some(other) => {
            Err(format!("no command `{other}`; run it without one, `team-hub reset-password <e-mail>`, `team-hub backup [folder]` or `team-hub --version`").into())
        }
    };

    if let Err(error) = result {
        eprintln!("team-hub: {error}");
        std::process::exit(1);
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    config.outbound.log_proxy();

    // Parallel computations and reads. Request work runs on Tokio's blocking threads, which may
    // wait for the writing connection; the workers of this pool never do.
    rayon::ThreadPoolBuilder::new()
        .thread_name(|index| format!("hub-worker-{index}"))
        .num_threads(std::thread::available_parallelism().map(|count| count.get().max(4)).unwrap_or(4))
        .build_global()?;

    let app = App::new(config.clone(), modules())?;
    app.start_modules();
    app.start_schedule();
    app.start_mail();
    app.start_retention();
    app.start_exports();

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;

    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind((config.bind.as_str(), config.port)).await?;
        tracing::info!("team-hub {VERSION} listening on http://{}", listener.local_addr()?);

        let (stopping, stopped) = tokio::sync::oneshot::channel();

        // The other end of each connection, for limits that count per caller (`ClientIp`).
        axum::serve(listener, build_router(app.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>())
            .with_graceful_shutdown(stop_signal(app, stopping))
            .await?;
        // Every request is answered: the process waits for the modules' background work, such
        // as an agent run, which ends within `MODULES_DRAIN` of the signal.
        if let Ok(modules) = stopped.await {
            let _ = modules.await;
        }

        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

/// Prints a link that sets a new password for the account with this address, for whoever runs
/// the server: the way back in when the instance cannot send mail, or nobody can sign in.
/// Administrators in the app only ever send such a link to the person's own mailbox.
fn reset_password(email: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let email = email.filter(|email| !email.trim().is_empty()).ok_or("usage: team-hub reset-password <e-mail>")?;
    let app = App::new(Config::from_env()?, modules())?;
    let link = invitations::password_link_for_operator(&app, email)?;

    println!("{link}");
    eprintln!("Works for 7 days, once. Setting the password signs the person out everywhere and revokes their API tokens.");

    Ok(())
}

/// Copies the database, whether the server runs or not, to `folder` or to `backups/` in the data
/// directory, and prints where the copy is; then, apart from it, what else a whole backup of this
/// instance has. Unlike a start it makes no secret key and migrates nothing.
fn backup(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let folder = match arguments {
        [] => None,
        [folder] if !folder.is_empty() && !folder.starts_with('-') => Some(std::path::absolute(folder)?),
        _ => return Err("usage: team-hub backup [folder]".into()),
    };
    let data_dir = std::path::absolute(config::data_dir())?;
    let copy = backups::by_hand(&data_dir, folder.as_deref(), config::disk_reserve(), &FreeSpace::of_disk(), chrono::Utc::now())?;

    println!("{}", copy.display());
    eprintln!("That is the database alone. It stays until you delete it, with everything the database holds now.");
    eprintln!("A whole backup also has these, copied after the database, so that every file it names is there:");

    for (folder, what) in file_folders(&data_dir).into_iter().filter(|(folder, _)| folder.is_dir()) {
        eprintln!("  {} ({what})", folder.display());
    }

    // The copy names the recordings on storage nodes, and does not have them.
    #[cfg(feature = "e2e")]
    for node in hub_mod_e2e::storage_nodes::places(&backups::open(&copy)?) {
        eprintln!("  {node} (recordings of test runs, on a storage node)");
    }

    let key = config::secret_key_file(&data_dir).map_or_else(|| format!("the value of {}", config::SECRET_KEY_VAR), |file| file.display().to_string());
    eprintln!("  {key} (the instance key: without it the stored keys and tokens cannot be read)");

    Ok(())
}

/// Where the server that keeps its data in `data_dir` has files of its own beside the database.
fn file_folders(data_dir: &Path) -> Vec<(PathBuf, &'static str)> {
    vec![
        (config::attachments_in(data_dir), "the files attached to issues"),
        #[cfg(feature = "e2e")]
        (data_dir.join(hub_mod_e2e::artifacts::FOLDER), "the files of test runs"),
        #[cfg(feature = "e2e")]
        (data_dir.join(hub_mod_e2e::test_files::FOLDER), "the test files of projects"),
    ]
}

/// How long requests in flight get to finish once the process is asked to stop. The live
/// streams of open pages never end by themselves, so without a limit it would never exit.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

/// How long the modules' background work gets to end what it is doing: less than `DRAIN`, so
/// that what is still going is logged before the process exits.
const MODULES_DRAIN: std::time::Duration = DRAIN.saturating_sub(std::time::Duration::from_secs(1));

/// Resolves when the process is asked to stop: Ctrl-C, or the SIGTERM a container gets when
/// it is replaced. Requests in flight are then finished, within `DRAIN`, before the server exits;
/// the modules' background work takes nothing new from then on and gets `MODULES_DRAIN` to end
/// what it is doing. That work is handed to `stopped`, for the server to wait on.
async fn stop_signal(app: App, stopped: tokio::sync::oneshot::Sender<tokio::task::JoinHandle<()>>) {
    asked_to_stop().await;
    tracing::info!("stopping");

    let _ = stopped.send(tokio::task::spawn_blocking(move || app.stop_modules(MODULES_DRAIN)));

    tokio::spawn(async {
        tokio::time::sleep(DRAIN).await;
        std::process::exit(0);
    });
}

async fn asked_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }

            return;
        }
    }

    let _ = tokio::signal::ctrl_c().await;
}
