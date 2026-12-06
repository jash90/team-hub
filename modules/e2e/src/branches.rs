//! The branches of a project's test repository, for picking the one whose tests are listed and
//! run. GitHub is asked with the person's own key (`github_token`, the one a shared runner
//! clones their jobs with), so this module needs no other: without the key the ref is typed.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::app::get_setting;
use hub_app::services::personal_keys;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use serde_json::Value;

use crate::jobs::GITHUB_TOKEN_KEY;
use crate::settings;
use crate::types::{E2eBranch, E2eBranches};

/// Where GitHub's API is: an instance setting, so tests and GitHub Enterprise can point elsewhere.
pub const API_URL_SETTING: &str = "e2e:github_api_url";
const DEFAULT_API_URL: &str = "https://api.github.com";
const PER_PAGE: usize = 100;
/// At most this many pages are read: 3000 branches.
const MAX_PAGES: usize = 30;

pub fn routes() -> Router<App> {
    Router::new().route("/projects/{key}/branches", get(list_branches))
}

fn unavailable(reason: impl Into<String>) -> E2eBranches {
    E2eBranches { available: false, reason: Some(reason.into()), default_branch: None, branches: Vec::new(), truncated: false }
}

/// The address the token may be sent to: HTTPS, or this machine.
fn api_url(text: Option<String>) -> ApiResult<String> {
    let url = text.unwrap_or_else(|| DEFAULT_API_URL.to_string());
    let url = url.trim().trim_end_matches('/');
    let local = ["http://127.0.0.1", "http://localhost"].iter().any(|prefix| url == *prefix || url.starts_with(&format!("{prefix}:")));

    match url.starts_with("https://") || local {
        true => Ok(url.to_string()),
        false => Err(ApiError::internal(format!("{API_URL_SETTING} must start with https://"))),
    }
}

/// What GitHub said, or why it could not be asked. A refusal is an answer for the page, not an error.
enum Answer {
    Value(Value),
    NotFound,
    Refused(String),
}

fn get_json(agent: &ureq::Agent, url: &str, token: &str) -> ApiResult<Answer> {
    let mut response = agent
        .get(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", "team-hub")
        .call()
        .map_err(|error| ApiError::upstream(format!("GitHub is unreachable: {error}")))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();

    Ok(match status {
        200..=299 => Answer::Value(serde_json::from_str(&text).unwrap_or(Value::Null)),
        404 => Answer::NotFound,
        401 => Answer::Refused("GitHub rejected your GitHub token".to_string()),
        403 | 429 => Answer::Refused("GitHub refused the request: the token cannot read this repository, or the rate limit is reached".to_string()),
        _ => return Err(ApiError::upstream(format!("GitHub answered {status} when its branches were listed"))),
    })
}

/// Every branch of `repo` (`owner/name`), the default one first and the others by name.
pub fn fetch(api: &str, token: &str, repo: &str) -> ApiResult<E2eBranches> {
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build();
    let agent = ureq::Agent::new_with_config(config);
    let missing = || unavailable(format!("GitHub does not show {repo} to your GitHub token"));

    let default_branch = match get_json(&agent, &format!("{api}/repos/{repo}"), token)? {
        Answer::Value(value) => value["default_branch"].as_str().map(String::from),
        Answer::NotFound => return Ok(missing()),
        Answer::Refused(reason) => return Ok(unavailable(reason)),
    };

    let mut branches = Vec::new();
    let mut truncated = false;

    for page in 1..=MAX_PAGES {
        let listed = match get_json(&agent, &format!("{api}/repos/{repo}/branches?per_page={PER_PAGE}&page={page}"), token)? {
            Answer::Value(value) => value.as_array().cloned().unwrap_or_default(),
            Answer::NotFound => return Ok(missing()),
            Answer::Refused(reason) => return Ok(unavailable(reason)),
        };
        let full = listed.len() == PER_PAGE;

        branches.extend(
            listed.iter().filter_map(|branch| {
                Some(E2eBranch { name: branch["name"].as_str()?.to_string(), sha: branch["commit"]["sha"].as_str()?.to_string() })
            }),
        );

        if !full {
            break;
        }

        truncated = page == MAX_PAGES;
    }

    branches.sort_by(|a, b| {
        let first = |branch: &E2eBranch| Some(&branch.name) != default_branch.as_ref();

        first(a).cmp(&first(b)).then_with(|| a.name.cmp(&b.name))
    });

    Ok(E2eBranches { available: true, reason: None, default_branch, branches, truncated })
}

async fn list_branches(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> ApiResult<Json<E2eBranches>> {
    app.run(move |app| {
        let (repo, token, api) = app.read(|connection| {
            let access = project_access(connection, &user, &key)?;

            Ok((
                settings::load_with_project_repo(app, connection, access.id)?.repo_to_test().map(str::to_string),
                personal_keys::reveal(app, connection, user.id, GITHUB_TOKEN_KEY)?,
                get_setting::<String>(connection, API_URL_SETTING)?,
            ))
        })?;

        let Some(repo) = repo else { return Ok(unavailable("This project has no repository to test")) };
        let Some(token) = token else {
            return Ok(unavailable("Add your GitHub token (Settings → My keys) to pick from the repository’s branches"));
        };

        // The read is over before GitHub is asked: nothing is held while it answers.
        fetch(&api_url(api)?, &token, &repo)
    })
    .await
    .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_only_to_https_or_this_machine() {
        assert_eq!(api_url(None).unwrap(), "https://api.github.com");
        assert_eq!(api_url(Some("http://127.0.0.1:9000/".into())).unwrap(), "http://127.0.0.1:9000");
        assert!(api_url(Some("http://example.com".into())).is_err());
    }
}
