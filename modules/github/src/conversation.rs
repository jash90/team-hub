//! A pull request's conversation: its comments and its reviews, read from GitHub when its page
//! asks for them. Nothing of it is stored. Comments on lines of the diff are not part of it, and
//! neither are comments hidden on GitHub (as spam, abuse, off-topic, outdated and the like).

use axum::extract::{Path, State};
use axum::Json;
use hub_app::access::project_access_by_id;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use serde_json::Value;

use crate::client::GithubClient;
use crate::ingest::normalize_time;
use crate::link::linked_login;
use crate::model::{ConversationKind, GithubPrConversation, GithubPrConversationEntry};
use crate::routes::pull_for_reading;

/// Pages of 100 read of each list: 300 comments and 300 reviews.
const PAGES: u32 = 3;

/// Every item of a list GitHub pages, oldest first, as far as `PAGES` reach; true when there
/// is more after them.
type Listed = (Vec<Value>, bool);

impl GithubClient {
    fn listed(&self, path: &str) -> ApiResult<Listed> {
        let mut items = Vec::new();

        for page in 1..=PAGES {
            let listed = self.get_conditional(&format!("{path}?per_page=100&page={page}"))?;
            let listed = listed.as_array().cloned().unwrap_or_default();
            let last = listed.len() < 100;
            items.extend(listed);

            if last {
                return Ok((items, false));
            }
        }

        // Every page was full: the one item after them says whether there is more.
        let after = self.get_conditional(&format!("{path}?per_page=1&page={}", PAGES * 100 + 1))?;

        Ok((items, after.as_array().is_some_and(|after| !after.is_empty())))
    }

    /// The comments of pull request `number`'s conversation, which GitHub keeps as the comments
    /// of its issue, oldest first.
    pub fn issue_comments(&self, full_name: &str, number: i64) -> ApiResult<Listed> {
        self.listed(&format!("/repos/{full_name}/issues/{number}/comments"))
    }

    /// Every review of pull request `number` with its summary, oldest first; not only the
    /// verdict that counts now, which `sync_repo` reads.
    pub fn pull_reviews(&self, full_name: &str, number: i64) -> ApiResult<Listed> {
        self.listed(&format!("/repos/{full_name}/pulls/{number}/reviews"))
    }
}

pub(crate) fn entry(kind: ConversationKind, item: &Value, at: &str) -> GithubPrConversationEntry {
    GithubPrConversationEntry {
        kind,
        author: item["user"]["login"].as_str().map(String::from),
        avatar_url: item["user"]["avatar_url"].as_str().map(String::from),
        body: item["body"].as_str().unwrap_or_default().to_string(),
        at: normalize_time(at),
        url: item["html_url"].as_str().map(String::from),
    }
}

/// What a review says, or nothing for one that is not part of the conversation: a review still
/// pending (only its author sees it, and it has not been sent), and one that only holds comments
/// on lines of the diff, with no summary of its own.
pub(crate) fn review_kind(review: &Value) -> Option<ConversationKind> {
    let kind = match review["state"].as_str()? {
        "APPROVED" => ConversationKind::Approved,
        "CHANGES_REQUESTED" => ConversationKind::ChangesRequested,
        "DISMISSED" => ConversationKind::Dismissed,
        "COMMENTED" if !review["body"].as_str().unwrap_or_default().trim().is_empty() => ConversationKind::Commented,
        _ => return None,
    };

    Some(kind)
}

/// When the last item of `items` that has one was written: of a list read only in part, what was
/// said after it is not known.
fn last_at(items: &[Value], field: &str) -> Option<String> {
    items.iter().rev().find_map(|item| item[field].as_str()).map(normalize_time)
}

/// The comments and reviews as one conversation, oldest first. A list GitHub did not give is
/// left out and `error` says why; the other one is shown anyway. When a list was read only in
/// part, what the other says after the last item read is left out too, so the conversation shown
/// is its oldest part with no gap in it.
pub fn conversation(comments: ApiResult<Listed>, reviews: ApiResult<Listed>) -> GithubPrConversation {
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut error = None;
    let mut read_up_to = Vec::new();

    match comments {
        Ok((comments, more)) => {
            truncated |= more;
            read_up_to.extend(last_at(&comments, "created_at").filter(|_| more));
            // A comment hidden on GitHub has `minimized` set; one GitHub says nothing about is not hidden.
            entries.extend(
                comments
                    .iter()
                    .filter(|comment| comment["minimized"].is_null())
                    .filter_map(|comment| Some(entry(ConversationKind::Comment, comment, comment["created_at"].as_str()?))),
            );
        }
        Err(refused) => error = Some(refused.message),
    }

    match reviews {
        Ok((reviews, more)) => {
            truncated |= more;
            read_up_to.extend(last_at(&reviews, "submitted_at").filter(|_| more));
            entries.extend(reviews.iter().filter_map(|review| Some(entry(review_kind(review)?, review, review["submitted_at"].as_str()?))));
        }
        Err(refused) => error = error.or(Some(refused.message)),
    }

    // Stable: what GitHub lists at the same second keeps its order.
    entries.sort_by(|a, b| a.at.cmp(&b.at));

    if let Some(up_to) = read_up_to.into_iter().min() {
        entries.retain(|entry| entry.at <= up_to);
    }

    GithubPrConversation { entries, truncated, error, can_reply: false, login: None }
}

/// What has been said on a pull request: its comments and its reviews with their summaries,
/// oldest first, read from GitHub for whoever sees the project of its repository. Its own call,
/// so the rest of the page does not wait for it. When GitHub cannot be asked (no installation
/// reaches the repository, unreachable), the answer says why in `error` instead of failing. It
/// also says whether the caller may answer from here, and as which GitHub account
/// (`crate::replies`).
pub async fn pull_conversation(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> ApiResult<Json<GithubPrConversation>> {
    let (repo, number, can_reply, login) = app
        .run(move |app| {
            app.read(|connection| {
                let (repo, number) = pull_for_reading(connection, &user, id)?;
                let can_reply = project_access_by_id(connection, &user, repo.project_id)?.require_edit().is_ok();

                Ok((repo, number, can_reply, linked_login(connection, user.id)?))
            })
        })
        .await?;
    let worker = app.clone();

    tokio::task::spawn_blocking(move || match GithubClient::for_repo(&worker, &repo) {
        Ok(client) => conversation(client.issue_comments(&repo.full_name, number), client.pull_reviews(&repo.full_name, number)),
        Err(error) => conversation(Err(error.clone()), Err(error)),
    })
    .await
    .map_err(|_| ApiError::internal("reading the pull request was interrupted"))
    .map(|read| Json(GithubPrConversation { can_reply, login, ..read }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn kinds(conversation: &GithubPrConversation) -> Vec<(ConversationKind, &str)> {
        conversation.entries.iter().map(|entry| (entry.kind, entry.body.as_str())).collect()
    }

    #[test]
    fn comments_and_reviews_are_one_conversation_in_the_order_they_were_written() {
        let comments = vec![
            json!({ "user": { "login": "a" }, "body": "first", "created_at": "2026-11-12T08:00:00Z" }),
            json!({ "user": { "login": "b" }, "body": "third", "created_at": "2026-11-12T10:00:00+01:00" }),
        ];
        let reviews = vec![
            json!({ "user": { "login": "c" }, "state": "CHANGES_REQUESTED", "body": "second", "submitted_at": "2026-11-12T08:30:00Z" }),
            json!({ "user": { "login": "c" }, "state": "APPROVED", "body": "", "submitted_at": "2026-11-12T09:30:00Z" }),
            json!({ "user": { "login": "d" }, "state": "COMMENTED", "body": "", "submitted_at": "2026-11-12T09:40:00Z" }),
            json!({ "user": { "login": "e" }, "state": "COMMENTED", "body": "Looks fine overall", "submitted_at": "2026-11-12T09:45:00Z" }),
            json!({ "user": { "login": "e" }, "state": "COMMENTED", "body": "  \n", "submitted_at": "2026-11-12T09:50:00Z" }),
            json!({ "user": { "login": "d" }, "state": "PENDING", "body": "not sent yet" }),
            json!({ "user": null, "state": "DISMISSED", "body": "gone", "submitted_at": "2026-11-12T11:00:00Z" }),
        ];
        let read = conversation(Ok((comments, false)), Ok((reviews, false)));

        assert_eq!(
            kinds(&read),
            [
                (ConversationKind::Comment, "first"),
                (ConversationKind::ChangesRequested, "second"),
                (ConversationKind::Comment, "third"),
                (ConversationKind::Approved, ""),
                (ConversationKind::Commented, "Looks fine overall"),
                (ConversationKind::Dismissed, "gone"),
            ],
            "a verdict without words stays, a summary without a verdict stays, a review of only line comments (or blanks) and a pending one do not"
        );
        assert_eq!(read.entries[2].at, "2026-11-12T09:00:00.000Z", "10:00 at +01:00 comes before 09:30 in UTC");
        assert_eq!(read.entries[5].author, None, "a deleted account");
        assert_eq!((read.truncated, read.error), (false, None));
    }

    #[test]
    fn a_list_github_did_not_give_is_said_and_the_other_is_shown() {
        let comments = vec![json!({ "user": { "login": "a" }, "body": "kept", "created_at": "2026-11-12T08:00:00Z" })];
        let read = conversation(Ok((comments, true)), Err(ApiError::upstream("GitHub is unreachable")));

        assert_eq!(kinds(&read), [(ConversationKind::Comment, "kept")]);
        assert_eq!((read.truncated, read.error.as_deref()), (true, Some("GitHub is unreachable")));

        let reviews = vec![json!({ "user": { "login": "c" }, "state": "APPROVED", "body": "", "submitted_at": "2026-11-12T09:00:00Z" })];
        let read = conversation(Err(ApiError::upstream("comments down")), Ok((reviews, false)));
        assert_eq!(kinds(&read), [(ConversationKind::Approved, "")]);
        assert_eq!(read.error.as_deref(), Some("comments down"));

        let read = conversation(Err(ApiError::upstream("comments down")), Err(ApiError::upstream("reviews down")));
        assert_eq!((read.entries.len(), read.error.as_deref()), (0, Some("comments down")), "of two failures the first is said");
    }

    #[test]
    fn a_comment_hidden_on_github_is_left_out() {
        let comments = vec![
            json!({ "user": { "login": "a" }, "body": "spam", "created_at": "2026-11-12T08:00:00Z", "minimized": { "reason": "spam" } }),
            json!({ "user": { "login": "a" }, "body": "outdated", "created_at": "2026-11-12T08:10:00Z", "minimized": { "reason": null } }),
            json!({ "user": { "login": "b" }, "body": "shown", "created_at": "2026-11-12T08:20:00Z", "minimized": null }),
            json!({ "user": { "login": "c" }, "body": "also shown", "created_at": "2026-11-12T08:30:00Z" }),
        ];
        let read = conversation(Ok((comments, false)), Ok((Vec::new(), false)));

        assert_eq!(kinds(&read), [(ConversationKind::Comment, "shown"), (ConversationKind::Comment, "also shown")]);
    }

    #[test]
    fn of_a_list_read_in_part_nothing_said_after_its_last_item_is_shown() {
        let comments = || {
            vec![
                json!({ "user": { "login": "a" }, "body": "early", "created_at": "2026-11-12T08:00:00Z" }),
                json!({ "user": { "login": "a" }, "body": "last read", "created_at": "2026-11-12T10:00:00Z" }),
            ]
        };
        let reviews = || {
            vec![
                json!({ "user": { "login": "c" }, "state": "CHANGES_REQUESTED", "body": "before", "submitted_at": "2026-11-12T09:00:00Z" }),
                json!({ "user": { "login": "d" }, "state": "COMMENTED", "body": "", "submitted_at": "2026-11-12T09:30:00Z" }),
                json!({ "user": { "login": "d" }, "state": "PENDING", "body": "not sent yet" }),
                json!({ "user": { "login": "c" }, "state": "APPROVED", "body": "after", "submitted_at": "2026-11-12T11:00:00Z" }),
            ]
        };

        let comments_cut = conversation(Ok((comments(), true)), Ok((reviews(), false)));
        assert_eq!(
            kinds(&comments_cut),
            [(ConversationKind::Comment, "early"), (ConversationKind::ChangesRequested, "before"), (ConversationKind::Comment, "last read")],
            "the approval may come after comments that were not read"
        );
        assert!(comments_cut.truncated);

        let reviews_cut = conversation(Ok((comments(), false)), Ok((reviews()[..3].to_vec(), true)));
        assert_eq!(
            kinds(&reviews_cut),
            [(ConversationKind::Comment, "early"), (ConversationKind::ChangesRequested, "before")],
            "the last review read with a time counts, even one that is not shown"
        );

        let both_cut = conversation(Ok((comments(), true)), Ok((reviews()[..1].to_vec(), true)));
        assert_eq!(kinds(&both_cut), [(ConversationKind::Comment, "early"), (ConversationKind::ChangesRequested, "before")], "the earlier of the two");
    }
}
