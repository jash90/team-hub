//! A module's background work begins once in the life of the process: with the application, or when the
//! module is switched on after that (TEAM-219).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use hub_app::config::Config;
use hub_app::{Actor, App, Module, ModuleMeta};

struct Working {
    id: &'static str,
    enabled: bool,
    starts: Arc<AtomicUsize>,
}

impl Module for Working {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: self.id, name: "Working", description: "", version: "1", depends_on: &[], default_enabled: self.enabled }
    }

    fn start(&self, _app: &App) {
        self.starts.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn background_work_begins_once_with_the_application_or_when_the_module_is_switched_on() {
    let directory = std::env::temp_dir().join(format!("team-hub-module-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let (on, off) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let modules: Vec<Arc<dyn Module>> = vec![
        Arc::new(Working { id: "on", enabled: true, starts: on.clone() }),
        Arc::new(Working { id: "off", enabled: false, starts: off.clone() }),
    ];
    let app = App::new(Config::for_tests(directory.clone()), modules).unwrap();
    let starts = || (on.load(Ordering::SeqCst), off.load(Ordering::SeqCst));
    let switch = |id: &str, enabled: bool| app.set_module_enabled(&Actor::system("test"), id, enabled).unwrap();

    // Before the application is up a switch begins nothing.
    switch("off", true);
    switch("off", false);
    assert_eq!(starts(), (0, 0));

    app.start_modules();
    assert_eq!(starts(), (1, 0), "what is off does not begin");

    switch("off", true);
    assert_eq!(starts(), (1, 1), "it begins once it is switched on, without a restart");

    for id in ["on", "off"] {
        switch(id, false);
        switch(id, true);
    }
    assert_eq!(starts(), (1, 1), "the work of either is still there, and does not begin twice");

    drop(app);
    let _ = std::fs::remove_dir_all(&directory);
}
