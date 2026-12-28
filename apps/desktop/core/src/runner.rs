//! The loops a runner runs for as long as its process does: `hub runner` beside a person,
//! and the headless runner of docs/cloud-runner.md. Both drive the same rounds of the core
//! (`Core::tick`); what differs is who decides what leaves the machine, and that lives there.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

use crate::api::SignedRunner;
use crate::app::{Desktop, OpenOptions};
use crate::claude_code;
use crate::error::CoreResult;
use crate::headless::RunnerEnv;
use crate::jobs::{JobOptions, JobRunner};
use crate::model::{AppEvent, EventKind, SandboxState, ThreadEvent};

const UNCONFIGURED_EVERY: Duration = Duration::from_secs(60);
const STATUS_EVERY: Duration = Duration::from_secs(30);
/// How long a job gets to tell the server it was stopped, inside the ten seconds a platform
/// gives a process that it asked to end.
const JOBS_STOP_WITHIN: Duration = Duration::from_secs(4);
/// How long the download of Claude Code gets to clear away what it has.
const NPM_STOPS_WITHIN: Duration = Duration::from_secs(1);

/// One line of the runner's own log: standard output, with the time, for a platform's log view.
pub fn say(text: &str) {
    println!("[{}] {text}", crate::store::now());
}

/// A thread's event as one line of text.
pub fn line_of(event: &ThreadEvent) -> String {
    let mark = match event.kind {
        EventKind::Message => "agent ",
        EventKind::Tool => "tool  ",
        EventKind::Status => "      ",
        EventKind::Question => "ASKS  ",
        EventKind::Answer => "you   ",
        EventKind::Error => "ERROR ",
    };

    format!("{mark}{}", event.text.replace('\n', "\n      "))
}

/// Resolves when the process is asked to end: Ctrl-C, or the SIGTERM a container platform sends
/// before it replaces the process. It listens from the call on, not from the first poll, so call it
/// once and keep the future: one made anew for each round misses what comes between two rounds.
pub fn asked_to_stop() -> impl Future<Output = ()> {
    #[cfg(unix)]
    let signals = {
        use tokio::signal::unix::{signal, SignalKind};

        (signal(SignalKind::interrupt()), signal(SignalKind::terminate()))
    };
    #[cfg(windows)]
    let interrupt = tokio::signal::windows::ctrl_c();

    async move {
        #[cfg(unix)]
        if let (Ok(mut interrupt), Ok(mut terminate)) = signals {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }

            return;
        }

        #[cfg(windows)]
        if let Ok(mut interrupt) = interrupt {
            interrupt.recv().await;

            return;
        }

        let _ = tokio::signal::ctrl_c().await;
    }
}

/// `hub runner`: claims and carries out delegated runs beside a person, printing what the
/// threads say, until interrupted (or, with `once`, until nothing is left to do).
pub async fn attended(desktop: &Desktop, once: bool) -> CoreResult<()> {
    let mut events = desktop.subscribe();
    let mut idle_rounds = 0;
    let stop = asked_to_stop();

    tokio::pin!(stop);

    println!("Runner {} is looking for runs. Ctrl-C to stop.", desktop.core().settings().runner_name);

    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(AppEvent::ThreadEvent { thread_id, event }) => println!("#{thread_id} {}", line_of(&event)),
                Ok(AppEvent::Notify { title, .. }) => println!("* {title}"),
                _ => {}
            },
            () = tokio::time::sleep(Duration::from_millis(500)) => {
                desktop.tick(true).await?;

                let busy = desktop.run(|core| Ok(core.threads()?.iter().any(|thread| thread.state.is_active()))).await?;

                idle_rounds = if busy { 0 } else { idle_rounds + 1 };

                if once && idle_rounds >= 3 {
                    break;
                }
            }
            () = &mut stop => {
                println!("Stopping…");
                desktop.shutdown().await;

                break;
            }
        }
    }

    Ok(())
}

/// A runner that lacks its address or its token, or whose settings contradict each other, stays
/// up and says so, instead of ending and being started again in a loop by whatever runs it.
async fn wait_unconfigured(env: &RunnerEnv) {
    let line = match &env.contradiction {
        Some(contradiction) => format!("Not started: {contradiction}."),
        None => format!(
            "Not configured: set {}. The runner does nothing until then (docs/cloud-runner.md lists every variable).",
            env.missing().join(" and ")
        ),
    };
    let stop = asked_to_stop();

    tokio::pin!(stop);

    loop {
        say(&line);

        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(UNCONFIGURED_EVERY) => {}
        }
    }
}

/// What a runner with a credential of its own is there for, for its log.
fn signed_in_line(url: &str, runner: &SignedRunner, test_jobs: bool) -> String {
    let work = match (test_jobs, runner.agent_runs) {
        (true, true) => "It takes test jobs and agent runs.",
        (false, true) => "It takes agent runs.",
        (true, false) => "It takes test jobs alone: for agent runs the instance's administrator changes the credential on the Runners page.",
        (false, false) => {
            "It takes nothing: the credential is for test jobs alone, and RUNNER_TEST_JOBS=0 leaves those out. Remove RUNNER_TEST_JOBS, or have the instance's administrator let the credential take agent runs (Runners page)."
        }
    };

    format!("Connected to {url} as runner {} of {}. {work}", runner.id, runner.organization.name)
}

fn status_line(desktop: &Desktop, test_jobs: bool) -> String {
    let status = desktop.core().status();
    let url = status.server_url.unwrap_or_default();

    match (&status.user, status.online, status.error.or(status.runner.error), desktop.core().signed_runner()) {
        (_, _, Some(error), _) => format!("Server: {error}"),
        (_, true, None, Some(runner)) => signed_in_line(&url, &runner, test_jobs),
        (Some(user), true, None, None) => format!("Connected to {url} as {}.", user.name),
        (_, _, None, _) => format!("{url} cannot be reached; trying again."),
    }
}

/// What shell agent threads get, for the log. `sandbox`: whether a shell can be confined here at all
/// (Codex); `claude_code`: whether Claude Code's own sandbox starts, which takes more (TEAM-228).
fn shell_line(sandbox: SandboxState, claude_code: SandboxState, allow_shell: bool) -> &'static str {
    use SandboxState::{Available, Unavailable};

    match (claude_code, sandbox, allow_shell) {
        (Available, _, _) => "Agent threads get a shell inside the operating system's sandbox.",
        (Unavailable, Available, true) => {
            "Claude Code's threads get an unconfined shell (RUNNER_ALLOW_SHELL), because Claude Code's sandbox does not start here: only for repositories and people you trust. Codex keeps its sandbox."
        }
        (Unavailable, Available, false) => {
            "Claude Code's threads work without a shell and commit through the runner: Claude Code's sandbox does not start here (docs/cloud-runner.md, Safety). Codex keeps its sandbox."
        }
        (Unavailable, Unavailable, true) => {
            "Agent threads get an unconfined shell (RUNNER_ALLOW_SHELL): only for repositories and people you trust."
        }
        (Unavailable, Unavailable, false) => "Agent threads work without a shell: there is no working sandbox here and RUNNER_ALLOW_SHELL is off.",
    }
}

/// The engines a runner announces, for its log.
fn engines_line(engines: &[String]) -> String {
    match engines {
        [] => "Engines announced: none.".to_string(),
        engines => format!("Engines announced: {}.", engines.join(", ")),
    }
}

/// The headless runner: opens the core as the environment says, keeps its rounds and the
/// live stream going, runs test jobs beside them, and ends within seconds of being asked to,
/// leaving its runs to be continued when it comes back.
pub async fn headless(env: &RunnerEnv, adjust: impl FnOnce(&mut OpenOptions, &mut JobOptions)) -> CoreResult<()> {
    env.remarks.iter().for_each(|remark| say(remark));

    let Some(mut options) = env.open_options() else {
        wait_unconfigured(env).await;

        return Ok(());
    };
    let asked = asked_to_stop();

    tokio::pin!(asked);

    let mut job_options = JobOptions::new(env.folders(), env.job_user());

    adjust(&mut options, &mut job_options);
    env.limits().iter().for_each(|limit| say(limit));

    let claude_code = claude_code::prepare(&mut options, &env.data_dir);
    let desktop = Desktop::open(options)?;

    tokio::select! {
        // Nothing has been taken up yet that would have to be ended.
        () = &mut asked => {
            say("Stopped.");

            return Ok(());
        }
        _ = desktop.run(|core| Ok(core.reconnect())) => {}
    }

    let status = desktop.core().status();
    let mut last_status = status_line(&desktop, env.test_jobs);

    match status.runner.id.as_str() {
        // It has a credential, and the server has not said which runner that is.
        "" => say(&format!("Runner \"{}\", data in {}.", status.runner.name, env.data_dir.display())),
        id => say(&format!("Runner \"{}\" ({id}), data in {}.", status.runner.name, env.data_dir.display())),
    }

    say(&last_status);
    say(shell_line(status.sandbox, status.claude_code_sandbox, env.allow_shell));

    if let Some(announcement) = desktop.core().engine_announcement() {
        say(&engines_line(&announcement.engines));
        announcement.remarks.iter().for_each(|remark| say(remark));
    }

    let (stop, stopped) = watch::channel(false);
    let claude_code = claude_code.map(|fetched| tokio::spawn(fetched.bring(Arc::clone(desktop.core()), stopped.clone())));

    // The first round at once: what was interrupted goes on without waiting for a poll.
    let stopping = tokio::select! {
        () = &mut asked => true,
        _ = desktop.tick(true) => false,
    };

    desktop.start_background();

    let jobs = (env.test_jobs && !stopping).then(|| {
        say(&job_options.user.describe());

        let runner = JobRunner::new(Arc::clone(desktop.core()), job_options);

        tokio::spawn(async move { runner.run(stopped).await })
    });
    let mut events = desktop.subscribe();

    while !stopping {
        tokio::select! {
            () = &mut asked => break,
            event = events.recv() => match event {
                Ok(AppEvent::ThreadEvent { thread_id, event }) if matches!(event.kind, EventKind::Status | EventKind::Error | EventKind::Question) => {
                    say(&format!("#{thread_id} {}", line_of(&event).trim_start()));
                    continue;
                }
                Ok(AppEvent::Notify { title, .. }) => {
                    say(&title);
                    continue;
                }
                // What a credential may do changes while the runner works: said when it happens.
                Ok(AppEvent::Connection { .. }) if env.signs_in_as_itself() => {}
                _ => continue,
            },
            () = tokio::time::sleep(STATUS_EVERY) => {}
        }

        let now = status_line(&desktop, env.test_jobs);

        if now != last_status {
            say(&now);
            last_status = now;
        }
    }

    say("Asked to stop: ending helpers and jobs. Runs stay this runner's and continue when it is back.");

    let _ = stop.send(true);

    desktop.suspend().await;

    if let Some(jobs) = jobs {
        let _ = tokio::time::timeout(JOBS_STOP_WITHIN, jobs).await;
    }

    // It ended npm when it heard the stop, while the threads and the jobs were ending.
    if let Some(claude_code) = claude_code {
        let _ = tokio::time::timeout(NPM_STOPS_WITHIN, claude_code).await;
    }

    say("Stopped.");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_says_which_threads_get_a_shell() {
        use SandboxState::{Available, Unavailable};

        assert!(shell_line(Available, Available, false).contains("inside the operating system's sandbox"));
        // A container's root without the first probe's namespaces can still have both of Claude Code's.
        assert!(shell_line(Unavailable, Available, false).contains("inside the operating system's sandbox"));

        let alone = shell_line(Available, Unavailable, false);

        assert!(alone.starts_with("Claude Code's threads work without a shell") && alone.ends_with("Codex keeps its sandbox."), "{alone}");
        assert!(shell_line(Available, Unavailable, true).starts_with("Claude Code's threads get an unconfined shell (RUNNER_ALLOW_SHELL)"));
        assert!(shell_line(Unavailable, Unavailable, true).starts_with("Agent threads get an unconfined shell"));
        assert!(shell_line(Unavailable, Unavailable, false).starts_with("Agent threads work without a shell"));
    }
}
