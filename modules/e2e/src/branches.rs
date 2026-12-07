//! The branches of a project's test repository, for picking the one whose tests are listed and
//! run. The module that connects the repository to the project lists them
//! (`App::repository_branches`: the GitHub module, through its App), so this module holds no
//! key of its own: when nobody can list them the ref is typed.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hub_app::access::project_access;
use hub_app::{ApiResult, App, AuthUser, RepositoryBranches};

use crate::settings;
use crate::types::{E2eBranch, E2eBranches};

pub fn routes() -> Router<App> {
    Router::new().route("/projects/{key}/branches", get(list_branches))
}

fn unavailable(reason: impl Into<String>) -> E2eBranches {
    E2eBranches { available: false, reason: Some(reason.into()), default_branch: None, branches: Vec::new(), truncated: false }
}

/// Every branch listed, the default one first and the others by name.
fn sorted(listed: RepositoryBranches) -> E2eBranches {
    let default_branch = listed.default_branch;
    let mut branches: Vec<E2eBranch> = listed.branches.into_iter().map(|branch| E2eBranch { name: branch.name, sha: branch.sha }).collect();

    branches.sort_by(|a, b| {
        let first = |branch: &E2eBranch| Some(&branch.name) != default_branch.as_ref();

        first(a).cmp(&first(b)).then_with(|| a.name.cmp(&b.name))
    });

    E2eBranches { available: true, reason: None, default_branch, branches, truncated: listed.truncated }
}

async fn list_branches(State(app): State<App>, user: AuthUser, Path(key): Path<String>) -> ApiResult<Json<E2eBranches>> {
    app.run_blocking(move |app| {
        let (project_id, repo) = app.read(|connection| {
            let access = project_access(connection, &user, &key)?;

            Ok((access.id, settings::load_with_project_repo(app, connection, access.id)?.repo_to_test().map(str::to_string)))
        })?;

        let Some(repo) = repo else { return Ok(unavailable("This project has no repository to test")) };

        // The read is over before GitHub is asked: nothing is held while it answers. Why the
        // branches cannot be listed is an answer for the page, not an error.
        Ok(match app.repository_branches(project_id, &repo) {
            Ok(Some(listed)) => sorted(listed),
            Ok(None) => unavailable(format!("{repo} is not connected to this project through the GitHub App, so its branches cannot be listed")),
            Err(error) => unavailable(error.message),
        })
    })
    .await
    .map(Json)
}

#[cfg(test)]
mod tests {
    use hub_app::RepositoryBranch;

    use super::*;

    #[test]
    fn the_default_branch_comes_first_and_the_others_by_name() {
        let branch = |name: &str| RepositoryBranch { name: name.to_string(), sha: "s".to_string() };
        let listed = RepositoryBranches {
            default_branch: Some("trunk".to_string()),
            branches: vec![branch("b"), branch("trunk"), branch("a")],
            truncated: false,
        };
        let names: Vec<String> = sorted(listed).branches.into_iter().map(|branch| branch.name).collect();

        assert_eq!(names, ["trunk", "a", "b"]);
    }
}
