//! Comments and reviews sent on a pull request from team-hub: they go to GitHub with the
//! sender's linked account, never as the GitHub App, and a review moves the issue at once.

mod common;

use axum::http::{Method, StatusCode};
use common::github::{Hub, APP_EVENTS, WEBHOOK_SECRET};
use common::{other_org, Client};
use serde_json::{json, Value};

/// The installation of the app organization 1 claims; it reaches acme/web.
const INSTALLATION: i64 = 5;

/// What the person `login`'s linked user token sends with every call.
const USER_TOKEN: &str = "Bearer ghu_user";

/// A project WEB with acme/web connected through the claimed app, its issue WEB-1, and the stand-in
/// GitHub's pull request #5 of WEB-1 (by octocat, head s5) delivered; answers the pull request's id.
async fn hub() -> (Hub, i64) {
    let mut hub = Hub::start().await;
    hub.admin.post("/api/projects", json!({ "key": "WEB", "name": "Web" })).await;
    hub.connect("WEB", "acme/web").await;
    hub.register().await;
    hub.claim(INSTALLATION).await;
    hub.admin.post("/api/issues", json!({ "projectKey": "WEB", "summary": "Sync me" })).await;
    let pull = hub.github.state().repository.pulls[0].clone();
    deliver(&mut hub, "pull_request", json!({ "action": "opened", "repository": { "full_name": "acme/web" }, "pull_request": pull })).await;
    let id = hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["id"].as_i64().unwrap();

    (hub, id)
}

/// Delivers an event through the claimed installation; answers its outcome in the delivery log.
async fn deliver(hub: &mut Hub, event: &str, mut payload: Value) -> String {
    payload["installation"] = json!({ "id": INSTALLATION });
    let (status, answer) = hub.event_as(event, &payload, WEBHOOK_SECRET, APP_EVENTS).await;
    assert_eq!(status, StatusCode::OK, "{event}: {answer}");

    answer["outcome"].as_str().unwrap_or_default().to_string()
}

/// A member of organization 1 who may edit WEB, their GitHub account linked as `login`.
async fn linked_member(hub: &mut Hub, name: &str, email: &str, login: &str) -> Client {
    let (mut client, _) = hub.admin.member(name, email).await;
    link_as(hub, &mut client, login).await;

    client
}

async fn link_as(hub: &Hub, client: &mut Client, login: &str) {
    let github_id = login.bytes().fold(7_u64, |id, byte| id * 31 + u64::from(byte));
    hub.github.state().account = json!({ "id": github_id, "login": login });
    assert_eq!(hub.link(client).await, "/settings/profile?github=linked");
}

/// The status and message of a request expected to be refused.
async fn refusal(client: &mut Client, path: &str, body: Value) -> (StatusCode, String) {
    let (status, answer) = client.send(Method::POST, path, Some(body)).await;

    (status, answer["error"]["message"].as_str().unwrap_or_default().to_string())
}

/// What was sent to GitHub other than reading, with the token it carried.
fn sent(hub: &Hub) -> Vec<(String, String, Value)> {
    hub.github.calls().into_iter().filter(|call| call.method != "GET").map(|call| (format!("{} {}", call.method, call.path), call.authorization, call.body)).collect()
}

async fn status_of(hub: &mut Hub, key: &str) -> String {
    let issue = hub.admin.get(&format!("/api/issues/{key}")).await;
    let project = hub.admin.get("/api/projects/WEB").await;
    let status = project["statuses"].as_array().unwrap().iter().find(|status| status["id"] == issue["statusId"]).unwrap();

    status["name"].as_str().unwrap().to_string()
}

async fn status_id(hub: &mut Hub, name: &str) -> Value {
    let project = hub.admin.get("/api/projects/WEB").await;

    project["statuses"].as_array().unwrap().iter().find(|status| status["name"] == name).unwrap()["id"].clone()
}

/// The review state the pull request #5 is recorded with.
async fn review_state(hub: &mut Hub) -> Value {
    hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["review"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_and_a_review_sent_from_the_app_are_the_senders_own_on_github() {
    let (mut hub, id) = hub().await;
    let (comments, reviews, conversation) =
        (format!("/api/m/github/pulls/{id}/comments"), format!("/api/m/github/pulls/{id}/reviews"), format!("/api/m/github/pulls/{id}/conversation"));
    let (in_review, done, in_progress) = (status_id(&mut hub, "In Review").await, status_id(&mut hub, "Done").await, status_id(&mut hub, "In Progress").await);
    hub.admin
        .put(
            "/api/m/github/projects/WEB/rules",
            json!([{ "trigger": "pr_opened", "statusId": in_review }, { "trigger": "pr_approved", "statusId": done },
                   { "trigger": "changes_requested", "statusId": in_progress }]),
        )
        .await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review");
    let (mut mia, _) = hub.admin.member("Mia Member", "mia@example.com").await;

    // Not linked: the page knows it may answer but has no account to answer with, and nothing is sent.
    let read = mia.get(&conversation).await;
    assert_eq!((read["canReply"].clone(), read["login"].clone()), (json!(true), Value::Null));
    hub.github.forget_calls();
    let not_linked = "Link your GitHub account in Settings → Profile first: comments and reviews from here are sent as you on GitHub, never as the app";
    assert_eq!(refusal(&mut mia, &comments, json!({ "body": "Hello" })).await, (StatusCode::CONFLICT, not_linked.to_string()));
    assert_eq!(
        refusal(&mut mia, &reviews, json!({ "event": "APPROVE", "headSha": "s5" })).await,
        (StatusCode::CONFLICT, not_linked.to_string()),
        "never as the app instead"
    );
    assert!(hub.github.calls().is_empty(), "GitHub was not asked anything: {:?}", hub.github.calls());

    // Linked as mona: the comment is mona's, sent with her token.
    link_as(&hub, &mut mia, "mona").await;
    assert_eq!(mia.get(&conversation).await["login"], "mona");
    hub.github.forget_calls();
    let comment = mia.post(&comments, json!({ "body": "Looks **good** to me" })).await;
    assert_eq!((comment["kind"].clone(), comment["author"].clone(), comment["body"].clone()), (json!("comment"), json!("mona"), json!("Looks **good** to me")));
    assert_eq!(
        sent(&hub),
        [("POST /repos/acme/web/issues/5/comments".to_string(), USER_TOKEN.to_string(), json!({ "body": "Looks **good** to me" }))]
    );
    let entries = mia.get(&conversation).await["entries"].clone();
    let last = entries.as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["kind"].clone(), last["author"].clone()), (json!("comment"), json!("mona")), "the conversation read afterwards has it");

    // A request for changes needs words; with them it is mona's, and its rule runs at once.
    hub.github.forget_calls();
    assert_eq!(
        refusal(&mut mia, &reviews, json!({ "event": "REQUEST_CHANGES", "body": "  ", "headSha": "s5" })).await,
        (StatusCode::BAD_REQUEST, "A request for changes needs a few words on what to change".to_string())
    );
    assert_eq!(refusal(&mut mia, &comments, json!({ "body": "\n" })).await, (StatusCode::BAD_REQUEST, "A comment needs some text".to_string()));
    assert!(hub.github.calls().is_empty());
    let asked = mia.post(&reviews, json!({ "event": "REQUEST_CHANGES", "body": "Clear the cache first.", "headSha": "s5" })).await;
    assert_eq!((asked["kind"].clone(), asked["author"].clone(), asked["body"].clone()), (json!("changes_requested"), json!("mona"), json!("Clear the cache first.")));
    assert_eq!(
        sent(&hub),
        [(
            "POST /repos/acme/web/pulls/5/reviews".to_string(),
            USER_TOKEN.to_string(),
            json!({ "event": "REQUEST_CHANGES", "body": "Clear the cache first.", "commit_id": "s5" })
        )]
    );
    assert!(hub.github.calls().iter().all(|call| call.authorization == USER_TOKEN), "also the read before it is mona's");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress", "before any webhook comes");
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["review"], "changes_requested");

    // Moved on by hand before GitHub's own webhook for that review arrives: the webhook does not
    // run the rule a second time, so the move stays. Another request for changes runs it again.
    hub.admin.patch("/api/issues/WEB-1", json!({ "statusId": in_review })).await;
    let review = hub.github.state().repository.reviews.as_array().unwrap().last().unwrap().clone();
    let pull = hub.github.state().repository.pulls[0].clone();
    let delivery = |review: Value| json!({ "action": "submitted", "repository": { "full_name": "acme/web" }, "pull_request": pull.clone(), "review": review });
    deliver(&mut hub, "pull_request_review", delivery(review.clone())).await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review", "the webhook repeated a review already taken in");
    deliver(&mut hub, "pull_request_review", delivery(json!({ "id": 9001, "state": "changes_requested" }))).await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress", "a new review runs its rule");

    // An approval of the head the page showed, with no words: mona's, and the approval rule runs at once too.
    hub.github.forget_calls();
    let approved = mia.post(&reviews, json!({ "event": "APPROVE", "body": "", "headSha": "s5" })).await;
    assert_eq!((approved["kind"].clone(), approved["author"].clone()), (json!("approved"), json!("mona")));
    assert_eq!(sent(&hub), [("POST /repos/acme/web/pulls/5/reviews".to_string(), USER_TOKEN.to_string(), json!({ "event": "APPROVE", "commit_id": "s5" }))]);
    assert_eq!(status_of(&mut hub, "WEB-1").await, "Done");
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["review"], "approved");
    let said: Vec<(String, String)> = mia.get(&conversation).await["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["author"] == "mona")
        .map(|entry| (entry["kind"].as_str().unwrap().to_string(), entry["body"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        said,
        [
            ("comment".to_string(), "Looks **good** to me".to_string()),
            ("changes_requested".to_string(), "Clear the cache first.".to_string()),
            ("approved".to_string(), String::new())
        ]
    );

    // GitHub's own webhook for the same approval afterwards is a no-op while the issue has not moved.
    let pull = hub.github.state().repository.pulls[0].clone();
    deliver(
        &mut hub,
        "pull_request_review",
        json!({ "action": "submitted", "repository": { "full_name": "acme/web" }, "pull_request": pull, "review": { "state": "approved" } }),
    )
    .await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "Done");
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["review"], "approved");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_webhook_for_an_older_review_does_not_overwrite_a_newer_one() {
    let (mut hub, id) = hub().await;
    let (in_review, done, in_progress) = (status_id(&mut hub, "In Review").await, status_id(&mut hub, "Done").await, status_id(&mut hub, "In Progress").await);
    hub.admin
        .put(
            "/api/m/github/projects/WEB/rules",
            json!([{ "trigger": "pr_opened", "statusId": in_review }, { "trigger": "pr_approved", "statusId": done },
                   { "trigger": "changes_requested", "statusId": in_progress }]),
        )
        .await;
    let mut mia = linked_member(&mut hub, "Mia Member", "mia@example.com", "mona").await;
    let review_of = |hub: &Hub| hub.github.state().repository.reviews.as_array().unwrap().last().unwrap().clone();

    // Mona asks for changes from team-hub: taken in at once. (A request for changes never moves an
    // issue that is done, so the story starts here.)
    mia.post(&format!("/api/m/github/pulls/{id}/reviews"), json!({ "event": "REQUEST_CHANGES", "body": "Clear the cache first.", "headSha": "s5" })).await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress");
    let sent_review = review_of(&hub);
    let (sent_id, sent_at) = (sent_review["id"].as_i64().unwrap(), sent_review["submitted_at"].as_str().unwrap().to_string());
    let sent_at = chrono::DateTime::parse_from_rfc3339(&sent_at).unwrap().with_timezone(&chrono::Utc);
    let after = |seconds: i64| (sent_at + chrono::Duration::seconds(seconds)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let pull = hub.github.state().repository.pulls[0].clone();
    let delivery = |review: Value| json!({ "action": "submitted", "repository": { "full_name": "acme/web" }, "pull_request": pull.clone(), "review": review });

    // Hubot approved on GitHub before that, but GitHub delivers it only now: the newer request for
    // changes stays, and the issue does not move to Done, however often the late approval comes.
    let earlier = delivery(json!({ "id": sent_id - 1, "state": "approved", "submitted_at": after(-600), "user": { "login": "hubot" } }));
    for _ in 0..2 {
        assert_eq!(deliver(&mut hub, "pull_request_review", earlier.clone()).await, "older review ignored");
        assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress", "an older review does not move the issue");
        assert_eq!(review_state(&mut hub).await, "changes_requested", "nor overwrite the newer review");
    }

    // An approval submitted after the request for changes, delivered in order: it applies.
    let later = delivery(json!({ "id": sent_id + 1, "state": "approved", "submitted_at": after(60), "user": { "login": "hubot" } }));
    assert_eq!(deliver(&mut hub, "pull_request_review", later.clone()).await, "review recorded");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "Done");
    assert_eq!(review_state(&mut hub).await, "approved");

    // The same review delivered again changes nothing: the issue moved back by hand stays where it is.
    hub.admin.patch("/api/issues/WEB-1", json!({ "statusId": in_review })).await;
    assert_eq!(deliver(&mut hub, "pull_request_review", later).await, "review recorded", "a repeat, not an older review");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review");
    assert_eq!(review_state(&mut hub).await, "approved");

    // When it was submitted decides, not the id: GitHub gives the id when a review is started.
    // One started after the approval but submitted before it is older and is ignored ...
    let started_late = delivery(json!({ "id": sent_id + 5, "state": "changes_requested", "submitted_at": after(30), "user": { "login": "octo" } }));
    assert_eq!(deliver(&mut hub, "pull_request_review", started_late).await, "older review ignored");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review");
    assert_eq!(review_state(&mut hub).await, "approved");

    // ... and one started long ago but submitted last is the newest, and applies.
    let submitted_late = delivery(json!({ "id": sent_id - 50, "state": "changes_requested", "submitted_at": after(120), "user": { "login": "octo" } }));
    deliver(&mut hub, "pull_request_review", submitted_late).await;
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress");
    assert_eq!(review_state(&mut hub).await, "changes_requested");

    // A late dismissal of an older review (the approval) leaves the newer one's verdict alone ...
    let dismissal = |id: i64| json!({ "action": "dismissed", "repository": { "full_name": "acme/web" }, "pull_request": pull.clone(),
                                      "review": { "id": id, "state": "dismissed", "submitted_at": after(60), "user": { "login": "hubot" } } });
    assert_eq!(deliver(&mut hub, "pull_request_review", dismissal(sent_id + 1)).await, "another review dismissed");
    assert_eq!(review_state(&mut hub).await, "changes_requested");

    // ... and dismissing the review whose verdict is recorded takes that verdict away.
    assert_eq!(deliver(&mut hub, "pull_request_review", dismissal(sent_id - 50)).await, "review recorded");
    assert_eq!(review_state(&mut hub).await, "pending");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Progress", "a dismissal moves no issue");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_review_delivered_again_runs_no_rule_whether_or_not_it_says_when() {
    let (mut hub, _) = hub().await;
    let (in_review, done) = (status_id(&mut hub, "In Review").await, status_id(&mut hub, "Done").await);
    hub.admin
        .put("/api/m/github/projects/WEB/rules", json!([{ "trigger": "pr_opened", "statusId": in_review }, { "trigger": "pr_approved", "statusId": done }]))
        .await;
    let pull = hub.github.state().repository.pulls[0].clone();
    let approval = |review: Value| json!({ "action": "submitted", "repository": { "full_name": "acme/web" }, "pull_request": pull.clone(), "review": review });

    // An approval recorded without its time, as every review was before the time was kept; the
    // issue then moved back by hand. The same approval again, now with its time, is a repeat: the
    // move stays (a recorded time missing on one side alone would otherwise let it apply again).
    assert_eq!(deliver(&mut hub, "pull_request_review", approval(json!({ "id": 7001, "state": "approved" }))).await, "review recorded");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "Done");
    hub.admin.patch("/api/issues/WEB-1", json!({ "statusId": in_review })).await;
    let with_time = approval(json!({ "id": 7001, "state": "approved", "submitted_at": "2026-12-08T10:00:00Z" }));
    assert_eq!(deliver(&mut hub, "pull_request_review", with_time).await, "review recorded");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review", "the repeat ran no rule");
    assert_eq!(review_state(&mut hub).await, "approved");

    // The mirror: an approval recorded with its time, then delivered again without it.
    let timed = approval(json!({ "id": 7002, "state": "approved", "submitted_at": "2026-12-08T11:00:00Z" }));
    assert_eq!(deliver(&mut hub, "pull_request_review", timed).await, "review recorded");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "Done");
    hub.admin.patch("/api/issues/WEB-1", json!({ "statusId": in_review })).await;
    assert_eq!(deliver(&mut hub, "pull_request_review", approval(json!({ "id": 7002, "state": "approved" }))).await, "review recorded");
    assert_eq!(status_of(&mut hub, "WEB-1").await, "In Review", "the repeat ran no rule");
    assert_eq!(review_state(&mut hub).await, "approved");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_or_a_review_github_fails_on_is_never_sent_twice() {
    let (mut hub, id) = hub().await;
    let mut mia = linked_member(&mut hub, "Mia Member", "mia@example.com", "mona").await;
    let unconfirmed = "GitHub did not confirm it took this, but it may have; look at the conversation before sending it again".to_string();
    hub.github.state().down = vec!["POST /repos/acme/web/issues/5/comments".to_string(), "POST /repos/acme/web/pulls/5/reviews".to_string()];

    // A 502 may come after GitHub stored the comment: it is not sent again, and the person is told to look.
    hub.github.forget_calls();
    assert_eq!(refusal(&mut mia, &format!("/api/m/github/pulls/{id}/comments"), json!({ "body": "Hi" })).await, (StatusCode::BAD_GATEWAY, unconfirmed.clone()));
    assert_eq!(sent(&hub).len(), 1, "{:?}", sent(&hub));

    hub.github.forget_calls();
    assert_eq!(
        refusal(&mut mia, &format!("/api/m/github/pulls/{id}/reviews"), json!({ "event": "APPROVE", "headSha": "s5" })).await,
        (StatusCode::BAD_GATEWAY, unconfirmed)
    );
    assert_eq!(sent(&hub).len(), 1, "{:?}", sent(&hub));
    assert_eq!(hub.github.calls().iter().filter(|call| call.method == "GET").count(), 1, "reading the pull request is still retried, and needed no retry");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_on_ones_own_a_closed_or_a_changed_pull_request_is_refused() {
    let (mut hub, id) = hub().await;
    let reviews = format!("/api/m/github/pulls/{id}/reviews");
    let comments = format!("/api/m/github/pulls/{id}/comments");
    let approve = json!({ "event": "APPROVE", "headSha": "s5" });

    // octocat opened #5: their approval and request for changes are refused here, before GitHub
    // is asked to take them; a review that only comments is theirs to send.
    let mut octocat = linked_member(&mut hub, "Otto Cat", "otto@example.com", "octocat").await;
    hub.github.forget_calls();
    assert_eq!(refusal(&mut octocat, &reviews, approve.clone()).await, (StatusCode::BAD_REQUEST, "You cannot approve your own pull request".to_string()));
    assert_eq!(
        refusal(&mut octocat, &reviews, json!({ "event": "REQUEST_CHANGES", "body": "Hmm", "headSha": "s5" })).await,
        (StatusCode::BAD_REQUEST, "You cannot request changes on your own pull request".to_string())
    );
    assert!(sent(&hub).is_empty());
    let noted = octocat.post(&reviews, json!({ "event": "COMMENT", "body": "Note to reviewers: see the cache.", "headSha": "s5" })).await;
    assert_eq!((noted["kind"].clone(), noted["author"].clone()), (json!("commented"), json!("octocat")));
    assert_eq!(
        refusal(&mut octocat, &reviews, json!({ "event": "COMMENT", "body": "", "headSha": "s5" })).await,
        (StatusCode::BAD_REQUEST, "A review that neither approves nor asks for changes needs some text".to_string())
    );

    let mut mia = linked_member(&mut hub, "Mia Member", "mia@example.com", "mona").await;

    // Commits came after the head the page showed: refused, nothing sent.
    hub.github.forget_calls();
    assert_eq!(
        refusal(&mut mia, &reviews, json!({ "event": "APPROVE", "headSha": "s4-before-the-push" })).await,
        (StatusCode::CONFLICT, "The pull request got new commits since the page was loaded; look at them first".to_string())
    );
    // The same when GitHub has them and team-hub has not heard yet: the page and the store agree on
    // s5. The pull request as GitHub has it is stored, so the page shows s6 once reloaded.
    hub.github.state().repository.pulls[0]["head"]["sha"] = json!("s6");
    assert_eq!(refusal(&mut mia, &reviews, approve.clone()).await.0, StatusCode::CONFLICT);
    assert!(sent(&hub).is_empty(), "{:?}", sent(&hub));
    assert_eq!(hub.admin.get(&format!("/api/m/github/pulls/{id}")).await["headSha"], "s6");
    assert_eq!(mia.post(&reviews, json!({ "event": "APPROVE", "headSha": "s6" })).await["kind"], "approved", "the head the reloaded page shows");
    hub.github.forget_calls();

    // Closed on GitHub before team-hub heard of it: GitHub's word counts, and is stored.
    let not_open = "Only an open pull request can be approved or have changes requested".to_string();
    hub.github.state().repository.pulls[0]["state"] = json!("closed");
    assert_eq!(refusal(&mut mia, &reviews, json!({ "event": "APPROVE", "headSha": "s6" })).await, (StatusCode::BAD_REQUEST, not_open.clone()));
    assert!(sent(&hub).is_empty());
    assert_eq!(hub.admin.get("/api/m/github/projects/WEB").await["pulls"][0]["state"], "closed");

    // Closed as team-hub knows it: refused without asking GitHub; a comment can still be made.
    let pull = hub.github.state().repository.pulls[0].clone();
    deliver(&mut hub, "pull_request", json!({ "action": "closed", "repository": { "full_name": "acme/web" }, "pull_request": pull })).await;
    hub.github.forget_calls();
    assert_eq!(refusal(&mut mia, &reviews, json!({ "event": "REQUEST_CHANGES", "body": "Why?", "headSha": "s5" })).await, (StatusCode::BAD_REQUEST, not_open));
    assert!(hub.github.calls().is_empty());
    assert_eq!(mia.post(&comments, json!({ "body": "Closed on purpose?" })).await["author"], "mona");

    // A repository mona's account cannot see on GitHub: said in words.
    hub.github.state().repository.pulls.clear();
    assert_eq!(
        refusal(&mut mia, &comments, json!({ "body": "Anyone?" })).await,
        (StatusCode::FORBIDDEN, "Your GitHub account mona cannot see acme/web; ask for access to it on GitHub".to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_who_may_edit_the_project_answers_and_only_in_their_own_organization() {
    let (mut hub, id) = hub().await;
    let reviews = format!("/api/m/github/pulls/{id}/reviews");
    let comments = format!("/api/m/github/pulls/{id}/comments");
    let conversation = format!("/api/m/github/pulls/{id}/conversation");
    let approve = json!({ "event": "APPROVE", "headSha": "s5" });

    // A viewer, linked or not, reads the conversation but may not answer.
    let (mut viewer, viewer_id) = hub.admin.member("Vera Viewer", "vera@example.com").await;
    hub.admin.put(&format!("/api/projects/WEB/members/{viewer_id}"), json!({ "role": "viewer" })).await;
    link_as(&hub, &mut viewer, "vera-gh").await;
    let read = viewer.get(&conversation).await;
    assert_eq!((read["canReply"].clone(), read["login"].clone()), (json!(false), json!("vera-gh")));
    hub.github.forget_calls();
    assert_eq!(viewer.refused(Method::POST, &comments, Some(json!({ "body": "Hi" }))).await, StatusCode::FORBIDDEN);
    assert_eq!(viewer.refused(Method::POST, &reviews, Some(approve.clone())).await, StatusCode::FORBIDDEN);
    assert!(sent(&hub).is_empty(), "nothing the viewer asked reached GitHub: {:?}", sent(&hub));

    // Somebody of another organization, linked too, finds no such pull request.
    let (mut stranger, _) = other_org(&hub.app, &mut hub.admin, "Olga Other", "olga@example.com").await;
    link_as(&hub, &mut stranger, "olga-gh").await;
    hub.github.forget_calls();
    assert_eq!(stranger.refused(Method::POST, &comments, Some(json!({ "body": "Hi" }))).await, StatusCode::NOT_FOUND);
    assert_eq!(stranger.refused(Method::POST, &reviews, Some(approve.clone())).await, StatusCode::NOT_FOUND);
    assert_eq!(stranger.refused(Method::GET, &conversation, None).await, StatusCode::NOT_FOUND);
    assert!(sent(&hub).is_empty(), "nothing reached GitHub: {:?}", sent(&hub));

    // The administrator, who edits WEB, may answer.
    assert_eq!(hub.admin.get(&conversation).await["canReply"], true);
}
