//! The repositories folder of the settings (TEAM-119): the folder a person keeps their clones
//! in. A clone directly inside it whose `origin` is a repository connected to a project is
//! mapped to that project, unless the project has a clone of it mapped already, the person
//! removed that clone from the project before, or the folder holds several clones of it (the
//! person picks one of those they have not removed then, even when only one is left).

use std::collections::HashSet;
use std::path::Path;

use rayon::prelude::*;

use crate::error::CoreResult;
use crate::git;
use crate::model::RepoCandidates;

/// A clone found directly in the repositories folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderClone {
    /// As git writes its top folder: the form a mapping keeps its path in.
    pub path: String,
    pub remote_url: String,
}

/// Whether a folder of the repositories folder is a clone of its own: it has a `.git` folder.
/// A linked working tree, a submodule (both have a `.git` file) and a clone cut short by
/// *Clone…* (`<name>.unfinished`) are not.
fn is_own_clone(folder: &Path) -> bool {
    let name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();

    !name.starts_with('.') && !name.ends_with(".unfinished") && std::fs::symlink_metadata(folder.join(".git")).is_ok_and(|found| found.is_dir())
}

/// The clones directly in `folder` that have an `origin`, looked at side by side. Nothing
/// deeper is looked at.
pub fn clones_in(folder: &Path) -> CoreResult<Vec<FolderClone>> {
    let mut folders: Vec<_> = std::fs::read_dir(folder)?.flatten().map(|entry| entry.path()).filter(|path| path.is_dir() && is_own_clone(path)).collect();

    folders.sort();

    Ok(folders
        .into_par_iter()
        .filter_map(|path| {
            let remote_url = git::remote_url(&path).ok()?;
            let top = git::top_level(&path).ok()?;

            Some(FolderClone { path: top.to_string_lossy().into_owned(), remote_url })
        })
        .collect())
}

/// Whether *Clone…* cannot make `target`: something is there that is not an empty folder.
fn holds_something(target: &Path) -> bool {
    std::fs::symlink_metadata(target).is_ok_and(|found| !found.is_dir() || std::fs::read_dir(target).map_or(true, |mut entries| entries.next().is_some()))
}

/// The repositories of `connected` that *Clone…* cannot clone into `folder`, because the
/// folder it would make there, `<folder>/<name>`, is taken: by a clone the person removed
/// from the project, say.
pub fn taken(folder: &Path, connected: &[(String, Vec<String>)]) -> Vec<String> {
    let mut taken: Vec<String> = connected
        .iter()
        .flat_map(|(_, repositories)| repositories)
        .filter(|repository| holds_something(&folder.join(repository.rsplit('/').next().unwrap_or(repository))))
        .cloned()
        .collect();

    taken.sort();
    taken.dedup();
    taken
}

/// What a look into the folder comes to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// (project key, repository as the server lists it, path of its only clone).
    pub to_map: Vec<(String, String, String)>,
    pub candidates: Vec<RepoCandidates>,
}

/// `connected`: each project with the repositories connected to it on the server. `mapped`:
/// (project key, `owner/name` in lower case) of every repository a project has a clone mapped
/// of. `dismissed`: (project key, path) of each clone the person removed from a project.
pub fn plan(connected: &[(String, Vec<String>)], mapped: &HashSet<(String, String)>, dismissed: &HashSet<(String, String)>, clones: &[FolderClone]) -> Plan {
    let mut plan = Plan::default();

    for (project_key, repositories) in connected {
        for repository in repositories {
            if mapped.contains(&(project_key.clone(), repository.to_lowercase())) {
                continue;
            }

            let mut all: Vec<String> = clones.iter().filter(|clone| git::remote_matches(&clone.remote_url, repository)).map(|clone| clone.path.clone()).collect();

            all.sort();
            all.dedup();

            // Removing one of several clones does not choose another: the rest are offered.
            let several = all.len() > 1;
            let mut paths: Vec<String> = all.into_iter().filter(|path| !dismissed.contains(&(project_key.clone(), path.clone()))).collect();

            match paths.len() {
                0 => {}
                1 if !several => plan.to_map.push((project_key.clone(), repository.clone(), paths.remove(0))),
                _ => plan.candidates.push(RepoCandidates { project_key: project_key.clone(), github_repo: repository.clone(), paths }),
            }
        }
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clone(path: &str, remote_url: &str) -> FolderClone {
        FolderClone { path: path.to_string(), remote_url: remote_url.to_string() }
    }

    fn connected(entries: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        entries.iter().map(|(key, repos)| (key.to_string(), repos.iter().map(|repo| repo.to_string()).collect())).collect()
    }

    fn pairs(entries: &[(&str, &str)]) -> HashSet<(String, String)> {
        entries.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn every_form_of_a_github_address_finds_its_repository() {
        for url in [
            "https://github.com/Acme/Web.git",
            "https://github.com/acme/web",
            "https://github.com/acme/web/",
            "git@github.com:acme/web.git",
            "git@github.com:Acme/Web",
            "ssh://git@github.com/acme/web.git",
            "ssh://git@github.com/acme/web",
        ] {
            let plan = plan(&connected(&[("WEB", &["Acme/Web"])]), &HashSet::new(), &HashSet::new(), &[clone("/p/web", url)]);

            assert_eq!(plan.to_map, vec![("WEB".to_string(), "Acme/Web".to_string(), "/p/web".to_string())], "{url}");
        }

        for other in ["https://github.com/acme/web-old.git", "git@github.com:other/web.git", "https://github.com/acme"] {
            let plan = plan(&connected(&[("WEB", &["Acme/Web"])]), &HashSet::new(), &HashSet::new(), &[clone("/p/web", other)]);

            assert_eq!(plan, Plan::default(), "{other}");
        }
    }

    #[test]
    fn a_repository_mapped_already_is_left_alone() {
        let clones = [clone("/p/web", "git@github.com:acme/web.git"), clone("/p/api", "https://github.com/acme/api")];
        let plan = plan(&connected(&[("WEB", &["Acme/Web", "acme/api"])]), &pairs(&[("WEB", "acme/web")]), &HashSet::new(), &clones);

        assert_eq!(plan.to_map, vec![("WEB".to_string(), "acme/api".to_string(), "/p/api".to_string())]);
    }

    #[test]
    fn several_clones_of_one_repository_are_offered_not_guessed() {
        let clones = [clone("/p/web-2", "https://github.com/acme/web"), clone("/p/web", "git@github.com:acme/web.git")];
        let plan = plan(&connected(&[("WEB", &["Acme/Web"])]), &HashSet::new(), &HashSet::new(), &clones);

        assert!(plan.to_map.is_empty());
        assert_eq!(
            plan.candidates,
            vec![RepoCandidates { project_key: "WEB".into(), github_repo: "Acme/Web".into(), paths: vec!["/p/web".into(), "/p/web-2".into()] }]
        );
    }

    #[test]
    fn a_clone_the_person_removed_is_not_mapped_again_to_that_project() {
        let clones = [clone("/p/web", "https://github.com/acme/web")];
        let both = connected(&[("WEB", &["Acme/Web"]), ("SITE", &["acme/web"])]);
        let plan = plan(&both, &HashSet::new(), &pairs(&[("WEB", "/p/web")]), &clones);

        assert_eq!(plan.to_map, vec![("SITE".to_string(), "acme/web".to_string(), "/p/web".to_string())]);
    }

    #[test]
    fn removing_one_of_several_clones_offers_the_rest_instead_of_mapping_one() {
        let clones = [clone("/p/web", "https://github.com/acme/web"), clone("/p/web-2", "git@github.com:acme/web.git")];
        let plan = plan(&connected(&[("WEB", &["Acme/Web"])]), &HashSet::new(), &pairs(&[("WEB", "/p/web")]), &clones);

        assert!(plan.to_map.is_empty());
        assert_eq!(plan.candidates, vec![RepoCandidates { project_key: "WEB".into(), github_repo: "Acme/Web".into(), paths: vec!["/p/web-2".into()] }]);
    }

    #[test]
    fn a_repository_whose_folder_is_taken_cannot_be_cloned_into_the_folder() {
        let root = std::env::temp_dir().join(format!("hub-repos-taken-{}", crate::config::random_id()));

        std::fs::create_dir_all(root.join("Web/src")).unwrap();
        std::fs::create_dir_all(root.join("api")).unwrap();
        std::fs::write(root.join("notes"), "").unwrap();

        let both = connected(&[("WEB", &["Acme/Web", "acme/api", "acme/new", "acme/notes"]), ("SITE", &["Acme/Web"])]);

        // An empty folder is cloned into; a file of that name is in the way.
        assert_eq!(taken(&root, &both), ["Acme/Web", "acme/notes"]);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_a_folder_with_a_git_folder_of_its_own_counts() {
        let root = std::env::temp_dir().join(format!("hub-repos-folder-{}", crate::config::random_id()));

        for (name, git) in [("web", true), (".hidden", true), ("Web.unfinished", true), ("tree", false), ("plain", false)] {
            std::fs::create_dir_all(root.join(name)).unwrap();

            if git {
                std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
            }
        }

        std::fs::write(root.join("tree/.git"), "gitdir: /elsewhere/.git/worktrees/tree\n").unwrap();

        let own: Vec<_> = ["web", ".hidden", "Web.unfinished", "tree", "plain"].into_iter().filter(|name| is_own_clone(&root.join(name))).collect();

        assert_eq!(own, ["web"]);

        let _ = std::fs::remove_dir_all(root);
    }
}
