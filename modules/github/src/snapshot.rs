//! Read a single commit without exposing the installation token or following repository symlinks.
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use hub_app::module::RepositorySnapshot;
use hub_app::{ApiError, ApiResult, App, AuthUser};
use hub_core::Id;
use serde_json::{json, Value};

use crate::app::{as_app, reaching_installation};
use crate::client::{api_url, GithubClient};

const MAX_FILE: usize = 128 * 1024;
const MAX_TOTAL: usize = 512 * 1024;

fn refused() -> ApiError {
    ApiError::bad_request("Choose small, non-sensitive text files from the connected branch")
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && path.split('/').all(|part| {
            let lower = part.to_ascii_lowercase();
            !part.is_empty()
                && !part.starts_with('.')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"._- @+()[]".contains(&c))
                && !["secret", "credential", "password", "private_key", "id_rsa", "id_ed25519", "keystore"].iter().any(|word| lower.contains(word))
                && !matches!(lower.rsplit('.').next(), Some("env" | "pem" | "key" | "p12" | "pfx" | "jks" | "kdbx" | "tfstate"))
        })
}

fn sha(value: &Value) -> ApiResult<&str> {
    value.as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(refused)
}

pub(super) fn read(app: &App, user: &AuthUser, project: Id, repo: &str, branch: &str, paths: &[String]) -> ApiResult<Option<RepositorySnapshot>> {
    if paths.len() > 12 || paths.iter().any(|path| !safe_path(path)) {
        return Err(refused());
    }
    with_commit(app, user, project, repo, branch, |commit, client, repo| {
        if paths.is_empty() {
            return Ok((commit.into(), Vec::new()));
        }
        let client = client()?;
        files(commit, paths, |path| client.get(&format!("/repos/{repo}/git/{path}")))
    })
}

pub(super) fn source_paths(app: &App, user: &AuthUser, project: Id, repo: &str, branch: &str) -> ApiResult<Option<(String, Vec<String>)>> {
    with_commit(app, user, project, repo, branch, |commit, client, repo| {
        let client = client()?;
        let tree = pinned_tree(commit, |path| client.get(&format!("/repos/{repo}/git/{path}")))?;
        Ok((commit.into(), candidates(tree["tree"].as_array().ok_or_else(refused)?)))
    })
}

fn with_commit<T>(
    app: &App,
    user: &AuthUser,
    project: Id,
    repo: &str,
    branch: &str,
    read: impl FnOnce(&str, &dyn Fn() -> ApiResult<GithubClient>, &str) -> ApiResult<T>,
) -> ApiResult<Option<T>> {
    let repo = repo.trim();
    let Some((installation, name)) = app.read(|db| reaching_installation(db, project, repo))? else { return Ok(None) };
    if !crate::routes::valid_branch_name(branch)
        || branch.split('/').any(|p| p.is_empty() || p == ".")
        || !repo.split('/').all(|p| !matches!(p, "" | "." | "..") && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    {
        return Err(refused());
    }

    // Resolving a ref requires Contents read. An installation alone never grants a user access.
    let grant =
        crate::link::user_token(app, user.id)?.ok_or_else(|| ApiError::forbidden("Link a GitHub account with read access to this repository"))?;
    let person = GithubClient::for_user(app, user.id, grant.token)?;
    let reference = person.get(&format!("/repos/{repo}/git/ref/heads/{branch}"))?;
    if reference["ref"] != format!("refs/heads/{branch}") || reference["object"]["type"] != "commit" {
        return Err(refused());
    }
    let commit = sha(&reference["object"]["sha"])?;
    let client = || {
        let body = json!({"repositories":[name], "permissions":{"contents":"read"}});
        let answer = as_app(app)?.request("POST", &format!("/app/installations/{installation}/access_tokens"), Some(&body))?;
        let token =
            answer["token"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| ApiError::upstream("GitHub did not hand out an installation token"))?;
        Ok(GithubClient::new(api_url(app)?, Some(token.to_string()), &app.config.outbound))
    };
    read(commit, &client, repo).map(Some)
}

// Resolve only regular blobs from a pinned Git tree. GitHub's Contents API can follow symlinks.
fn pinned_tree(commit: &str, get: impl Fn(&str) -> ApiResult<Value>) -> ApiResult<Value> {
    let revision = get(&format!("commits/{commit}"))?;
    let tree_sha = sha(&revision["tree"]["sha"])?;
    let tree = get(&format!("trees/{tree_sha}?recursive=1"))?;
    if tree["truncated"] != false {
        return Err(refused());
    }
    Ok(tree)
}

fn regular_size(entry: &Value) -> Option<usize> {
    if entry["type"] != "blob" || !matches!(entry["mode"].as_str(), Some("100644" | "100755")) {
        return None;
    }
    entry["size"].as_u64().filter(|n| *n <= MAX_FILE as u64).map(|size| size as usize)
}

fn candidates(entries: &[Value]) -> Vec<String> {
    let mut budget = MAX_TOTAL;
    let mut paths = Vec::new();
    for entry in entries {
        let Some(path) = entry["path"].as_str() else { continue };
        if regular_size(entry).is_none() || !safe_path(path) {
            continue;
        }
        if paths.len() == 5000 || path.len() > budget {
            break;
        }
        budget -= path.len();
        paths.push(path.to_owned());
    }
    paths
}

fn files(commit: &str, paths: &[String], get: impl Fn(&str) -> ApiResult<Value>) -> ApiResult<RepositorySnapshot> {
    let tree = pinned_tree(commit, &get)?;
    let entries = tree["tree"].as_array().ok_or_else(refused)?;
    let mut budget = MAX_TOTAL;
    let mut result = Vec::new();
    for path in paths {
        let entry = entries.iter().find(|e| e["path"].as_str() == Some(path.as_str())).ok_or_else(refused)?;
        let size = regular_size(entry).filter(|n| *n <= budget).ok_or_else(refused)?;
        let blob = get(&format!("blobs/{}", sha(&entry["sha"])?))?;
        let text = decode(&blob, size)?;
        budget -= text.len();
        result.push((path.clone(), text));
    }
    Ok((commit.into(), result))
}

fn decode(blob: &Value, size: usize) -> ApiResult<String> {
    let data = blob["content"].as_str().filter(|s| s.len() <= MAX_FILE * 2).ok_or_else(refused)?;
    if blob["encoding"] != "base64" {
        return Err(refused());
    }
    let bytes = STANDARD.decode(data.replace(['\n', '\r'], "")).map_err(|_| refused())?;
    let text = String::from_utf8(bytes).map_err(|_| refused())?;
    let lower = text.to_ascii_lowercase();
    if text.len() != size
        || text.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        || ["private key-----", "github_pat_", "ghp_", "ghs_", "gho_", "ghu_", "ghr_", "bearer ", "xoxb-"].iter().any(|key| lower.contains(key))
        || lower
            .split(|b: char| !b.is_ascii_alphanumeric() && b != '-' && b != '_')
            .any(|word| word.len() >= 16 && (word.starts_with("sk-") || word.starts_with("akia")))
        || lower.lines().any(|line| {
            let Some((key, _)) = line.split_once(['=', ':']) else { return false };
            ["password", "secret", "api_key", "apikey", "access_token", "private_key"].iter().any(|name| key.contains(name))
        })
    {
        return Err(refused());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_regular_source_paths_are_accepted() {
        for path in
            ["../doc", "/src/mod.rs", "src/./doc", ".git/config", "x/.env.local", "keys/private.pem", "credentials.json", "x\\y", "x%2fy", "a//b"]
        {
            assert!(!safe_path(path), "{path}");
        }
        assert!(safe_path("src/routes/[id]/task-page.tsx"));
    }

    #[test]
    fn listing_omits_sensitive_oversized_and_non_regular_entries_and_limits_paths() {
        let file = |path: &str, mode: &str, size: usize| json!({"path":path,"type":"blob","mode":mode,"size":size});
        let entries = [
            file("task.ts", "100644", 8),
            file(".env", "100644", 1),
            file("link", "120000", 8),
            file("large.rs", "100644", MAX_FILE + 1),
            file("run.sh", "100755", 20),
        ];
        assert_eq!(candidates(&entries), ["task.ts", "run.sh"]);
        assert_eq!(candidates(&vec![entries[0].clone(); 5001]).len(), 5000);
        let long = file(&"a".repeat(512), "100644", 8);
        assert_eq!(candidates(&vec![long; 2000]).len(), MAX_TOTAL / 512);
    }

    #[test]
    fn incomplete_trees_are_not_presented_as_complete() {
        let tree = "a".repeat(40);
        let response = pinned_tree("commit", |path| {
            if path == "commits/commit" {
                return Ok(json!({"tree":{"sha":tree}}));
            }
            Ok(json!({"truncated":true,"tree":[]}))
        });
        assert!(response.is_err());
    }

    fn encoded(text: &[u8]) -> Value {
        json!({"encoding":"base64","content":STANDARD.encode(text)})
    }

    #[test]
    fn binary_files_and_credential_material_never_reach_the_snapshot() {
        for text in ["abc\0", "-----BEGIN RSA PRIVATE KEY-----", "API_KEY = 'value'", "ghp_example", "sk-1234567890123456789"] {
            assert!(decode(&encoded(text.as_bytes()), text.len()).is_err());
        }
        assert!(decode(&encoded(&[255]), 1).is_err());
        assert!(decode(&encoded(b"text"), 3).is_err());
    }

    #[test]
    fn pinned_tree_allows_only_regular_files_and_checks_size_before_downloading() {
        let commit = "a".repeat(40);
        let tree = "b".repeat(40);
        let blob = "c".repeat(40);
        let read = |mode: &str, size: usize| {
            files(&commit, &["task-file".into()], |path| {
                if path == format!("commits/{commit}") {
                    return Ok(json!({"tree":{"sha":tree}}));
                }
                if path == format!("trees/{tree}?recursive=1") {
                    return Ok(json!({"truncated":false,"tree":[{"path":"task-file","type":"blob","mode":mode,"size":size,"sha":blob}]}));
                }
                assert_eq!(mode, "100644");
                assert_eq!(size, 4);
                assert_eq!(path, format!("blobs/{blob}"));
                Ok(encoded(b"text"))
            })
        };
        assert_eq!(read("100644", 4).unwrap(), (commit.clone(), vec![("task-file".into(), "text".into())]));
        assert!(read("120000", 4).is_err());
        assert!(read("100644", MAX_FILE + 1).is_err());
    }
}
