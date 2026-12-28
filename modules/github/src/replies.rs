//! Answering on a pull request from team-hub: a comment on its conversation, and a review that
//! approves it, asks for changes or only comments. Both are sent with the GitHub account the
//! person linked in Settings → Profile (`App::user_token`), so on GitHub they are that person's
//! own. Someone who linked no account is refused: nothing is ever sent as the GitHub App in
//! their place. A confined session (`AuthUser::confined`) is refused where no installation of the
//! organization reaches the repository. Comments on lines of the diff are not sent from here.

use axum::extract::{Path, State};
use axum::Json;
use hub_app::db::now_iso;
use hub_app::services::sso::required::closed_to;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::dev::CodeHost;
use hub_core::Id;
use serde_json::{json, Value};

use crate::actions::run_actions;
use crate::client::{as_person_fits, Answer, GithubClient};
use crate::conversation::{entry, review_kind};
use crate::ingest::ingest;
use crate::model::{CommentInput, ConversationKind, GithubPrConversationEntry, GithubRepo, ReviewEvent, ReviewInput};
use crate::routes::{pull_for_action, record_pull, StoredPull};

const NOT_LINKED: &str =
    "Link your GitHub account in Settings → Profile first: comments and reviews from here are sent as you on GitHub, never as the app";
const STALE_HEAD: &str = "The pull request got new commits since the page was loaded; look at them first";
const NOT_OPEN: &str = "Only an open pull request can be approved or have changes requested";
/// The longest comment or review summary GitHub takes.
const MAX_BODY: usize = 65_536;

/// A client acting as the caller on GitHub in `repo`, with the login of their account; refused when they
/// linked none, and for a confined session where no installation reaches (`as_person_fits`). GitHub is
/// asked nothing but, when the token is about to expire, its renewal.
fn as_person(app: &App, user: &AuthUser, repo: &GithubRepo) -> ApiResult<(GithubClient, String)> {
    if !as_person_fits(app, user.confined, repo)? {
        // Where a password does not let them in, nobody is told to sign in with one.
        if !app.read(|connection| closed_to(app, connection, user.id, Some(user.org)))?.is_empty() {
            return Err(ApiError::forbidden(format!(
                "This organization lets you in only with a company account, and no GitHub App installation of it reaches {}, so comments and reviews there are not sent as you; write them on GitHub, or ask an owner to install the app there",
                repo.full_name
            )));
        }

        return Err(ApiError::forbidden(format!(
            "You signed in through your organization, and no GitHub App installation of it reaches {}, so comments and reviews there are not sent as you; sign in with a password to send them",
            repo.full_name
        )));
    }

    let token = app.user_token(user.id)?.ok_or_else(|| ApiError::conflict(NOT_LINKED))?;

    Ok((GithubClient::for_user(app, user.id, token.token)?, token.login))
}

/// What GitHub said with a refusal: its message and the details it lists.
fn said(body: &Value) -> String {
    let message = body["message"].as_str().unwrap_or("no details");
    let details: Vec<&str> =
        body["errors"].as_array().into_iter().flatten().filter_map(|error| error.as_str().or_else(|| error["message"].as_str())).collect();

    match details.is_empty() {
        true => message.to_string(),
        false => format!("{message} ({})", details.join("; ")),
    }
}

/// GitHub's answer to a call made as the person `login` in `full_name`, or its refusal in words.
fn answered_as(login: &str, full_name: &str, answer: Answer) -> ApiResult<Value> {
    let said = said(&answer.body);

    match answer.status {
        200..=299 => Ok(answer.body),
        404 => Err(ApiError::forbidden(format!("Your GitHub account {login} cannot see {full_name}; ask for access to it on GitHub"))),
        403 => Err(ApiError::forbidden(format!("GitHub does not let your account {login} do that in {full_name}: {said}"))),
        422 => Err(ApiError::bad_request(format!("GitHub refused it: {said}"))),
        status => Err(ApiError::upstream(format!("GitHub could not take it ({status}): {said}"))),
    }
}

/// A summary GitHub would take: not longer than it allows, and with some text where `needed`.
fn check_body(body: &str, needed: Option<&'static str>) -> ApiResult<()> {
    if body.chars().count() > MAX_BODY {
        return Err(ApiError::bad_request("A comment or a review can be at most 65536 characters long"));
    }

    match needed {
        Some(why) if body.trim().is_empty() => Err(ApiError::bad_request(why)),
        _ => Ok(()),
    }
}

/// Refuses a verdict on a pull request opened by `login` themselves, as GitHub would.
fn refuse_own(event: ReviewEvent, author: Option<&str>, login: &str) -> ApiResult<()> {
    if !event.is_verdict() || !author.is_some_and(|author| author.eq_ignore_ascii_case(login)) {
        return Ok(());
    }

    Err(ApiError::bad_request(match event {
        ReviewEvent::RequestChanges => "You cannot request changes on your own pull request",
        _ => "You cannot approve your own pull request",
    }))
}

/// Whether GitHub describes `pull` as open: not closed, and not merged.
fn is_open(pull: &Value) -> bool {
    pull["state"].as_str() == Some("open") && !pull["merged"].as_bool().unwrap_or(false) && pull["merged_at"].is_null()
}

/// What was sent, as the conversation shows it.
fn sent_entry(kind: ConversationKind, answer: &Value, time_field: &str) -> GithubPrConversationEntry {
    let at = answer[time_field].as_str().map(String::from).unwrap_or_else(now_iso);

    entry(kind, answer, &at)
}

/// Adds a comment to a pull request's conversation as the caller's own on GitHub. Whoever may edit
/// the project's issues may comment, on a closed or merged pull request too.
pub async fn comment_on_pull(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<CommentInput>) -> ApiResult<Json<GithubPrConversationEntry>> {
    let reader = user.clone();
    let stored = app.run(move |app| app.read(|connection| pull_for_action(connection, &reader, id))).await?;
    check_body(&input.body, Some("A comment needs some text"))?;

    let worker = app.clone();
    tokio::task::spawn_blocking(move || {
        let (client, login) = as_person(&worker, &user, &stored.repo)?;
        let full_name = &stored.repo.full_name;
        let path = format!("/repos/{full_name}/issues/{}/comments", stored.number);
        let comment = answered_as(&login, full_name, client.send_once("POST", &path, Some(&json!({ "body": input.body })))?)?;

        Ok(sent_entry(ConversationKind::Comment, &comment, "created_at"))
    })
    .await
    .map_err(|_| ApiError::internal("sending the comment was interrupted"))?
    .map(Json)
}

/// Sends a review of the commit the page showed, as the caller's own on GitHub, then takes it in
/// the way its `pull_request_review` webhook would: the pull request's review state and the
/// project's rules for an approval or a request for changes follow at once. A verdict on a pull
/// request that is not open, or on one the caller opened, is refused, and so is any review once
/// commits came after the one the page showed.
pub async fn review_pull(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<ReviewInput>) -> ApiResult<Json<GithubPrConversationEntry>> {
    let reader = user.clone();
    let stored = app.run(move |app| app.read(|connection| pull_for_action(connection, &reader, id))).await?;
    let event = input.event;

    check_body(
        &input.body,
        match event {
            ReviewEvent::Approve => None,
            ReviewEvent::RequestChanges => Some("A request for changes needs a few words on what to change"),
            ReviewEvent::Comment => Some("A review that neither approves nor asks for changes needs some text"),
        },
    )?;

    if event.is_verdict() && stored.state != "open" {
        return Err(ApiError::bad_request(NOT_OPEN));
    }

    let worker = app.clone();
    let person = user.clone();
    let (stored, pull, review) = tokio::task::spawn_blocking(move || -> ApiResult<(StoredPull, Value, Value)> {
        let (client, login) = as_person(&worker, &person, &stored.repo)?;
        refuse_own(event, stored.author.as_deref(), &login)?;

        // As GitHub has it now, not as stored: it may have been closed, or got commits, since.
        let full_name = stored.repo.full_name.clone();
        let path = format!("/repos/{full_name}/pulls/{}", stored.number);
        let pull = answered_as(&login, &full_name, client.send("GET", &path, None, &[])?)?;

        // Refused because what is stored lags behind GitHub: stored as GitHub has it, so that the
        // page shows it once reloaded. As a sync would store it, running no rule.
        let refuse = |error: ApiError| -> ApiResult<(StoredPull, Value, Value)> {
            record_pull(&worker, &person, &stored.repo, "synchronize", pull.clone())?;
            Err(error)
        };

        if event.is_verdict() && !is_open(&pull) {
            return refuse(ApiError::bad_request(NOT_OPEN));
        }

        refuse_own(event, pull["user"]["login"].as_str(), &login)?;
        let head = pull["head"]["sha"].as_str().map(String::from);

        if let (Some(seen), Some(head)) = (input.head_sha.as_deref(), head.as_deref()) {
            if seen != head {
                return refuse(ApiError::conflict(STALE_HEAD));
            }
        }

        let mut sent = json!({ "event": event.as_str() });

        if !input.body.trim().is_empty() {
            sent["body"] = json!(input.body);
        }

        if let Some(commit) = input.head_sha.or(head) {
            sent["commit_id"] = json!(commit);
        }

        let review = answered_as(&login, &full_name, client.send_once("POST", &format!("{path}/reviews"), Some(&sent))?)?;

        Ok((stored, pull, review))
    })
    .await
    .map_err(|_| ApiError::internal("sending the review was interrupted"))??;

    app.run(move |app| {
        let delivery =
            json!({ "action": "submitted", "repository": { "full_name": stored.repo.full_name }, "pull_request": pull, "review": review });
        let ingested = app.write(user.actor(), |tx| ingest(tx, user.org, "pull_request_review", &delivery))?;

        run_actions(app, CodeHost::Github, ingested.actions);

        Ok(sent_entry(review_kind(&review).unwrap_or(ConversationKind::Commented), &review, "submitted_at"))
    })
    .await
    .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_github_refused_with_is_said_with_its_details() {
        assert_eq!(said(&json!({ "message": "Validation Failed", "errors": ["Can not approve your own pull request"] })), "Validation Failed (Can not approve your own pull request)");
        assert_eq!(said(&json!({ "message": "Validation Failed", "errors": [{ "resource": "Issue", "message": "body is too long" }, "x"] })), "Validation Failed (body is too long; x)");
        assert_eq!(said(&json!({ "message": "Not Found" })), "Not Found");
        assert_eq!(said(&Value::Null), "no details");
    }

    #[test]
    fn only_a_verdict_on_ones_own_pull_request_is_refused() {
        assert!(refuse_own(ReviewEvent::Approve, Some("OctoCat"), "octocat").is_err(), "logins are compared without case");
        assert_eq!(refuse_own(ReviewEvent::RequestChanges, Some("octocat"), "octocat").unwrap_err().message, "You cannot request changes on your own pull request");
        assert!(refuse_own(ReviewEvent::Comment, Some("octocat"), "octocat").is_ok());
        assert!(refuse_own(ReviewEvent::Approve, Some("mona"), "octocat").is_ok());
        assert!(refuse_own(ReviewEvent::Approve, None, "octocat").is_ok(), "an author whose account is gone");
    }

    #[test]
    fn a_pull_request_is_open_only_when_github_says_so_and_it_is_not_merged() {
        assert!(is_open(&json!({ "state": "open", "merged": false, "merged_at": null })));
        assert!(!is_open(&json!({ "state": "closed", "merged": false })));
        assert!(!is_open(&json!({ "state": "closed", "merged": true, "merged_at": "2026-11-12T08:00:00Z" })));
        assert!(!is_open(&json!({ "state": "open", "merged_at": "2026-11-12T08:00:00Z" })));
    }

    #[test]
    fn a_summary_github_would_refuse_is_refused_here() {
        assert!(check_body("", None).is_ok(), "an approval needs no words");
        assert_eq!(check_body(" \n", Some("needs text")).unwrap_err().message, "needs text");
        assert!(check_body(&"é".repeat(MAX_BODY), Some("needs text")).is_ok(), "characters, not bytes");
        assert!(check_body(&"a".repeat(MAX_BODY + 1), None).is_err());
    }
}
