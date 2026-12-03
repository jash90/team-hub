//! Whoever holds the writing connection can use the Rayon pool, however many requests wait.
//!
//! Requests used to run on the Rayon pool and wait there for the writing connection. When its
//! holder handed work to the pool (drift, issue keys), every worker could be such a request: then
//! neither went on, and the server stopped answering (2026-12-01).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use hub_app::{App, Config};
use rayon::prelude::*;

const ENOUGH: Duration = Duration::from_secs(20);

fn test_app(name: &str) -> App {
    let directory = std::env::temp_dir().join(format!("team-hub-write-lock-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);

    App::new(Config::for_tests(directory), Vec::new()).expect("the test application starts")
}

#[test]
fn parallel_work_inside_a_write_finishes_while_requests_wait_for_the_lock() {
    let app = test_app("parallel");
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    let handle = runtime.handle().clone();
    // More requests than the pool has workers, so that all of them could be taken.
    let requests = rayon::current_num_threads() * 2;
    let (done, finished) = mpsc::channel();

    // A thread of its own, as the GitHub poller is.
    std::thread::spawn(move || {
        let outcome = app.db.write(|_| {
            let waiting = Arc::new(AtomicUsize::new(0));

            for _ in 0..requests {
                let app = app.clone();
                let waiting = waiting.clone();

                handle.spawn(async move {
                    app.run(move |app| {
                        waiting.fetch_add(1, Ordering::SeqCst);
                        app.db.write(|_| Ok(()))
                    })
                    .await
                });
            }

            while waiting.load(Ordering::SeqCst) < requests {
                std::thread::yield_now();
            }

            // Every request is now waiting for the lock this thread holds.
            std::thread::sleep(Duration::from_millis(100));

            Ok((0..10_000_u64).into_par_iter().sum::<u64>())
        });

        let _ = done.send(outcome.map_err(|error| error.message));
    });

    let outcome = finished.recv_timeout(ENOUGH).expect("the parallel work finished while requests waited for the lock");

    assert_eq!(outcome, Ok(49_995_000));
}

#[cfg(debug_assertions)]
#[test]
fn the_writing_connection_is_refused_on_a_rayon_worker() {
    let app = test_app("refused");
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a pool");

    let taken = pool.install(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.db.write(|_| Ok(())))));

    assert!(taken.is_err(), "a Rayon worker was let wait for the writing connection");
}
