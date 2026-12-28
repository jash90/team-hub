//! The thread that carries out the rules, one for each application: it wakes when something
//! happened that a rule can wait for, and once a minute for what nobody woke it for.

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hub_app::App;

use crate::engine;

const EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    /// Something happened since the worker last looked.
    due: bool,
    stopping: bool,
    ended: bool,
}

struct Worker {
    app: App,
    state: Mutex<State>,
    changed: Condvar,
}

impl Worker {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        // First what the server left when it last stopped.
        loop {
            let stopping = || self.state().stopping;

            match std::panic::catch_unwind(AssertUnwindSafe(|| engine::run_until(&self.app, &stopping))) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!("automation: {}", error.for_log()),
                Err(_) => tracing::error!("automation: the rules panicked"),
            }

            let (mut state, _) =
                self.changed.wait_timeout_while(self.state(), EVERY, |state| !state.due && !state.stopping).unwrap_or_else(PoisonError::into_inner);

            if state.stopping {
                state.ended = true;
                self.changed.notify_all();

                return;
            }

            state.due = false;
        }
    }
}

/// The workers `start` began, found again by `wake` and `stop`.
static STARTED: Mutex<Vec<Arc<Worker>>> = Mutex::new(Vec::new());

fn started() -> MutexGuard<'static, Vec<Arc<Worker>>> {
    STARTED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the application's worker, unless it has one.
pub fn start(app: &App) {
    let mut workers = started();

    if workers.iter().any(|worker| worker.app.same(app)) {
        return;
    }

    let worker = Arc::new(Worker { app: app.clone(), state: Mutex::default(), changed: Condvar::new() });
    let thread = worker.clone();

    match std::thread::Builder::new().name("automation".to_string()).spawn(move || thread.work()) {
        Ok(_) => workers.push(worker),
        Err(error) => tracing::error!("could not start the automation worker: {error}"),
    }
}

/// Has the application's worker, when it runs, look at what is due now.
pub fn wake(app: &App) {
    for worker in started().iter().filter(|worker| worker.app.same(app)) {
        worker.state().due = true;
        worker.changed.notify_all();
    }
}

/// The process is asked to stop: the application's worker finishes the issue it is at, and this
/// waits for that at most `within`. False when it was still at it then.
pub fn stop(app: &App, within: Duration) -> bool {
    let Some(worker) = started().iter().find(|worker| worker.app.same(app)).cloned() else { return true };
    let mut state = worker.state();
    state.stopping = true;
    worker.changed.notify_all();

    let (state, _) = worker.changed.wait_timeout_while(state, within, |state| !state.ended).unwrap_or_else(PoisonError::into_inner);
    let ended = state.ended;
    drop(state);

    if ended {
        started().retain(|other| !Arc::ptr_eq(other, &worker));
    }

    ended
}
