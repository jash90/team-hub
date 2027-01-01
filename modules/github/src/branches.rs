//! The branches of a repository connected to a project, for other modules
//! (`Repositories::repository_branches`): a test job picks the ref it runs from them. GitHub is asked
//! with the token of an installation of the GitHub App that reaches the repository.

use hub_app::{ApiResult, App, RepositoryBranch, RepositoryBranches};
use hub_core::dev::CodeHost;
use hub_core::Id;

use crate::client::GithubClient;
use crate::model::project_repos;

const PER_PAGE: usize = 100;
/// At most this many pages are read: 3000 branches.
const MAX_PAGES: usize = 30;

/// None when `repo` is not one of the project's connected repositories on GitHub.
pub fn list(app: &App, project_id: Id, repo: &str) -> Option<ApiResult<RepositoryBranches>> {
    let wanted = repo.trim();
    let found = match app.read(|connection| project_repos(connection, project_id)) {
        Ok(repos) => repos.into_iter().find(|connected| connected.host == CodeHost::Github && connected.full_name.eq_ignore_ascii_case(wanted))?,
        Err(error) => return Some(Err(error)),
    };

    Some(read(app, &found))
}

fn read(app: &App, repo: &crate::model::GithubRepo) -> ApiResult<RepositoryBranches> {
    let client = GithubClient::for_repo(app, repo)?;
    let full_name = &repo.full_name;
    let default_branch = client.get(&format!("/repos/{full_name}"))?["default_branch"].as_str().map(String::from);
    let mut branches = Vec::new();
    let mut truncated = false;

    for page in 1..=MAX_PAGES {
        let listed = client.get(&format!("/repos/{full_name}/branches?per_page={PER_PAGE}&page={page}"))?.as_array().cloned().unwrap_or_default();
        let full = listed.len() == PER_PAGE;

        branches.extend(listed.iter().filter_map(|branch| {
            Some(RepositoryBranch { name: branch["name"].as_str()?.to_string(), sha: branch["commit"]["sha"].as_str()?.to_string() })
        }));

        if !full {
            break;
        }

        truncated = page == MAX_PAGES;
    }

    Ok(RepositoryBranches { default_branch, branches, truncated })
}
