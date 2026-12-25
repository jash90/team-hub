//! GitLab's webhooks (TEAM-219): one only has its project read, once however many come, and only when it was
//! sent by the webhook team-hub made and just now. Nothing it says is taken over, and a stranger learns
//! nothing. Where GitLab makes no webhook or none gets through, the timer goes on and the project says why.

mod common;

use axum::http::{Method, StatusCode};
use common::gitlab::{ago, headers, Instead, Lab, Project, Webhook, TOKEN};
use common::{other_org, Client};
use hub_app::services::org_deletion;
use hub_mod_gitlab::MAX_DELIVERY_BYTES;
use serde_json::{json, Value};

const CONNECTION: &str = "/api/m/gitlab/connection";
const REPOSITORIES: &str = "/api/m/gitlab/projects/WEB/repositories";
/// What a webhook sends of a push and a merge request; the project's reads bring something else.
const BODY: &str = r#"{"object_kind":"merge_request","project":{"id":8,"path_with_namespace":"evil/other"},
    "object_attributes":{"iid":5,"title":"WEB-2 Taken from the body","state":"merged","action":"merge"},"commits":[{"id":"bad","message":"WEB-2 #done"}]}"#;

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

trait Webhooks {
    fn webhook(&self) -> Webhook;
    fn rested(&self);
    fn a_day_later(&self);
    fn reads(&self) -> usize;
    fn noted(&self) -> String;
    fn sync(&self) -> String;
    async fn told(&mut self) -> Value;
    async fn elsewhere(&mut self, projects: &[(&str, i64)]) -> Client;
    async fn delete_elsewhere(&self) -> Vec<i64>;
    async fn receive(&self, path: &str, headers: Vec<(&'static str, String)>, body: &str) -> (StatusCode, Value);
}

impl Webhooks for Lab {
    /// The only one of project 7.
    fn webhook(&self) -> Webhook {
        let webhooks = self.gitlab.webhooks(7);
        assert_eq!(webhooks.len(), 1);

        webhooks.into_iter().next().unwrap()
    }

    /// The last read of every project was a while ago.
    fn rested(&self) {
        self.exec(&format!("UPDATE gl_project SET tried_at = '{}'", ago(1)));
    }

    fn a_day_later(&self) {
        self.exec(&format!("UPDATE gl_project SET hook_checked_at = '{0}', hook_seen_at = '{0}' WHERE hook_checked_at IS NOT NULL", ago(25 * 60)));
    }

    /// How many reads of project 7 began since the last time.
    fn reads(&self) -> usize {
        self.gitlab.take_paths().iter().filter(|path| *path == "/projects/7").count()
    }

    /// All that is stored of the projects and what was read of them.
    fn noted(&self) -> String {
        self.text(
            "SELECT json_array((SELECT json_group_array(json_array(repo_id, wanted, tried_at, hook_id, hook_url, hook_seen_at, hook_error)) FROM gl_project),
                               (SELECT json_group_array(json_array(repo_id, number, title, state)) FROM gh_pr), (SELECT json_group_array(sha) FROM gh_commit),
                               (SELECT json_group_array(json_array(repo_id, id)) FROM gl_delivery))",
        )
    }

    /// Where project 7 is read by hand.
    fn sync(&self) -> String {
        format!("/api/m/gitlab/repositories/{}/sync", self.repo(7))
    }

    /// What project WEB says of its webhook.
    async fn told(&mut self) -> Value {
        self.admin.get(REPOSITORIES).await["webhooks"][0].clone()
    }

    /// The owner of organization 2, which connects these projects of GitLab; the instance's own is never deleted.
    async fn elsewhere(&mut self, projects: &[(&str, i64)]) -> Client {
        let (mut olga, _) = other_org(&self.app, &mut self.admin, "Olga Owner", "olga@example.com").await;
        olga.put(CONNECTION, self.connection()).await;

        for (key, remote) in projects {
            olga.post("/api/projects", json!({ "key": key, "name": key })).await;
            olga.post(&format!("/api/m/gitlab/projects/{key}/repositories"), json!({ "remoteId": remote })).await;
            self.first_read(self.repo(*remote)).await;
        }

        olga
    }

    /// Deletes organization 2, whose week of grace is over.
    async fn delete_elsewhere(&self) -> Vec<i64> {
        self.exec("UPDATE organization SET delete_after = '2026-01-01T00:00:00.000Z', deletion_requested_at = '2026-01-01T00:00:00.000Z' WHERE id = 2");
        let app = self.app.clone();

        tokio::task::spawn_blocking(move || org_deletion::run_due(&app, chrono::Utc::now())).await.unwrap().unwrap()
    }

    async fn receive(&self, path: &str, headers: Vec<(&'static str, String)>, body: &str) -> (StatusCode, Value) {
        Client::new(self.admin.router.clone()).send_raw(path, &headers, body.as_bytes().to_vec()).await
    }
}

// ---------- what GitLab sends ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_has_its_project_read_and_brings_nothing_itself() {
    let mut lab = Lab::reachable().await.with_project().await;
    lab.exec("UPDATE gl_project SET wanted = 0");
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Changed" }));
    let before = lab.text("SELECT json_group_array(json_array(title, state)) FROM gh_pr");
    lab.gitlab.take_paths();

    // Many, one after another and of several events: they are answered at once, and nothing is asked yet.
    for at in 0..10 {
        assert_eq!(lab.gitlab.deliver(&lab.webhook(), &format!("many-{at}"), now(), BODY).await, Some(StatusCode::NO_CONTENT));
    }
    assert_eq!(lab.text("SELECT json_group_array(json_array(title, state)) FROM gh_pr"), before);
    assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new());

    // The project was read a moment ago, so they wait, and then all of them make one read.
    lab.read_wanted().await;
    assert_eq!(lab.reads(), 0);
    lab.rested();
    lab.read_wanted().await;
    lab.rested();
    lab.read_wanted().await;
    assert_eq!(lab.reads(), 1);

    assert_eq!(lab.text("SELECT title || ' ' || state FROM gh_pr WHERE number = 5"), "WEB-1 Changed open");
    assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha = 'bad'"), 0);
    assert_eq!(lab.status("WEB-2").await, lab.text("SELECT name FROM status WHERE category = 'todo' ORDER BY position LIMIT 1"));
    for table in ["gl_project", "gl_delivery", "gh_pr", "gh_repo", "event"] {
        let columns = lab.text(&format!("SELECT group_concat('quote(\"' || name || '\")', ' || ') FROM pragma_table_info('{table}')"));
        assert_eq!(lab.one(&format!("SELECT count(*) FROM {table} WHERE ({columns}) LIKE '%evil%' OR ({columns}) LIKE '%Taken from%'")), 0, "{table}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_while_its_project_is_read_makes_one_more_read() {
    let lab = Lab::reachable().await.with_project().await;
    lab.rested();
    lab.gitlab.take_paths();
    let (gitlab, webhook, runtime) = (lab.gitlab.clone(), lab.webhook(), tokio::runtime::Handle::current());
    lab.gitlab.state().before = Some((
        "/projects/7/merge_requests".to_string(),
        Box::new(move || assert_eq!(runtime.block_on(gitlab.deliver(&webhook, "during", now(), BODY)), Some(StatusCode::NO_CONTENT))),
    ));

    lab.read_wanted().await;
    assert_eq!((lab.reads(), lab.one("SELECT wanted FROM gl_project")), (1, 1));
    lab.rested();
    lab.read_wanted().await;
    assert_eq!((lab.reads(), lab.one("SELECT wanted FROM gl_project")), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_while_somebody_reads_the_project_by_hand_is_kept_but_one_whose_read_fails_is_left_to_the_timer() {
    let mut lab = Lab::reachable().await.with_project().await;
    let sync = lab.sync();
    lab.gitlab.take_paths();
    // GitLab sends word, and the look at what is wanted comes round, while a read by hand is under way.
    let (gitlab, webhook, runtime, app) = (lab.gitlab.clone(), lab.webhook(), tokio::runtime::Handle::current(), lab.app.clone());
    lab.gitlab.state().before = Some((
        "/projects/7/merge_requests".to_string(),
        Box::new(move || {
            assert_eq!(runtime.block_on(gitlab.deliver(&webhook, "during", now(), BODY)), Some(StatusCode::NO_CONTENT));
            app.db.write(|tx| Ok(tx.execute("UPDATE gl_project SET tried_at = ?1", [ago(1)])?)).unwrap();
            hub_mod_gitlab::read_wanted(&app, hub_mod_gitlab::Limits::LONG);
        }),
    ));
    lab.admin.post(&sync, json!({})).await;
    assert_eq!((lab.reads(), lab.one("SELECT wanted FROM gl_project")), (1, 1));

    // It is read after its rest, not at once.
    lab.read_wanted().await;
    assert_eq!(lab.reads(), 0);
    lab.rested();
    lab.gitlab.instead("/projects/7", Instead::status(502));
    lab.read_wanted().await;
    assert_eq!((lab.reads(), lab.one("SELECT wanted FROM gl_project")), (1, 0));

    // A GitLab that is down is not asked again for it.
    lab.rested();
    lab.read_wanted().await;
    assert_eq!(lab.reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_that_does_not_hold_does_nothing_and_a_stranger_learns_nothing() {
    let mut lab = Lab::reachable().await.with_project().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("API", 8).await;
    lab.exec("UPDATE gl_project SET wanted = 0");
    let (made, other) = (lab.webhook().made, lab.gitlab.webhooks(8)[0].made.clone());
    assert_ne!((&made["signing_token"], &made["token"]), (&other["signing_token"], &other["token"]));
    let path = format!("/hooks/gitlab/{}", lab.repo(7));
    let before = lab.noted();
    let good = |id: &str| headers(&made, true, id, now(), BODY);
    let with = |name: &str, value: Option<String>| {
        let mut headers = good("forged");
        headers.retain(|(of, _)| *of != name);
        headers.extend(value.map(|value| (["webhook-id", "webhook-timestamp", "webhook-signature"].into_iter().find(|of| *of == name).unwrap(), value)));

        headers
    };

    let forged = [
        ("nothing", Vec::new(), BODY),
        ("the token alone", vec![("x-gitlab-token", made["token"].as_str().unwrap().to_string())], BODY),
        ("another body", good("forged"), "{}"),
        ("another project's webhook", headers(&other, true, "forged", now(), BODY), BODY),
        ("sent long ago", headers(&made, true, "forged", now() - 330, BODY), BODY),
        ("sent in the future", headers(&made, true, "forged", now() + 330, BODY), BODY),
        ("another time", with("webhook-timestamp", Some((now() - 1).to_string())), BODY),
        ("no time at all", with("webhook-timestamp", Some("soon".to_string())), BODY),
        ("another id", with("webhook-id", Some("else".to_string())), BODY),
        ("an empty signature", with("webhook-signature", Some("v1,".to_string())), BODY),
        ("no signature", with("webhook-signature", None), BODY),
        ("an id without an end", headers(&made, true, &"x".repeat(300), now(), BODY), BODY),
    ];
    let mut answers: Vec<(StatusCode, Value)> = Vec::new();
    for (what, headers, body) in forged {
        answers.push(lab.receive(&path, headers, body).await);
        assert_eq!(answers.last().unwrap().0, StatusCode::UNAUTHORIZED, "{what}");
        assert_eq!(lab.noted(), before, "{what}");
    }

    // A project that does not exist, one GitLab has no webhook for, and no project at all.
    lab.exec(&format!("UPDATE gl_project SET hook_id = NULL WHERE repo_id = {}", lab.repo(8)));
    for path in ["/hooks/gitlab/999999".to_string(), format!("/hooks/gitlab/{}", lab.repo(8)), "/hooks/gitlab/web".to_string(), "/hooks/gitlab/-1".to_string()] {
        answers.push(lab.receive(&path, headers(&other, true, "forged", now(), BODY), BODY).await);
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");

    // One that is too large is refused before anybody looks for the project.
    let large = " ".repeat(MAX_DELIVERY_BYTES + 1);
    for path in [path.as_str(), "/hooks/gitlab/999999"] {
        assert_eq!(lab.receive(path, headers(&made, true, "large", now(), &large), &large).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    }

    // The same headers unchanged do hold, also next to a signature of another key.
    let mut both = good("good");
    both.iter_mut().filter(|(name, _)| *name == "webhook-signature").for_each(|(_, value)| *value = format!("v1,AAAA {value}"));
    assert_eq!(lab.receive(&path, both, BODY).await, (StatusCode::NO_CONTENT, Value::Null));
    assert_eq!(lab.one(&format!("SELECT wanted FROM gl_project WHERE repo_id = {}", lab.repo(7))), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_that_comes_again_does_nothing() {
    let lab = Lab::reachable().await.with_project().await;
    assert_eq!(lab.gitlab.deliver(&lab.webhook(), "once", now() - 60, BODY).await, Some(StatusCode::NO_CONTENT));
    lab.exec("UPDATE gl_project SET wanted = 0");
    let before = lab.noted();

    // The same bytes, and what GitLab sends when somebody asks it to resend: the same id at a new time.
    for at in [now() - 60, now()] {
        assert_eq!(lab.gitlab.deliver(&lab.webhook(), "once", at, BODY).await, Some(StatusCode::NO_CONTENT));
        assert_eq!(lab.noted(), before);
    }

    // The ids are kept for as long as one could come again, and no longer.
    lab.exec(&format!("UPDATE gl_delivery SET at = '{}'", ago(11)));
    assert_eq!(lab.gitlab.deliver(&lab.webhook(), "next", now(), BODY).await, Some(StatusCode::NO_CONTENT));
    assert_eq!(lab.text("SELECT group_concat(id) FROM gl_delivery"), "next");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_gitlab_sends_the_token_of_the_webhook_in_place_of_a_signature() {
    let mut lab = Lab::reachable().await;
    lab.gitlab.state().signs = false;
    lab = lab.with_project().await;
    assert_eq!(lab.told().await["live"], true);
    lab.exec("UPDATE gl_project SET wanted = 0");
    let made = lab.webhook().made;
    let path = format!("/hooks/gitlab/{}", lab.repo(7));
    let before = lab.noted();

    let wrong = vec![("x-gitlab-token", "AAAA".to_string()), ("idempotency-key", "a".to_string())];
    assert_eq!(lab.receive(&path, wrong, BODY).await.0, StatusCode::UNAUTHORIZED);
    let old = [headers(&made, false, "a", 0, BODY), vec![("webhook-timestamp", (now() - 330).to_string())]].concat();
    assert_eq!(lab.receive(&path, old, BODY).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(lab.noted(), before);

    assert_eq!(lab.receive(&path, headers(&made, false, "a", 0, BODY), BODY).await.0, StatusCode::NO_CONTENT);
    assert_eq!(lab.one("SELECT wanted FROM gl_project"), 1);
    lab.exec("UPDATE gl_project SET wanted = 0");
    assert_eq!(lab.receive(&path, headers(&made, false, "a", 0, BODY), BODY).await.0, StatusCode::NO_CONTENT);
    assert_eq!(lab.one("SELECT wanted FROM gl_project"), 0);
}

// ---------- while the module is off ----------

#[tokio::test(flavor = "multi_thread")]
async fn while_the_module_is_off_for_the_instance_a_delivery_does_nothing_and_no_webhook_is_removed() {
    let mut lab = Lab::reachable().await;
    lab.elsewhere(&[("OTH", 7)]).await;
    lab.rested();
    lab.a_day_later();
    lab.admin.put("/api/admin/modules/gitlab", json!({ "enabled": false })).await;
    let before = lab.noted();
    lab.gitlab.take_paths();

    let webhook = lab.webhook();
    let refused = lab.receive(&format!("/hooks/gitlab/{}", lab.repo(7)), headers(&webhook.made, true, "off", now(), BODY), BODY).await;
    assert_eq!(refused.0, StatusCode::NOT_FOUND);
    assert_eq!(lab.receive("/hooks/gitlab/999999", Vec::new(), BODY).await, refused);
    lab.read_wanted().await;
    lab.poll().await;
    assert_eq!(lab.noted(), before);

    // Nor when the organization goes.
    assert_eq!(lab.delete_elsewhere().await, vec![2]);
    assert_eq!(lab.one("SELECT count(*) FROM gl_project"), 0);
    assert_eq!((lab.gitlab.take_paths(), lab.gitlab.webhooks(7).len()), (Vec::new(), 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_module_is_off_for_the_organization_a_delivery_does_nothing_and_no_webhook_is_removed() {
    let mut lab = Lab::reachable().await;
    let mut olga = lab.elsewhere(&[("OTH", 7)]).await;
    lab.exec("INSERT INTO org_setting (org_id, key, value) VALUES (2, 'operator:modules_off', '[\"gitlab\"]')");
    lab.rested();
    lab.a_day_later();
    let before = lab.noted();
    lab.gitlab.take_paths();

    assert_eq!(lab.gitlab.deliver(&lab.webhook(), "off", now(), BODY).await, Some(StatusCode::NO_CONTENT));
    lab.read_wanted().await;
    lab.poll().await;
    assert_ne!(olga.refused(Method::DELETE, CONNECTION, None).await, StatusCode::OK);
    assert_eq!(lab.noted(), before);

    assert_eq!(lab.delete_elsewhere().await, vec![2]);
    assert_eq!(lab.one("SELECT count(*) FROM gl_project"), 0);
    assert_eq!((lab.gitlab.take_paths(), lab.gitlab.webhooks(7).len()), (Vec::new(), 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_it_is_off_for_and_an_organization_that_is_suspended_are_not_woken() {
    let mut lab = Lab::reachable().await.with_project().await;

    for (off, on) in [
        ("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'gitlab' FROM project WHERE key = 'WEB'", "DELETE FROM project_module_off"),
        ("UPDATE organization SET suspended_at = '2026-01-01'", "UPDATE organization SET suspended_at = NULL"),
        ("UPDATE organization SET delete_after = '2099-01-01'", "UPDATE organization SET delete_after = NULL"),
    ] {
        lab.exec("UPDATE gl_project SET wanted = 0");
        lab.exec(off);
        lab.rested();
        let before = lab.noted();
        lab.gitlab.take_paths();
        assert_eq!(lab.gitlab.deliver(&lab.webhook(), off, now(), BODY).await, Some(StatusCode::NO_CONTENT));
        assert_eq!(lab.noted(), before, "{off}");
        lab.read_wanted().await;
        assert_eq!(lab.gitlab.take_paths(), Vec::<String>::new(), "{off}");

        lab.exec(on);
        assert_eq!(lab.gitlab.deliver(&lab.webhook(), on, now(), BODY).await, Some(StatusCode::NO_CONTENT));
        lab.read_wanted().await;
        assert_eq!(lab.reads(), 1, "{on}");
    }

    // The webhook of a project it is off for is not asked about; that it stays is told.
    lab.exec("INSERT INTO project_module_off (project_id, module_id) SELECT id, 'gitlab' FROM project WHERE key = 'WEB'");
    let removed = lab.admin.delete(CONNECTION).await;
    assert_eq!((&removed["connected"], &removed["webhooksLeft"]), (&json!(false), &json!(["acme/tools/web"])));
    assert_eq!((lab.gitlab.take_paths(), lab.gitlab.webhooks(7).len()), (Vec::new(), 1));
}

// ---------- the webhook in GitLab ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_project_gets_one_webhook_whose_secret_is_never_told() {
    let mut lab = Lab::reachable().await.with_project().await;
    let made = lab.webhook().made;
    assert_eq!(made["url"], format!("https://hub.example/hooks/gitlab/{}", lab.repo(7)));
    for (field, value) in [("push_events", true), ("merge_requests_events", true), ("pipeline_events", true), ("enable_ssl_verification", true)] {
        assert_eq!(made[field], value, "{field}");
    }

    let told = lab.told().await;
    assert_eq!((&told["repoId"], &told["live"], &told["error"]), (&json!(lab.repo(7)), &json!(true), &json!(null)));
    assert!(told["seenAt"].is_string(), "{told}");

    // Nothing more is asked about it for a day; then only whether it is there.
    lab.gitlab.take_paths();
    lab.poll().await;
    assert!(lab.gitlab.take_paths().iter().all(|path| !path.contains("/hooks")));
    lab.exec(&format!("UPDATE gl_project SET hook_checked_at = '{}'", ago(25 * 60)));
    lab.poll().await;
    assert_eq!(lab.gitlab.take_paths().iter().filter(|path| path.contains("/hooks")).count(), 1);

    // Its keys are in no answer, and nowhere in the database: only the secret they are made from is, sealed.
    let repo = lab.repo(7);
    let sync = lab.admin.post(&format!("/api/m/gitlab/repositories/{repo}/sync"), json!({})).await;
    let mut told = sync.to_string();
    for path in [CONNECTION, REPOSITORIES, "/api/m/github/projects/WEB", "/api/org/audit", "/api/bootstrap"] {
        told += &lab.admin.get(path).await.to_string();
    }
    let sealed = lab.text("SELECT hex(sealed) FROM org_secret WHERE name = 'gitlab.webhook'");
    assert!(!sealed.is_empty());
    // What was written last may be only in the journal beside the database.
    let file = lab.app.config.database_path();
    let database = [file.clone(), file.with_extension("db-wal")].map(|path| std::fs::read(path).unwrap()).concat();
    let stored = |text: &str| database.windows(text.len()).any(|window| window == text.as_bytes());
    assert!(stored(made["url"].as_str().unwrap()));
    for secret in [made["signing_token"].as_str().unwrap().strip_prefix("whsec_").unwrap(), made["token"].as_str().unwrap()] {
        assert!(!told.contains(secret) && !stored(secret));
    }
    assert!(!told.contains(&sealed) && !told.contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_scope_the_timer_goes_on_and_the_project_says_why() {
    let mut lab = Lab::reachable().await;
    lab.gitlab.state().token["scopes"] = json!(["read_api"]);
    lab = lab.with_project().await;
    let told = lab.told().await;
    assert_eq!((&told["live"], &told["seenAt"]), (&json!(false), &json!(null)));
    assert!(told["error"].as_str().unwrap().contains("scope api") && told["error"].as_str().unwrap().contains("Maintainer"), "{told}");
    assert_eq!(lab.text("SELECT sync_error FROM gh_repo"), "", "the read itself went well");
    assert_eq!(lab.admin.get(CONNECTION).await["error"], json!(null));

    // Read on the timer, and not asked for the webhook again and again.
    lab.gitlab.change(7, 5, json!({ "title": "WEB-1 Changed" }));
    lab.gitlab.take_paths();
    lab.poll().await;
    assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 5"), "WEB-1 Changed");
    assert!(lab.gitlab.take_paths().iter().all(|path| !path.contains("/hooks")));

    // A new token that may gets it made with the next read.
    lab.gitlab.state().token["scopes"] = json!(["api"]);
    lab.admin.put(CONNECTION, lab.connection()).await;
    lab.poll().await;
    assert_eq!((lab.told().await["live"].clone(), lab.gitlab.webhooks(7).len()), (json!(true), 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_gitlab_cannot_reach_is_told_and_the_timer_goes_on() {
    // This instance is only on this machine: GitLab is not even asked.
    let mut lab = Lab::connected().await;
    assert!(lab.gitlab.calls().iter().all(|call| call.method == "GET" && !call.path.contains("/hooks")));
    let told = lab.told().await;
    assert_eq!(told["live"], false);
    assert!(told["error"].as_str().unwrap().contains("http://localhost") && told["error"].as_str().unwrap().contains("TEAM_HUB_BASE_URL"), "{told}");

    // GitLab refuses the address, as it does one in its own network.
    let mut lab = Lab::reachable().await;
    lab.gitlab.instead("POST /projects/7/hooks", Instead::status(422));
    lab = lab.with_project().await;
    let told = lab.told().await;
    assert!(told["live"] == false && told["error"].as_str().unwrap().contains("Outbound requests"), "{told}");
    assert_ne!(lab.text("SELECT last_synced_at FROM gh_repo"), "");

    // GitLab takes it, and what it sends does not arrive.
    let mut lab = Lab::reachable().await;
    let hub = lab.gitlab.state().hub.take();
    lab = lab.with_project().await;
    let told = lab.told().await;
    assert!(told["live"] == false && told["error"].as_str().unwrap().contains("nothing arrived here"), "{told}");

    // Something that comes through later is enough.
    lab.gitlab.state().hub = hub;
    lab.gitlab.deliver(&lab.webhook(), "first", now(), BODY).await;
    let told = lab.told().await;
    assert_eq!((&told["live"], &told["error"]), (&json!(true), &json!(null)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_by_hand_tries_a_webhook_that_did_not_work_at_once() {
    // GitLab did not take the address, and then its administrator allowed it.
    let refused = Lab::reachable().await;
    refused.gitlab.instead("POST /projects/7/hooks", Instead::status(422).once());
    // The token might not add one, and then its account became a Maintainer.
    let forbidden = Lab::reachable().await;
    forbidden.gitlab.instead("POST /projects/7/hooks", Instead::status(403).once());

    for (lab, why) in [(refused, "Outbound requests"), (forbidden, "Maintainer")] {
        let mut lab = lab.with_project().await;
        lab.poll().await;
        let told = lab.told().await;
        assert!(told["live"] == false && told["error"].as_str().unwrap().contains(why), "{told}");

        let sync = lab.sync();
        lab.admin.post(&sync, json!({})).await;
        let told = lab.told().await;
        assert_eq!((&told["live"], &told["error"]), (&json!(true), &json!(null)), "{why}");
        lab.webhook();

        // One that works is not asked about with every read.
        lab.gitlab.take_paths();
        lab.admin.post(&sync, json!({})).await;
        assert!(lab.gitlab.take_paths().iter().all(|path| !path.contains("/hooks")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_gitlab_stopped_or_somebody_removed_is_put_right() {
    let mut lab = Lab::reachable().await.with_project().await;
    lab.gitlab.state().webhooks.values_mut().for_each(|webhook| webhook.alert_status = "disabled".to_string());
    lab.exec(&format!("UPDATE gl_project SET hook_checked_at = '{}'", ago(25 * 60)));
    lab.poll().await;
    assert_eq!((lab.webhook().alert_status.as_str(), lab.gitlab.state().webhooks_made), ("executable", 1));

    lab.gitlab.state().webhooks.clear();
    lab.a_day_later();
    lab.poll().await;
    assert_eq!((lab.told().await["live"].clone(), lab.gitlab.state().webhooks_made), (json!(true), 2));
    lab.webhook();

    // The instance moved to another address: the webhook at the one before goes.
    lab.exec("UPDATE gl_project SET hook_url = 'https://old.example/hooks/gitlab/1'");
    lab.gitlab.state().webhooks.values_mut().for_each(|webhook| webhook.made["url"] = json!("https://old.example/hooks/gitlab/1"));
    lab.poll().await;
    assert!(lab.webhook().made["url"].as_str().unwrap().starts_with("https://hub.example/"));

    // Somebody else's stay whatever happens.
    lab.gitlab.add_webhook(7, json!({ "url": "https://ci.example/hook" }));
    lab.a_day_later();
    lab.poll().await;
    lab.admin.delete(&format!("/api/m/gitlab/repositories/{}", lab.repo(7))).await;
    assert_eq!(lab.webhook().made["url"], "https://ci.example/hook");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_made_while_the_answer_was_lost_is_replaced() {
    let mut lab = Lab::reachable().await;
    lab.gitlab.instead("POST /projects/7/hooks", Instead::status(502).once());
    lab = lab.with_project().await;
    assert_eq!(lab.told().await["error"], "GitLab answered with status 502");
    // GitLab made it all the same.
    let url = format!("https://hub.example/hooks/gitlab/{}", lab.repo(7));
    let lost = lab.gitlab.add_webhook(7, json!({ "url": url, "token": "?" }));

    lab.poll().await;
    lab.webhook();
    assert!(!lab.gitlab.state().webhooks.contains_key(&lost));
    assert_eq!(lab.told().await["live"], true);
}

// ---------- removing it ----------

#[tokio::test(flavor = "multi_thread")]
async fn disconnecting_a_project_removes_its_webhook_or_says_that_it_stays() {
    let mut lab = Lab::reachable().await.with_project().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    let api = lab.connect("API", 8).await;
    let path = format!("/api/m/gitlab/repositories/{}", lab.repo(7));

    // Whoever may not disconnect it does not reach GitLab either.
    let (mut vera, _) = lab.admin.member("Vera Viewer", "vera@example.com").await;
    lab.gitlab.take_paths();
    assert_eq!(vera.refused(Method::DELETE, &path, None).await, StatusCode::FORBIDDEN);
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    assert_eq!(olga.refused(Method::DELETE, &path, None).await, StatusCode::NOT_FOUND);
    assert_eq!((lab.gitlab.take_paths(), lab.gitlab.webhooks(7).len()), (Vec::new(), 1));

    assert_eq!(lab.admin.delete(&path).await, json!({ "webhookLeft": false }));
    assert_eq!((lab.gitlab.webhooks(7).len(), lab.gitlab.webhooks(8).len()), (0, 1));

    for refusal in [Instead::status(403).once(), Instead::status(500).once(), Instead::wait(3600).once()] {
        let api = if lab.one("SELECT count(*) FROM gl_project") == 0 { lab.connect("API", 8).await } else { api };
        let hook = lab.one("SELECT hook_id FROM gl_project");
        lab.gitlab.instead(&format!("DELETE /projects/8/hooks/{hook}"), refusal);
        assert_eq!(lab.admin.delete(&format!("/api/m/gitlab/repositories/{api}")).await, json!({ "webhookLeft": true }));
        assert_eq!(lab.one("SELECT count(*) FROM gl_project"), 0);
        lab.exec("UPDATE gl_connection SET held_until = NULL");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_disconnected_while_its_webhook_is_made_leaves_none() {
    let mut lab = Lab::reachable().await;
    let app = lab.app.clone();
    // Its rows go while GitLab is asked to make the webhook, as they do when somebody disconnects it then.
    lab.gitlab.state().before =
        Some(("POST /projects/7/hooks".to_string(), Box::new(move || app.db.write(|tx| Ok(tx.execute("DELETE FROM gh_repo", [])?)).map(|_| ()).unwrap())));
    lab.admin.put(CONNECTION, lab.connection()).await;
    lab.admin.post(REPOSITORIES, json!({ "remoteId": 7 })).await;

    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while lab.one("SELECT count(*) FROM gl_project") == 1 || hub_mod_gitlab::at_work(&lab.app) {
        assert!(std::time::Instant::now() < until, "the first read ends");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let made = lab.gitlab.state().webhooks_made;
    assert_eq!((made, lab.gitlab.webhooks(7).len()), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_connection_takes_the_webhooks_along_and_names_those_that_stay() {
    let mut lab = Lab::reachable().await.with_project().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("API", 8).await;
    let hook = lab.one("SELECT hook_id FROM gl_project WHERE remote_id = 7");
    lab.gitlab.instead(&format!("DELETE /projects/7/hooks/{hook}"), Instead::status(403).once());

    let removed = lab.admin.delete(CONNECTION).await;
    assert_eq!((&removed["connected"], &removed["webhooksLeft"]), (&json!(false), &json!(["acme/tools/web"])));
    assert_eq!((lab.gitlab.webhooks(7).len(), lab.gitlab.webhooks(8).len()), (1, 0));
    assert_eq!(lab.one("SELECT count(*) FROM org_secret WHERE name LIKE 'gitlab.%'"), 0);
    assert_eq!(lab.admin.get(CONNECTION).await["webhooksLeft"], json!([]));
    assert_eq!(lab.admin.get(REPOSITORIES).await["webhooks"], json!([]));

    // What the one that stayed sends does nothing now.
    let left = lab.webhook();
    assert_eq!(lab.gitlab.deliver(&left, "left", now(), BODY).await, Some(StatusCode::UNAUTHORIZED));

    // Connected again, both projects get one that works, in place of the one that stayed.
    lab.admin.put(CONNECTION, lab.connection()).await;
    lab.poll().await;
    assert_ne!(lab.webhook().made["signing_token"], left.made["signing_token"]);
    assert_eq!(lab.gitlab.webhooks(8).len(), 1);
    assert_eq!(lab.told().await["live"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_organization_takes_its_webhooks_along_and_gitlab_does_not_stop_it() {
    let mut lab = Lab::reachable().await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.elsewhere(&[("OTH", 7), ("OTHER", 8)]).await;
    assert_eq!((lab.gitlab.webhooks(7).len(), lab.gitlab.webhooks(8).len()), (1, 1));
    lab.gitlab.instead("GET /projects/8/hooks", Instead::status(500));

    assert_eq!(lab.delete_elsewhere().await, vec![2]);
    assert_eq!((lab.gitlab.webhooks(7).len(), lab.gitlab.webhooks(8).len()), (0, 1));
    assert_eq!(lab.one("SELECT (SELECT count(*) FROM gl_project) + (SELECT count(*) FROM gl_delivery) + (SELECT count(*) FROM org_secret)"), 0);
}
