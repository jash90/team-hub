//! Issues of a project whose keys another system gives out.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hub_app::app::Event;
use hub_app::config::Config;
use hub_app::db::query_all;
use hub_app::services::projects::{self, NewProject};
use hub_app::services::{issues, users};
use hub_app::{Actor, ApiError, ApiResult, App, AuthUser, IssueDraft, IssueTicket, KeySource, Module, ModuleChange, ModuleMeta, Tx};
use hub_core::{Id, IssuePatch, NewIssue, Role};
use rusqlite::Connection;
use serde_json::{json, Value};

#[derive(Default)]
struct Remote {
    next: AtomicI64,
    refuses: Mutex<Option<String>>,
    /// Runs once the issues exist there, before they are created here.
    meanwhile: Mutex<Option<Box<dyn FnOnce(&App) + Send>>>,
    created: Mutex<Vec<Value>>,
    settled: Mutex<Vec<(Id, i64)>>,
    abandoned: Mutex<Vec<i64>>,
    heard: Mutex<Vec<String>>,
    /// Keys of the projects the other system goes on numbering while their issues are only read
    /// from there (TEAM-85).
    read_only: Mutex<Vec<String>>,
}

struct Fake(Arc<Remote>);

impl Module for Fake {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta { id: "fake", name: "Fake", description: "", version: "1", depends_on: &[], default_enabled: true }
    }

    fn key_source(&self) -> Option<&dyn KeySource> {
        Some(self)
    }

    fn on_event(&self, _app: &App, event: &Event) {
        self.0.heard.lock().unwrap().push(event.kind.clone());
    }

    fn migrations(&self) -> &'static [&'static str] {
        &["CREATE TABLE fake_note (issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE, note TEXT NOT NULL);"]
    }

    fn write_issue(&self, tx: &Tx, _project_id: Id, issue_id: Id, value: &Value) -> ApiResult<Vec<ModuleChange>> {
        let note = value.as_str().ok_or_else(|| ApiError::bad_request("not a note"))?;
        tx.execute("INSERT INTO fake_note (issue_id, note) VALUES (?1, ?2)", (issue_id, note))?;

        Ok(vec![ModuleChange { name: "note".into(), old: None, new: Some(note.into()) }])
    }
}

impl KeySource for Fake {
    fn gives_keys(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        Ok(connection.query_row("SELECT key FROM project WHERE id = ?1", [project_id], |row| row.get::<_, String>(0))? == "WEB")
    }

    fn numbers_elsewhere(&self, connection: &Connection, project_id: Id) -> ApiResult<bool> {
        let key: String = connection.query_row("SELECT key FROM project WHERE id = ?1", [project_id], |row| row.get(0))?;

        Ok(self.0.read_only.lock().unwrap().contains(&key))
    }

    fn draft(&self, connection: &Connection, issue_id: Id) -> ApiResult<Value> {
        Ok(json!({ "summary": connection.query_row("SELECT summary FROM issue WHERE id = ?1", [issue_id], |row| row.get::<_, String>(0))? }))
    }

    fn create(&self, app: &App, _actor: &Actor, drafts: &[IssueDraft]) -> ApiResult<Vec<IssueTicket>> {
        if let Some(reason) = self.0.refuses.lock().unwrap().as_ref() {
            return Err(ApiError::upstream(reason.clone()));
        }

        // Nothing is locked while the other system is asked.
        app.write(Actor::system("meanwhile"), |_| Ok(()))?;

        if let Some(meanwhile) = self.0.meanwhile.lock().unwrap().take() {
            meanwhile(app);
        }

        self.0.created.lock().unwrap().extend(drafts.iter().map(|draft| draft.body.clone()));

        Ok(drafts.iter().map(|_| IssueTicket { number: 100 + self.0.next.fetch_add(1, Ordering::SeqCst), data: Value::Null }).collect())
    }

    fn settle(&self, _tx: &Tx, issue_id: Id, ticket: &IssueTicket) -> ApiResult<()> {
        self.0.settled.lock().unwrap().push((issue_id, ticket.number));

        Ok(())
    }

    fn abandon(&self, _app: &App, tickets: &[IssueTicket], error: ApiError) -> ApiError {
        self.0.abandoned.lock().unwrap().extend(tickets.iter().map(|ticket| ticket.number));

        error
    }
}

struct Hub {
    app: App,
    remote: Arc<Remote>,
    user: Id,
}

fn hub() -> Hub {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let dir = std::env::temp_dir().join(format!("team-hub-keys-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let remote = Arc::new(Remote::default());
    let app = App::new(Config::for_tests(dir), vec![Arc::new(Fake(remote.clone()))]).unwrap();
    let user = app
        .write(Actor::default(), |tx| {
            let user = users::create_user(
                tx,
                hub_app::services::orgs::FIRST_ORG,
                hub_app::services::orgs::OrgRole::Owner,
                &users::NewUser {
                    name: "Anna".into(),
                    email: "anna@example.com".into(),
                    password: Some("a long password".into()),
                    role: Some(Role::Admin),
                },
            )?;

            for key in ["WEB", "OPS"] {
                let admin = AuthUser {
                    id: user.id,
                    name: user.name.clone(),
                    email: user.email.clone(),
                    role: Role::Admin,
                    org: hub_app::services::orgs::FIRST_ORG,
                    org_role: hub_app::services::orgs::OrgRole::Owner,
                    via_token: false,
                    confined: false,
                    runner: None,
                    through: Vec::new(),
                };
                let new =
                    NewProject { key: key.into(), name: key.into(), description: String::new(), board_mode: None, is_private: false, lead_id: None, template: None, language: None };

                projects::create_project(tx, &admin, &new)?;
            }

            Ok(user.id)
        })
        .unwrap();
    remote.heard.lock().unwrap().clear();

    Hub { app, remote, user }
}

fn new(project: &str, summary: &str) -> NewIssue {
    NewIssue { project_key: project.into(), fields: IssuePatch { summary: Some(summary.into()), ..Default::default() } }
}

impl Hub {
    fn keys(&self) -> Vec<String> {
        self.app.read(|connection| query_all(connection, "SELECT key FROM issue ORDER BY id", [], |row| row.get(0))).unwrap()
    }

    fn created(&self) -> usize {
        self.remote.created.lock().unwrap().len()
    }

    fn actor(&self) -> Actor {
        Actor::user(self.user)
    }
}

#[test]
fn an_issue_gets_the_number_the_other_system_gave_it() {
    let hub = hub();
    let ids = hub
        .app
        .write_creating(hub.actor(), |tx| {
            Ok(vec![
                issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "One"))?,
                issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "Two"))?,
            ])
        })
        .unwrap();

    assert_eq!(hub.keys(), ["WEB-100", "WEB-101"]);
    assert_eq!(*hub.remote.settled.lock().unwrap(), [(ids[0], 100), (ids[1], 101)]);
    assert_eq!(*hub.remote.created.lock().unwrap(), [json!({ "summary": "One" }), json!({ "summary": "Two" })]);
    // What the rehearsal announced is not heard.
    assert_eq!(hub.remote.heard.lock().unwrap().iter().filter(|kind| *kind == "issue.created").count(), 2);
    assert!(hub.remote.abandoned.lock().unwrap().is_empty());
}

#[test]
fn in_another_project_the_work_runs_once_and_nobody_is_asked() {
    let hub = hub();
    let runs = AtomicUsize::new(0);

    hub.app
        .write_creating(hub.actor(), |tx| {
            runs.fetch_add(1, Ordering::SeqCst);

            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("OPS", "One"))
        })
        .unwrap();

    assert_eq!((hub.keys(), hub.created()), (vec!["OPS-1".to_string()], 0));
}

#[test]
fn without_a_ticket_an_issue_is_refused() {
    let hub = hub();
    let error = hub.app.write(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "One"))).unwrap_err();

    assert_eq!((error.code, hub.keys().len(), hub.created()), ("conflict", 0, 0));
}

#[test]
fn work_that_is_refused_here_is_never_asked_of_the_other_system() {
    let hub = hub();

    assert!(hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "  "))).is_err());
    assert_eq!((hub.keys().len(), hub.created()), (0, 0));
}

#[test]
fn what_a_module_keeps_on_an_issue_is_written_once_and_refused_before_the_other_system_is_asked() {
    let hub = hub();
    let with_note = |note: Value| {
        let mut new = new("WEB", "One");
        new.fields.ext = Some([("fake".to_string(), note)].into());

        hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new))
    };

    assert_eq!(with_note(json!(7)).unwrap_err().message, "not a note");
    assert_eq!((hub.keys().len(), hub.created()), (0, 0));

    let id = with_note(json!("mine")).unwrap();
    let notes: Vec<(Id, String)> = hub
        .app
        .read(|connection| query_all(connection, "SELECT issue_id, note FROM fake_note", [], |row| Ok((row.get(0)?, row.get(1)?))))
        .unwrap();
    assert_eq!((hub.keys(), hub.created()), (vec!["WEB-100".to_string()], 1));
    assert_eq!(notes, [(id, "mine".to_string())], "the rehearsal left nothing");
}

#[test]
fn nothing_is_created_here_when_the_other_system_does_not_answer() {
    let hub = hub();
    *hub.remote.refuses.lock().unwrap() = Some("out of order".into());
    let error =
        hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "One"))).unwrap_err();

    assert_eq!((error.message.as_str(), hub.keys().len()), ("out of order", 0));
    assert!(hub.remote.abandoned.lock().unwrap().is_empty());
}

#[test]
fn what_changed_meanwhile_gives_the_tickets_back() {
    for times in [0usize, 1, 3] {
        let hub = hub();
        let run = AtomicUsize::new(0);
        // Two issues in the rehearsal, another number of them in the second run.
        let error = hub
            .app
            .write_creating(hub.actor(), |tx| {
                let count = if run.fetch_add(1, Ordering::SeqCst) == 0 { 2 } else { times };

                for index in 0..count {
                    issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", &format!("Issue {index}")))?;
                }

                Ok(())
            })
            .unwrap_err();

        assert_eq!((error.code, hub.keys().len()), ("conflict", 0), "{times}");
        assert_eq!(*hub.remote.abandoned.lock().unwrap(), [100, 101], "{times}");
    }
}

#[test]
fn an_issue_that_became_another_meanwhile_gives_its_ticket_back() {
    let hub = hub();
    let project = |summary: &'static str| {
        move |app: &App| {
            app.write(Actor::default(), |tx| Ok(tx.execute("UPDATE project SET name = ?1 WHERE key = 'WEB'", [summary])?)).unwrap();
        }
    };
    *hub.remote.meanwhile.lock().unwrap() = Some(Box::new(project("Renamed")));
    let error = hub
        .app
        .write_creating(hub.actor(), |tx| {
            let name: String = tx.query_row("SELECT name FROM project WHERE key = 'WEB'", [], |row| row.get(0))?;

            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", &format!("About {name}")))
        })
        .unwrap_err();

    assert_eq!((error.code, hub.keys().len()), ("conflict", 0));
    assert_eq!(*hub.remote.abandoned.lock().unwrap(), [100]);
}

#[test]
fn a_number_taken_here_gives_the_ticket_back() {
    let hub = hub();
    hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "One"))).unwrap();
    hub.remote.next.store(0, Ordering::SeqCst);

    assert!(hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "Two"))).is_err());
    assert_eq!((hub.keys(), hub.remote.abandoned.lock().unwrap().clone()), (vec!["WEB-100".to_string()], vec![100]));
}

#[test]
fn a_module_switched_off_in_the_project_gives_no_keys() {
    let hub = hub();
    hub.app
        .write(hub.actor(), |tx| {
            tx.execute("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'fake' FROM project WHERE key = 'WEB'", [])?;

            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "One"))
        })
        .unwrap();

    assert_eq!((hub.keys(), hub.created()), (vec!["WEB-1".to_string()], 0));
}

#[test]
fn issues_of_two_projects_each_get_their_own_number() {
    let hub = hub();
    hub.app
        .write_creating(hub.actor(), |tx| {
            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("OPS", "Local"))?;
            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", "Theirs"))?;
            issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("OPS", "Local too"))
        })
        .unwrap();

    assert_eq!(hub.keys(), ["OPS-1", "WEB-100", "OPS-2"]);
}

fn create(hub: &Hub, project: &str, summary: &str) -> ApiResult<Id> {
    hub.app.write_creating(hub.actor(), |tx| issues::create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new(project, summary)))
}

#[test]
fn a_project_the_other_system_numbers_while_only_read_from_it_numbers_issues_made_here_apart() {
    let hub = hub();

    hub.remote.read_only.lock().unwrap().push("OPS".into());
    // The other system's issues came up to OPS-7 (an import raises the sequence to its numbers).
    hub.app.write(hub.actor(), |tx| Ok(tx.execute("UPDATE project SET issue_seq = 7 WHERE key = 'OPS'", [])?)).unwrap();

    create(&hub, "OPS", "One").unwrap();
    let last = create(&hub, "OPS", "Two").unwrap();
    // The newest one is gone: its number is not handed out again, though no issue has it now.
    hub.app.write(hub.actor(), |tx| issues::delete_issue(tx, last)).unwrap();
    create(&hub, "OPS", "Three").unwrap();

    assert_eq!(hub_app::SEPARATE_RANGE, 100_000);
    assert_eq!((hub.keys(), hub.created()), (vec!["OPS-100000".to_string(), "OPS-100002".to_string()], 0));
}

#[test]
fn the_separate_range_holds_with_the_module_switched_off_in_the_project_and_without_the_other_system_a_project_counts_on() {
    let hub = hub();

    hub.remote.read_only.lock().unwrap().push("OPS".into());
    hub.app
        .write(hub.actor(), |tx| Ok(tx.execute("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'fake' FROM project WHERE key = 'OPS'", [])?))
        .unwrap();
    create(&hub, "OPS", "One").unwrap();

    // No longer numbered there (let go of, say): its own sequence goes on from the range.
    hub.remote.read_only.lock().unwrap().clear();
    create(&hub, "OPS", "Two").unwrap();

    assert_eq!(hub.keys(), ["OPS-100000", "OPS-100001"]);
}

#[test]
fn the_separate_range_holds_with_the_module_switched_off_for_the_instance() {
    let hub = hub();

    hub.remote.read_only.lock().unwrap().push("OPS".into());
    hub.app.set_module_enabled(&hub.actor(), "fake", false).unwrap();
    create(&hub, "OPS", "One").unwrap();

    assert_eq!(hub.keys(), ["OPS-100000"]);
}

#[test]
fn a_project_whose_keys_the_other_system_gives_takes_them_and_one_it_does_not_number_counts_from_one() {
    let hub = hub();

    create(&hub, "WEB", "Theirs").unwrap();
    create(&hub, "OPS", "Ours").unwrap();

    assert_eq!(hub.keys(), ["WEB-100", "OPS-1"]);
}
