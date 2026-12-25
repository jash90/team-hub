//! What happens on GitLab moves issues (TEAM-219): the projects' rules and the commands in commit messages,
//! learned of by reading and not by being told. Each event counts once, only from when the project was
//! connected, and never over what somebody changed since; and it is recorded as nobody's who could not have
//! made the change themselves.

mod common;

use axum::http::{Method, StatusCode};
use common::gitlab::{ago, branch, commit, Instead, Lab, Project};
use common::{join_org, other_org};
use hub_app::Actor;
use hub_core::dev::CodeHost;
use hub_mod_automation::engine::run_due;
use hub_mod_github::actions::run_actions;
use hub_mod_github::ingest::{ingest, Action};
use hub_mod_github::model::GithubTrigger;
use serde_json::{json, Value};

const CONNECTION: &str = "/api/m/gitlab/connection";

/// A merge request opened just now, with `fields` in place of its own.
fn request(number: i64, title: &str, fields: Value) -> Value {
    let mut request = json!({ "iid": number, "title": title, "description": "", "state": "opened", "draft": false, "sha": format!("s{number}"),
                              "source_branch": "work", "target_branch": "trunk", "author": { "username": "ola" }, "created_at": ago(0), "updated_at": ago(0) });
    request.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());

    request
}

/// A commit written just now.
fn written(sha: &str, message: &str, name: &str, email: &str) -> Value {
    json!({ "id": sha, "message": message, "author_name": name, "author_email": email, "authored_date": ago(0), "committed_date": ago(0) })
}

trait OnGitlab {
    fn opens(&self, request: Value);
    fn pushes(&self, name: &str, from: &str, to: &str, commits: Vec<Value>);
    fn reviewed(&self, approved: Value, state: &str);
    fn earlier(&self, minutes: i64);
    fn moves(&self, key: &str) -> String;
    async fn by_hand(&mut self, key: &str, status: &str);
    async fn rules(&mut self, rules: &[(&str, &str)]);
    async fn issue(&mut self, summary: &str) -> String;
}

impl OnGitlab for Lab {
    fn opens(&self, request: Value) {
        self.gitlab.state().projects.get_mut(&7).unwrap().merge_requests.push(request);
    }

    /// A branch with a new head, and the commits (newest first) that came with it.
    fn pushes(&self, name: &str, from: &str, to: &str, commits: Vec<Value>) {
        let mut state = self.gitlab.state();
        let project = state.projects.get_mut(&7).unwrap();
        project.branches.retain(|branch| branch["name"] != name);
        project.branches.push(json!({ "name": name, "commit": { "id": to, "committed_date": ago(0) } }));
        project.ranges.insert(format!("{from}..{to}"), commits);
    }

    /// Merge request 8 with these approvals, and a reviewer who is at `state` with it.
    fn reviewed(&self, approved: Value, state: &str) {
        {
            let mut gitlab = self.gitlab.state();
            let project = gitlab.projects.get_mut(&7).unwrap();
            project.approved_by.insert(8, approved);
            project.reviewers.insert(8, json!([{ "state": state }]));
        }
        self.gitlab.change(7, 8, json!({}));
    }

    /// As if the project had been connected ten hours ago and read last so many minutes ago.
    fn earlier(&self, minutes: i64) {
        self.exec(&format!("UPDATE gl_project SET moves_from = '{}'", ago(600)));
        self.exec(&format!("UPDATE gh_repo SET last_synced_at = '{}' WHERE host = 'gitlab'", ago(minutes)));
    }

    /// How an issue's status changed, and who did it: `GitLab > Done, Bartek Admin > To Do`.
    fn moves(&self, key: &str) -> String {
        self.text(&format!(
            "SELECT group_concat(concat_ws(' via ', u.name, c.actor_label) || ' > ' || c.new_value, ', ')
             FROM change c JOIN issue i ON i.id = c.issue_id LEFT JOIN user u ON u.id = c.actor_id WHERE i.key = '{key}' AND c.field = 'status'"
        ))
    }

    async fn by_hand(&mut self, key: &str, status: &str) {
        let id = self.one(&format!("SELECT s.id FROM status s JOIN issue i ON i.project_id = s.project_id WHERE i.key = '{key}' AND s.name = '{status}'"));
        self.admin.patch(&format!("/api/issues/{key}"), json!({ "statusId": id })).await;
    }

    async fn rules(&mut self, rules: &[(&str, &str)]) {
        let rules: Vec<Value> = rules
            .iter()
            .map(|(trigger, status)| {
                let id = self.one(&format!("SELECT s.id FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.name = '{status}'"));

                json!({ "trigger": trigger, "statusId": id })
            })
            .collect();
        self.admin.put("/api/m/github/projects/WEB/rules", json!(rules)).await;
    }

    async fn issue(&mut self, summary: &str) -> String {
        self.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": summary })).await["key"].as_str().unwrap().to_string()
    }
}

/// How many issues were moved, by anybody.
fn moved(lab: &Lab) -> i64 {
    lab.one("SELECT count(*) FROM change WHERE field = 'status'")
}

// ---------- each event once ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_project_of_gitlab_starts_with_the_rules_one_of_github_does() {
    let mut lab = Lab::connected().await;
    let rules = lab.text(
        "SELECT group_concat(trigger || ' > ' || name, ', ') FROM (SELECT r.trigger, s.name FROM gh_rule r JOIN status s ON s.id = r.status_id ORDER BY s.position)",
    );

    assert_eq!(rules, "branch_created > In Progress, pr_opened > In Review, pr_merged > Done");
    assert!(lab.admin.get("/api/org/audit").await.to_string().contains("rule:pr_opened"), "that they were set is logged");

    // Rules that are there stay.
    lab.rules(&[("pr_opened", "In Progress")]).await;
    lab.gitlab.state().projects.insert(8, Project::new("acme/api"));
    lab.connect("WEB", 8).await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_rule"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_a_merge_request_and_its_merge_each_move_their_issue_once() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Cart").await;

    lab.pushes(&format!("feature/{key}-cart"), "t1", "x1", vec![]);
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress");

    lab.opens(request(8, &format!("{key} Cart"), json!({ "description": format!("Fixes {key}") })));
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress, GitLab > In Review");

    lab.gitlab.change(7, 8, json!({ "state": "merged", "merged_at": ago(0) }));
    lab.poll().await;
    let all = "GitLab > In Progress, GitLab > In Review, GitLab > Done";
    assert_eq!(lab.moves(&key), all);

    // A later read sees all three again. What somebody did since stays.
    lab.by_hand(&key, "To Do").await;
    lab.poll().await;
    lab.gitlab.change(7, 8, json!({ "title": format!("{key} Cart, renamed") }));
    lab.poll().await;
    assert_eq!(lab.text("SELECT title FROM gh_pr WHERE number = 8"), format!("{key} Cart, renamed"));
    assert_eq!(lab.moves(&key), format!("{all}, Bartek Admin > To Do"));
    assert_eq!(lab.text("SELECT rules_ran FROM gh_pr WHERE number = 8"), "merged");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_happened_between_two_reads_is_done_in_its_order() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Cart").await;
    lab.earlier(60);

    lab.pushes(&format!("feature/{key}-cart"), "t1", "x1", vec![]);
    lab.opens(request(8, &format!("{key} Cart"), json!({ "state": "merged", "created_at": ago(30), "merged_at": ago(10) })));
    lab.poll().await;
    // The branch's head is newer than the merge, and a branch starts no work that is done.
    assert_eq!(lab.moves(&key), "GitLab > In Review, GitLab > Done");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_counts_as_opened_once_it_is_ready_and_a_closed_one_when_it_is_reopened() {
    let mut lab = Lab::connected().await;
    let (draft, closed) = (lab.issue("Draft").await, lab.issue("Closed").await);
    lab.opens(request(8, &format!("{draft} Draft"), json!({ "draft": true })));
    lab.opens(request(9, &format!("{closed} Closed"), json!({ "state": "closed", "closed_at": ago(0) })));
    lab.poll().await;
    assert_eq!((lab.moves(&draft), lab.moves(&closed)), (String::new(), String::new()));

    lab.gitlab.change(7, 8, json!({ "draft": false }));
    lab.gitlab.change(7, 9, json!({ "state": "opened" }));
    lab.poll().await;
    lab.poll().await;
    assert_eq!((lab.moves(&draft), lab.moves(&closed)), ("GitLab > In Review".to_string(), "GitLab > In Review".to_string()));

    // Closed without being merged moves nothing, and opened once more it counts once more.
    lab.by_hand(&closed, "To Do").await;
    lab.gitlab.change(7, 9, json!({ "state": "closed" }));
    lab.poll().await;
    lab.gitlab.change(7, 9, json!({ "state": "opened" }));
    lab.poll().await;
    assert_eq!(lab.moves(&closed), "GitLab > In Review, Bartek Admin > To Do, GitLab > In Review");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_of_a_review_counts_once() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Cart").await;
    lab.rules(&[("pr_opened", "In Review"), ("changes_requested", "In Progress"), ("pr_approved", "Done")]).await;
    lab.opens(request(8, &format!("{key} Cart"), json!({})));
    lab.poll().await;

    lab.reviewed(json!([]), "requested_changes");
    lab.poll().await;
    lab.gitlab.change(7, 8, json!({}));
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Review, GitLab > In Progress");

    let first = json!({ "user": { "username": "ada" }, "approved_at": ago(0) });
    lab.reviewed(json!([first]), "approved");
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Review, GitLab > In Progress, GitLab > Done");

    // Seen again, also after somebody's request for changes came and went, it is the same approval. Another
    // person's is a new one, as on GitHub.
    lab.by_hand(&key, "In Review").await;
    lab.rules(&[("pr_approved", "Done")]).await;
    lab.reviewed(json!([first]), "requested_changes");
    lab.poll().await;
    lab.reviewed(json!([first]), "approved");
    lab.poll().await;
    assert!(lab.moves(&key).ends_with("GitLab > Done, Bartek Admin > In Review"), "{}", lab.moves(&key));
    lab.reviewed(json!([first, { "user": { "username": "eve" }, "approved_at": ago(0) }]), "approved");
    lab.poll().await;
    assert!(lab.moves(&key).ends_with("Bartek Admin > In Review, GitLab > Done"), "{}", lab.moves(&key));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_beside_a_request_for_changes_counts_once_when_that_is_withdrawn() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Cart").await;
    lab.rules(&[("changes_requested", "In Progress"), ("pr_approved", "Done")]).await;
    lab.opens(request(8, &format!("{key} Cart"), json!({})));
    lab.poll().await;

    let approved = json!([{ "user": { "username": "ada" }, "approved_at": ago(0) }]);
    lab.reviewed(approved.clone(), "requested_changes");
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress");

    lab.reviewed(approved.clone(), "unreviewed");
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress, GitLab > Done");

    lab.by_hand(&key, "To Do").await;
    lab.reviewed(approved, "unreviewed");
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress, GitLab > Done, Bartek Admin > To Do");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_without_its_time_counts_when_the_reviews_changed() {
    let mut lab = Lab::connected().await;
    let (known, new) = (lab.issue("Known").await, lab.issue("New").await);
    lab.rules(&[("pr_approved", "Done")]).await;
    lab.opens(request(8, &format!("{known} Known"), json!({})));
    lab.poll().await;

    {
        let mut state = lab.gitlab.state();
        let project = state.projects.get_mut(&7).unwrap();
        project.approved_by.extend([8, 9].map(|number| (number, json!([{ "user": { "username": "ada" } }]))));
    }
    lab.gitlab.change(7, 8, json!({}));
    lab.opens(request(9, &format!("{new} New"), json!({})));
    lab.poll().await;
    lab.by_hand(&known, "To Do").await;
    lab.gitlab.change(7, 8, json!({}));
    lab.poll().await;
    assert_eq!((lab.moves(&known), lab.moves(&new)), ("GitLab > Done, Bartek Admin > To Do".to_string(), "GitLab > Done".to_string()));
}

// ---------- only from when it was connected ----------

#[tokio::test(flavor = "multi_thread")]
async fn older_merge_requests_read_later_move_nothing() {
    let mut lab = Lab::connected().await;
    let (key, late) = (lab.issue("Old").await, lab.issue("Merged since").await);
    let before = moved(&lab);
    lab.exec(&format!("UPDATE gl_project SET older_than = '{}'", ago(100)));
    lab.opens(request(1, &format!("{key} Opened long ago"), json!({ "created_at": ago(900), "updated_at": ago(800) })));
    lab.opens(request(2, &format!("{key} Merged long ago"), json!({ "state": "merged", "created_at": ago(900), "updated_at": ago(700), "merged_at": ago(700) })));
    lab.opens(request(3, &format!("{late} Opened long ago"), json!({ "state": "merged", "created_at": ago(900), "merged_at": ago(0) })));
    lab.gitlab.state().projects.get_mut(&7).unwrap().approved_by.insert(1, json!([{ "user": {}, "approved_at": ago(800) }]));
    lab.rules(&[("pr_opened", "In Review"), ("pr_approved", "Done"), ("pr_merged", "Done")]).await;

    lab.poll().await;
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE number < 4 AND rules_ran IS NOT NULL"), 3);
    assert_eq!(lab.text("SELECT review FROM gh_pr WHERE number = 1"), "approved");
    assert_eq!(lab.moves(&key), "");
    // The merge of an old one is new.
    assert_eq!((lab.moves(&late), moved(&lab)), ("GitLab > Done".to_string(), before + 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn commits_written_before_the_project_was_connected_command_nothing() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Old").await;
    lab.exec(&format!("UPDATE gh_repo SET last_synced_at = '{}'", ago(0)));
    // A branch from before that is merged now brings its commits, older than the first read looks back.
    let mut old = written("c8", &format!("{key} #done #time 2h"), "Ola", "ola@example.com");
    old["committed_date"] = json!(ago(100_000));
    let new = written("c9", &format!("{key} #comment ready"), "Ola", "ola@example.com");
    lab.pushes("trunk", "t1", "t2", vec![new, old]);

    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha IN ('c8', 'c9')"), 2, "both are shown");
    assert_eq!((lab.moves(&key), lab.one("SELECT count(*) FROM worklog")), (String::new(), 0));
    assert_eq!(lab.text("SELECT group_concat(body) FROM comment"), "ready");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_long_break_or_with_a_new_connection_what_happened_meanwhile_moves_nothing() {
    for what in ["a long break", "no token for a while", "the project disconnected"] {
        let mut lab = Lab::connected().await;
        let (merged, opened, later) = (lab.issue("Merged").await, lab.issue("Opened").await, lab.issue("Later").await);
        lab.opens(request(8, &format!("{merged} Work"), json!({ "draft": true })));
        lab.poll().await;
        lab.earlier(if what == "a long break" { 60 * 25 } else { 60 });

        if what == "no token for a while" {
            lab.admin.delete(CONNECTION).await;
        }

        lab.gitlab.change(7, 8, json!({ "state": "merged", "draft": false, "merged_at": ago(0) }));
        lab.opens(request(9, &format!("{opened} Work"), json!({})));
        lab.gitlab.state().projects.get_mut(&7).unwrap().approved_by.insert(9, json!([{ "user": {}, "approved_at": ago(0) }]));
        lab.pushes(&format!("feature/{opened}"), "t1", "x1", vec![written("c9", &format!("{opened} #done"), "Ola", "ola@example.com")]);

        match what {
            "no token for a while" => {
                let connection = lab.connection();
                lab.admin.put(CONNECTION, connection).await;
                lab.poll().await;
            }
            "the project disconnected" => {
                let id = lab.repo(7);
                lab.admin.delete(&format!("/api/m/gitlab/repositories/{id}")).await;
                lab.connect("WEB", 7).await;
            }
            _ => lab.poll().await,
        }

        assert_eq!(lab.one("SELECT count(*) FROM gh_pr WHERE (number = 8 AND state = 'merged') OR number = 9"), 2, "{what}");
        assert_eq!(moved(&lab), 0, "{what}");

        // From then on it is as before.
        lab.opens(request(10, &format!("{later} Work"), json!({})));
        lab.poll().await;
        assert_eq!((lab.moves(&later).as_str(), moved(&lab)), ("GitLab > In Review", 1), "{what}");
    }

    // A new token in place of one that works is no break.
    let mut lab = Lab::connected().await;
    let key = lab.issue("Work").await;
    lab.opens(request(8, &format!("{key} Work"), json!({})));
    let connection = lab.connection();
    lab.admin.put(CONNECTION, connection).await;
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Review");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_that_is_shown_only_later_starts_no_work() {
    let mut lab = Lab::start().await;
    lab.gitlab.state().projects.get_mut(&7).unwrap().about["repository_access_level"] = json!("disabled");
    lab.admin.put(CONNECTION, lab.connection()).await;
    lab.connect("WEB", 7).await;
    assert_eq!(lab.one("SELECT count(*) FROM gh_branch"), 0);

    lab.gitlab.state().projects.get_mut(&7).unwrap().about["repository_access_level"] = json!("enabled");
    lab.poll().await;
    assert_eq!((lab.one("SELECT count(*) FROM gh_branch"), moved(&lab)), (2, 0));
    lab.pushes("feature/WEB-2-now", "t1", "x1", vec![]);
    lab.poll().await;
    assert_eq!(lab.moves("WEB-2"), "GitLab > In Progress");
}

// ---------- never over what somebody changed since ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_status_somebody_changed_after_the_event_stays() {
    let mut lab = Lab::connected().await;
    let (after, before) = (lab.issue("After").await, lab.issue("Before").await);
    let commands = |key: &str| format!("{key} #in-review #comment looks fine");

    lab.by_hand(&before, "In Progress").await;
    lab.exec(&format!("UPDATE change SET created_at = '{}'", ago(1)));
    lab.opens(request(8, &format!("{after} Work"), json!({ "state": "merged", "merged_at": ago(0) })));
    lab.opens(request(9, &format!("{before} Work"), json!({ "state": "merged", "merged_at": ago(0) })));
    lab.by_hand(&after, "In Progress").await;
    lab.poll().await;
    assert_eq!(lab.moves(&after), "Bartek Admin > In Progress");
    assert_eq!(lab.moves(&before), "Bartek Admin > In Progress, GitLab > In Review, GitLab > Done");

    // So it is with a command in a commit; what is no status is done all the same.
    let commits = [&after, &before].map(|key| written(&format!("c-{key}"), &commands(key), "Ola", "ola@example.com"));
    lab.by_hand(&before, "To Do").await;
    lab.pushes("trunk", "t1", "t2", commits.into());
    lab.by_hand(&after, "To Do").await;
    lab.exec(&format!("UPDATE change SET created_at = '{}' WHERE issue_id = (SELECT id FROM issue WHERE key = '{before}')", ago(20)));
    lab.poll().await;
    assert_eq!((lab.status(&after).await, lab.status(&before).await), ("To Do".to_string(), "In Review".to_string()));
    assert_eq!(lab.one("SELECT count(*) FROM comment WHERE body = 'looks fine'"), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_gitlab_told_late_does_not_undo_what_came_after_it() {
    for what in ["somebody", "a merge", "nobody"] {
        let mut lab = Lab::connected().await;
        let key = lab.issue("Work").await;
        lab.opens(request(8, &format!("{key} Work"), json!({})));
        lab.poll().await;
        lab.by_hand(&key, "In Progress").await;
        lab.exec(&format!("UPDATE change SET created_at = '{}'", ago(500)));
        lab.earlier(30);

        // GitLab fails to answer for the commit.
        let mut commit = written("c9", &format!("{key} #in-review #time 1h"), "Ola", "ola@example.com");
        commit["committed_date"] = json!(ago(20));
        lab.pushes("trunk", "t1", "t2", vec![commit]);
        lab.gitlab.instead("/projects/7/repository/commits", Instead::status(500).once());

        if what == "a merge" {
            lab.gitlab.change(7, 8, json!({ "state": "merged", "merged_at": ago(10) }));
        }
        lab.poll().await;
        if what == "somebody" {
            lab.by_hand(&key, "To Do").await;
        }
        assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha = 'c9'"), 0, "{what}");

        lab.poll().await;
        let status = match what {
            "somebody" => "To Do",
            "a merge" => "Done",
            _ => "In Review",
        };
        assert_eq!((lab.status(&key).await.as_str(), lab.one("SELECT sum(minutes) FROM worklog")), (status, 60), "{what}: {}", lab.moves(&key));
    }
}

// ---------- who ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_is_a_persons_only_where_they_could_have_made_the_change_themselves() {
    let mut lab = Lab::connected().await;
    let (_, editor) = lab.admin.member("Ela Editor", "ela@example.com").await;
    let (_, viewer) = lab.admin.member("Wiktor Viewer", "wiktor@example.com").await;
    let (_, outside) = lab.admin.member("Olek Outside", "olek@example.com").await;
    let (_, gone) = lab.admin.member("Gosia Gone", "gosia@example.com").await;
    let (_, stranger) = other_org(&lab.app, &mut lab.admin, "Sam Stranger", "sam@example.com").await;
    lab.admin.patch("/api/projects/WEB", json!({ "isPrivate": true })).await;
    for (email, role) in [("ela@example.com", "member"), ("wiktor@example.com", "viewer"), ("gosia@example.com", "member")] {
        lab.admin.post("/api/projects/WEB/members", json!({ "email": email, "role": role })).await;
    }
    lab.exec(&format!("UPDATE org_member SET active = 0 WHERE user_id = {gone}"));
    lab.exec(&format!("UPDATE user SET github_login = 'octocat' WHERE id = {editor}"));

    let mut commits = Vec::new();
    let mut expected = Vec::new();
    for (name, email, who) in [
        ("Ela", "ela@example.com", Some(editor)),
        ("Wiktor", "wiktor@example.com", None),
        ("Olek", "olek@example.com", None),
        ("Gosia", "gosia@example.com", None),
        ("Sam", "sam@example.com", None),
        ("Nobody", "nobody@example.com", None),
        // A name, or a name on GitLab, that is somebody's login on GitHub.
        ("octocat", "someone@example.com", None),
    ] {
        let key = lab.issue(name).await;
        commits.push(written(&format!("c-{name}"), &format!("{key} #comment hi #time 1h #done"), name, email));
        expected.push((key, who, who.map_or(format!("GitLab · {name}"), |_| "GitLab".to_string())));
    }
    lab.pushes("trunk", "t1", "t2", commits);
    lab.poll().await;

    for (key, who, label) in expected {
        let issue = lab.admin.get(&format!("/api/issues/{key}")).await;
        let change = issue["changes"].as_array().unwrap().iter().find(|change| change["field"] == "status").unwrap();
        let comment = &issue["comments"][0];
        assert_eq!(lab.status(&key).await, "Done", "{label}");
        assert_eq!((&change["actorId"], &change["actorLabel"]), (&json!(who), &json!(label)));
        assert_eq!((&comment["authorId"], &comment["authorLabel"]), (&json!(who), &json!(label)));
    }
    for id in [viewer, outside, gone, stranger] {
        assert_eq!(lab.one(&format!("SELECT (SELECT count(*) FROM comment WHERE author_id = {id}) + (SELECT count(*) FROM worklog WHERE user_id = {id})")), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_of_another_organization_is_not_touched() {
    let mut lab = Lab::connected().await;
    let (mut olga, olga_id) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Things" })).await;
    olga.post("/api/issues", json!({ "projectKey": "OTH", "summary": "Theirs" })).await;
    // Also by somebody who is in both.
    join_org(&lab.app, 1, olga_id);

    lab.pushes("feature/OTH-1", "t1", "x1", vec![written("c9", "OTH-1 #done #comment hi", "Olga", "olga@example.com")]);
    lab.opens(request(8, "OTH-1 Work", json!({ "state": "merged", "merged_at": ago(0), "description": "Fixes OTH-1" })));
    lab.poll().await;
    assert_eq!((moved(&lab), lab.one("SELECT count(*) FROM comment")), (0, 0));
}

// ---------- beside GitHub and the other modules ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_finishes_nothing_while_a_request_is_open_on_the_other_host() {
    let mut lab = Lab::connected().await;
    let (key, partly) = (lab.issue("Both").await, lab.issue("Partly").await);
    lab.rules(&[("pr_merged", "Done")]).await;
    lab.exec("INSERT INTO gh_repo (project_id, owner, name, created_at) SELECT id, 'acme', 'web', '2026-12-01' FROM project WHERE key = 'WEB'");
    lab.exec(
        "INSERT INTO gh_pr (repo_id, number, title, state, head_ref, base_ref, url, updated_at)
         SELECT id, 8, 'On GitHub', 'open', 'h', 'main', 'u', '2026-12-01' FROM gh_repo WHERE host = 'github'",
    );
    lab.exec(&format!("INSERT INTO gh_ref (issue_id, kind, ref_id) SELECT i.id, 'pr', p.id FROM issue i, gh_pr p WHERE i.key = '{key}' AND p.title = 'On GitHub'"));

    lab.opens(request(8, &format!("{key} Work"), json!({ "state": "merged", "merged_at": ago(0), "description": format!("Partial: {partly} — the docs are left") })));
    lab.poll().await;
    assert_eq!((lab.moves(&key), lab.moves(&partly)), (String::new(), String::new()), "nor what the merge request only did a part of");

    // The other way round, GitLab's is the open one.
    lab.opens(request(9, &format!("{key} More work"), json!({ "draft": true })));
    lab.poll().await;
    lab.exec("UPDATE gh_pr SET state = 'merged' WHERE title = 'On GitHub'");
    let issue_id = lab.one(&format!("SELECT id FROM issue WHERE key = '{key}'"));
    let merged_on_github = || vec![Action::Rule { issue_id, trigger: GithubTrigger::PrMerged, closes: false }];
    run_actions(&lab.app, CodeHost::Github, merged_on_github());
    assert_eq!(lab.moves(&key), "");
    lab.gitlab.change(7, 9, json!({ "state": "merged", "merged_at": ago(0) }));
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > Done");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_in_two_repositories_is_done_once() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Mirrored").await;
    lab.exec("INSERT INTO gh_repo (project_id, owner, name, created_at) SELECT id, 'acme', 'web', '2026-12-01' FROM project WHERE key = 'WEB'");
    lab.exec("INSERT INTO gh_commit (repo_id, sha, message, url, committed_at) SELECT id, 'c9', 'm', 'u', '2026-12-01' FROM gh_repo WHERE host = 'github'");

    let commits = ["c9", "c10"].map(|sha| written(sha, &format!("{key} #time 1h"), "Ola", "ola@example.com"));
    lab.pushes("trunk", "t1", "t2", commits.into());
    lab.poll().await;
    assert_eq!(lab.one("SELECT sum(minutes) FROM worklog"), 60);
    assert_eq!(lab.one("SELECT count(*) FROM gh_commit c JOIN gh_repo r ON r.id = c.repo_id WHERE r.host = 'gitlab' AND sha IN ('c9', 'c10')"), 2);
}

/// The other way round: a push GitHub tells of after the commit was read on GitLab.
#[tokio::test(flavor = "multi_thread")]
async fn a_commit_github_tells_of_after_gitlab_is_done_once() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Mirrored").await;
    let (mut olga, _) = other_org(&lab.app, &mut lab.admin, "Olga Owner", "olga@example.com").await;
    olga.post("/api/projects", json!({ "key": "OTH", "name": "Things" })).await;
    let repository = |project: &str, name: &str, host: &str, sha: &str| {
        lab.exec(&format!("INSERT INTO gh_repo (project_id, owner, name, created_at, host, web_url) SELECT id, 'acme', '{name}', '2026-12-01', '{host}', 'https://code.example.com/{name}' FROM project WHERE key = '{project}'"));
        lab.exec(&format!("INSERT INTO gh_commit (repo_id, sha, message, url, committed_at) SELECT max(id), '{sha}', 'm', 'u', '2026-12-01' FROM gh_repo"));
    };
    let pushed = |sha: &str| {
        let commit = json!({ "id": sha, "message": format!("{key} #time 1h"), "timestamp": ago(0), "author": { "name": "Ola", "email": "ola@example.com" } });
        let payload = json!({ "ref": "refs/heads/main", "after": sha, "repository": { "full_name": "acme/web" }, "commits": [commit] });
        let ingested = lab.app.write(Actor::system("GitHub"), |tx| ingest(tx, 1, "push", &payload)).unwrap();
        run_actions(&lab.app, CodeHost::Github, ingested.actions);

        lab.one("SELECT sum(minutes) FROM worklog")
    };
    repository("WEB", "web", "github", "c1");
    lab.pushes("trunk", "t1", "t2", vec![written("c9", &format!("{key} #time 1h"), "Ola", "ola@example.com")]);
    lab.poll().await;

    assert_eq!(pushed("c9"), 60);
    assert_eq!(lab.one("SELECT count(*) FROM gh_commit WHERE sha = 'c9'"), 2, "it is shown in both");
    assert_eq!(pushed("c10"), 120, "one that GitLab does not have");

    // Between two repositories on GitHub nothing changes, and another organization's GitLab is nobody's business.
    repository("WEB", "fork", "github", "c11");
    repository("OTH", "theirs", "gitlab", "c12");
    assert_eq!((pushed("c11"), pushed("c12")), (180, 240));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_is_refused_stops_no_other() {
    let mut lab = Lab::connected().await;
    let (key, other) = (lab.issue("Strict").await, lab.issue("Other").await);
    let [todo, in_review, done] = ["To Do", "In Review", "Done"]
        .map(|name| lab.one(&format!("SELECT s.id FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.name = '{name}'")));
    let only = json!([{ "fromStatusId": todo, "toStatusId": in_review }]);
    lab.admin.put("/api/projects/WEB/transitions", only).await;
    lab.admin.patch("/api/projects/WEB", json!({ "strictWorkflow": true })).await;
    let by_hand = Some(json!({ "statusId": done }));
    assert_eq!(lab.admin.refused(Method::PATCH, &format!("/api/issues/{key}"), by_hand).await, StatusCode::CONFLICT);

    let commits = vec![written("c9", &format!("{key} #done\n\n{key} #comment tried"), "Ola", "ola@example.com")];
    lab.pushes("trunk", "t1", "t2", commits);
    lab.opens(request(8, &format!("{other} Work"), json!({})));
    lab.poll().await;
    assert_eq!((lab.moves(&key).as_str(), lab.moves(&other).as_str()), ("", "GitLab > In Review"));
    assert_eq!(lab.one("SELECT count(*) FROM comment WHERE body = 'tried'"), 1);
    lab.poll().await;
    assert_eq!(lab.one("SELECT count(*) FROM comment WHERE body = 'tried'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_by_gitlab_sets_off_what_one_by_github_does() {
    for host in [CodeHost::Github, CodeHost::Gitlab] {
        let mut lab = Lab::connected().await;
        let key = lab.issue("Work").await;
        let rule = json!({ "name": "Reviewed", "trigger": { "kind": "statusChanged", "to": lab.one("SELECT s.id FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.name = 'In Review'") },
                           "actions": [{ "kind": "addComment", "body": "Please review" }] });
        lab.admin.post("/api/m/automation/projects/WEB/rules", rule).await;
        lab.exec("INSERT INTO jira_project (project_id, remote_key, base_url, write_back) SELECT id, 'WEB', 'https://acme.atlassian.net', 1 FROM project WHERE key = 'WEB'");
        run_due(&lab.app).unwrap();
        let dirty = format!("SELECT count(*) FROM jira_dirty d JOIN issue i ON i.id = d.issue_id WHERE i.key = '{key}'");
        assert_eq!(lab.one(&dirty), 0);

        match host {
            CodeHost::Github => {
                let issue_id = lab.one(&format!("SELECT id FROM issue WHERE key = '{key}'"));
                run_actions(&lab.app, host, vec![Action::Rule { issue_id, trigger: GithubTrigger::PrOpened, closes: false }]);
            }
            CodeHost::Gitlab => {
                lab.opens(request(8, &format!("{key} Work"), json!({})));
                lab.poll().await;
            }
        }
        assert_eq!(lab.moves(&key), format!("{} > In Review", host.label()));
        assert_eq!(lab.one(&dirty), 1, "it goes to Jira");
        run_due(&lab.app).unwrap();
        assert_eq!(lab.text("SELECT group_concat(body) FROM comment"), "Please review", "{}", host.label());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_answered_to_gitlab_is_nobodys_later_change() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Work").await;
    let in_review = lab.one("SELECT s.id FROM status s JOIN project p ON p.id = s.project_id WHERE p.key = 'WEB' AND s.name = 'In Review'");
    lab.exec(&format!(
        "INSERT INTO change (issue_id, actor_label, field, old_value, new_value, created_at) SELECT id, 'Automation', 'status', 'To Do', 'In Progress', '{}' FROM issue WHERE key = '{key}'",
        ago(-1)
    ));
    lab.opens(request(8, &format!("{key} Work"), json!({})));
    lab.poll().await;
    assert_eq!(lab.one(&format!("SELECT status_id FROM issue WHERE key = '{key}'")), in_review);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_request_opened_and_merged_is_on_the_dashboard() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Work").await;
    let shown = |lab: &Lab| lab.text("SELECT json_group_array(json(payload)) FROM event WHERE kind = 'github.pr'");
    assert_eq!(shown(&lab), "[]", "the first read tells of nothing");

    lab.opens(request(8, &format!("{key} Work"), json!({})));
    lab.poll().await;
    lab.poll().await;
    let told: Value = serde_json::from_str(&shown(&lab)).unwrap();
    let url = "https://gitlab.example.com/acme/tools/web/-/merge_requests/8";
    assert_eq!(told, json!([{ "action": "opened", "repo": "acme/tools/web", "number": 8, "title": format!("{key} Work"), "url": url, "host": "gitlab" }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_module_is_off_nothing_moves() {
    let mut lab = Lab::connected().await;
    let key = lab.issue("Work").await;
    lab.opens(request(8, &format!("{key} Work"), json!({})));
    lab.gitlab.state().projects.get_mut(&7).unwrap().branches.push(branch(&format!("feature/{key}"), "t1"));
    lab.gitlab.state().projects.get_mut(&7).unwrap().commits.push(commit("c9", &format!("{key} #done")));
    lab.admin.put("/api/admin/modules/gitlab", json!({ "enabled": false })).await;
    lab.poll().await;
    assert_eq!(moved(&lab), 0);

    lab.admin.put("/api/admin/modules/gitlab", json!({ "enabled": true })).await;
    lab.poll().await;
    assert_eq!(lab.moves(&key), "GitLab > In Progress, GitLab > In Review");
}
