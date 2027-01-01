//! Files team-hub wrote itself, committed on a new branch of a connected repository and opened as a
//! pull request (`Repositories::open_files_pull_request`): the e2e tests made from an exploration
//! (TEAM-30). Through GitHub's Git database, with nothing cloned: a tree on top of the parent's, a
//! commit of it, a branch at that commit, and the pull request. In the person's name with the
//! account they linked, else with the GitHub App's installation that reaches the repository; for a
//! confined session (`FilesPullRequest::confined`) in their name only where one does.

use hub_app::{ApiError, ApiResult, App, FilesPullRequest, OpenedFilesPullRequest};
use hub_core::dev::CodeHost;
use hub_core::Id;
use serde_json::{json, Value};

use crate::client::{as_person_fits, refused, GithubClient};
use crate::model::project_repos;

/// GitHub took the pull request but its answer did not say which: it is open. The e2e module
/// (`scenarios::OPENED_UNSAID`) recognises this text, and does not open it again (TEAM-63).
const OPENED_UNSAID: &str = "GitHub did not say which pull request it opened";

/// None when `request.repo` is not one of the project's connected repositories.
pub fn open(app: &App, project_id: Id, request: &FilesPullRequest) -> Option<ApiResult<OpenedFilesPullRequest>> {
    let wanted = request.repo.trim();
    let found = match app.read(|connection| project_repos(connection, project_id)) {
        Ok(repos) => repos.into_iter().find(|connected| connected.host == CodeHost::Github && connected.full_name.eq_ignore_ascii_case(wanted))?,
        Err(error) => return Some(Err(error)),
    };

    Some(open_in(app, &found, request))
}

fn open_in(app: &App, repo: &crate::model::GithubRepo, request: &FilesPullRequest) -> ApiResult<OpenedFilesPullRequest> {
    if request.files.is_empty() {
        return Err(ApiError::bad_request("A pull request of files needs at least one file"));
    }

    // The person's own account when they linked one: GitHub refusing it is the answer.
    let linked = match request.as_user {
        Some(user_id) if as_person_fits(app, request.confined, repo)? => app.user_token(user_id)?.map(|token| (user_id, token.token)),
        _ => None,
    };
    let as_user = linked.is_some();
    let client = match linked {
        Some((user_id, token)) => GithubClient::for_user(app, user_id, token)?,
        None => GithubClient::for_repo(app, repo)?,
    };
    let full_name = &repo.full_name;
    let parent = client.get(&format!("/repos/{full_name}/git/commits/{}", request.parent))?;
    let base_tree = parent["tree"]["sha"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not say which tree the commit has"))?;
    let entries: Vec<Value> =
        request.files.iter().map(|(path, text)| json!({ "path": path, "mode": "100644", "type": "blob", "content": text })).collect();
    let tree = client.request("POST", &format!("/repos/{full_name}/git/trees"), Some(&json!({ "base_tree": base_tree, "tree": entries })))?;
    let tree_sha = tree["sha"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not say which tree it made"))?;
    let commit = client.request(
        "POST",
        &format!("/repos/{full_name}/git/commits"),
        Some(&json!({ "message": request.message, "tree": tree_sha, "parents": [request.parent] })),
    )?;
    let commit_sha = commit["sha"].as_str().ok_or_else(|| ApiError::upstream("GitHub did not say which commit it made"))?;
    let content = Content { commit: commit_sha, tree: tree_sha, parent: &request.parent };
    let branch = make_branch(&client, full_name, &content, &[&request.branch, &request.fallback_branch])?;
    let base = match request.base.as_deref().map(str::trim).filter(|base| !base.is_empty()) {
        Some(base) => base.to_string(),
        None => repo.default_branch.clone(),
    };
    // Asked once: a pull request GitHub may have opened is not asked for again. GitHub not taking
    // the call (a used-up rate limit, a rejected token) leaves the branch, as no call to remove
    // it would go through either: the next attempt takes it (`left_behind`).
    let pulls = format!("/repos/{full_name}/pulls");
    let answer = client.send_once("POST", &pulls, Some(&json!({ "title": request.title, "body": request.body, "head": branch, "base": base, "draft": false })))?;

    if let Err(error) = refused("POST", &pulls, &answer) {
        // Refused outright (a 4xx): no pull request, so no branch left behind, and a later attempt
        // can take its name. On anything else the pull request may exist, and its branch stays.
        if (400..500).contains(&answer.status) {
            if let Err(left) = client.send_once("DELETE", &format!("/repos/{full_name}/git/refs/heads/{branch}"), None) {
                tracing::warn!("the branch {branch} of {full_name} could not be removed: {}", left.message);
            }
        }

        return Err(error);
    }

    let opened = answer.body;
    let number = opened["number"].as_i64().ok_or_else(|| ApiError::upstream(OPENED_UNSAID))?;
    let url = opened["html_url"].as_str().map(String::from).unwrap_or_else(|| format!("https://github.com/{full_name}/pull/{number}"));

    Ok(OpenedFilesPullRequest { number, url, branch, as_user })
}

/// What a new branch is to hold: `commit`, of `tree` on `parent`.
struct Content<'a> {
    commit: &'a str,
    tree: &'a str,
    parent: &'a str,
}

/// What an answer to making a branch means: GitHub answers 422 for a branch that exists, but also
/// for any other validation it fails, so a 422 is a taken name only when the branch is there.
#[derive(Debug, PartialEq)]
enum Made {
    Made,
    /// At this commit.
    Taken(String),
    Refused,
}

fn made(status: u16, head: impl FnOnce() -> Option<String>) -> Made {
    match status {
        200..=299 => Made::Made,
        422 => head().map_or(Made::Refused, Made::Taken),
        _ => Made::Refused,
    }
}

/// Whether `commit`, as GitHub describes it, holds `tree` on `parent` alone.
fn holds(commit: &Value, tree: &str, parent: &str) -> bool {
    commit["tree"]["sha"] == tree && commit["parents"].as_array().is_some_and(|parents| parents.len() == 1 && parents[0]["sha"] == parent)
}

/// Whether the taken branch `name`, at `head`, is one an earlier attempt made for the same files
/// and left without a pull request: GitHub refused it, or never took the call (a used-up rate
/// limit, a rejected token), and the branch could not be removed then. GitHub makes a new commit
/// each time, so it is the same tree on the same parent, not the same commit.
fn left_behind(client: &GithubClient, full_name: &str, name: &str, head: &str, content: &Content) -> ApiResult<bool> {
    if !holds(&client.get(&format!("/repos/{full_name}/git/commits/{head}"))?, content.tree, content.parent) {
        return Ok(false);
    }

    let owner = full_name.split('/').next().unwrap_or_default();
    let pulls = client.get(&format!("/repos/{full_name}/pulls?head={owner}:{name}&state=all&per_page=1"))?;

    Ok(pulls.as_array().is_some_and(Vec::is_empty))
}

/// The first of `names` that is free, made at `content.commit`, or that an earlier attempt left
/// with these files and no pull request (`left_behind`), taken as it is: trying again neither
/// leaves that branch behind nor runs out of names.
fn make_branch(client: &GithubClient, full_name: &str, content: &Content, names: &[&str]) -> ApiResult<String> {
    let path = format!("/repos/{full_name}/git/refs");

    for name in names {
        let answer = client.send_once("POST", &path, Some(&json!({ "ref": format!("refs/heads/{name}"), "sha": content.commit })))?;
        let head = || {
            let found = client.send_once("GET", &format!("/repos/{full_name}/git/ref/heads/{name}"), None).ok().filter(|found| found.status == 200)?;

            found.body["object"]["sha"].as_str().map(String::from)
        };

        match made(answer.status, head) {
            Made::Made => return Ok(name.to_string()),
            Made::Taken(head) if left_behind(client, full_name, name, &head, content)? => return Ok(name.to_string()),
            Made::Taken(_) => continue,
            Made::Refused => {
                let status = answer.status;
                let message = answer.body.get("message").and_then(Value::as_str).unwrap_or("no details");

                let method = "POST";

                return Err(ApiError::upstream(format!("GitHub answered {status} to {method} {path}: {message}")));
            }
        }
    }

    Err(ApiError::conflict(format!("The branches {} exist already in {full_name}", names.join(" and "))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_opened_without_its_number_says_so_in_the_words_the_e2e_module_recognises() {
        assert_eq!(OPENED_UNSAID, "GitHub did not say which pull request it opened");
    }

    #[test]
    fn a_422_is_a_taken_name_only_when_the_branch_is_there() {
        assert_eq!(made(201, || unreachable!("a branch that was made is not looked for")), Made::Made);
        assert_eq!(made(422, || Some("c1".to_string())), Made::Taken("c1".to_string()));
        // Validation failed, or the endpoint was spammed: GitHub's own answer is the error.
        assert_eq!(made(422, || None), Made::Refused);
        assert_eq!(made(403, || Some("c1".to_string())), Made::Refused);
    }

    #[test]
    fn a_commit_holds_the_files_only_with_the_same_tree_on_the_same_parent_alone() {
        let commit = |tree: &str, parents: &[&str]| json!({ "tree": { "sha": tree }, "parents": parents.iter().map(|sha| json!({ "sha": sha })).collect::<Vec<_>>() });

        assert!(holds(&commit("t", &["p"]), "t", "p"));
        assert!(!holds(&commit("other", &["p"]), "t", "p"));
        assert!(!holds(&commit("t", &["other"]), "t", "p"));
        assert!(!holds(&commit("t", &["p", "q"]), "t", "p"));
        assert!(!holds(&json!({}), "t", "p"));
    }
}
