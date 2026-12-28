//! What is kept of GitLab's answers: only what team-hub stores or decides by. The rest of an answer is
//! skipped while it is read, so that a read of a big project holds little more than it stores.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserializer, Error, SeqAccess, Visitor};
use serde::Deserialize;

/// More than a page of GitLab's has: a hundred are asked for.
const PAGE_ITEMS: usize = 1000;

/// One page of a list. A small item takes far more room here than in the answer, so a page with more of
/// them than GitLab would send is not taken.
pub struct Page<T>(pub Vec<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Page<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Items<T> {
            type Value = Page<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                write!(formatter, "a list of at most {PAGE_ITEMS}")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();

                while let Some(item) = list.next_element()? {
                    if items.len() == PAGE_ITEMS {
                        return Err(A::Error::custom("too many items on one page"));
                    }

                    items.push(item);
                }

                Ok(Page(items))
            }
        }

        deserializer.deserialize_seq(Items(PhantomData))
    }
}

/// `GET /user`, and the author of a merge request.
#[derive(Deserialize)]
pub struct Account {
    pub username: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct Token {
    pub scopes: Option<Vec<String>>,
    pub expires_at: Option<String>,
}

#[derive(Deserialize)]
pub struct Project {
    pub id: i64,
    pub path_with_namespace: String,
    pub web_url: Option<String>,
    pub default_branch: Option<String>,
    pub empty_repo: Option<bool>,
    // Each part of a project has a level; the flag beside it is what older versions of GitLab send.
    merge_requests_access_level: Option<String>,
    merge_requests_enabled: Option<bool>,
    builds_access_level: Option<String>,
    jobs_enabled: Option<bool>,
    repository_access_level: Option<String>,
    repository_enabled: Option<bool>,
}

fn switched_on(level: &Option<String>, flag: Option<bool>) -> bool {
    match level {
        Some(level) => level != "disabled",
        None => flag != Some(false),
    }
}

impl Project {
    pub fn has_merge_requests(&self) -> bool {
        switched_on(&self.merge_requests_access_level, self.merge_requests_enabled)
    }

    pub fn has_pipelines(&self) -> bool {
        switched_on(&self.builds_access_level, self.jobs_enabled)
    }

    pub fn has_repository(&self) -> bool {
        switched_on(&self.repository_access_level, self.repository_enabled)
    }
}

#[derive(Deserialize)]
pub struct MergeRequest {
    pub iid: i64,
    pub title: Option<String>,
    pub description: Option<String>,
    pub state: Option<String>,
    #[serde(default)]
    pub draft: bool,
    pub author: Option<Account>,
    pub source_branch: Option<String>,
    pub sha: Option<String>,
    pub target_branch: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
    /// Only when it is asked for alone.
    pub head_pipeline: Option<Pipeline>,
}

#[derive(Deserialize)]
pub struct Pipeline {
    pub status: Option<String>,
    pub sha: Option<String>,
    #[serde(rename = "ref")]
    pub of: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct Approvals {
    pub approved_by: Option<Vec<Approval>>,
}

#[derive(Deserialize)]
pub struct Approval {
    pub approved_at: Option<String>,
}

#[derive(Deserialize)]
pub struct Reviewer {
    pub state: Option<String>,
}

#[derive(Deserialize)]
pub struct Branch {
    pub name: String,
    pub commit: Head,
}

#[derive(Deserialize)]
pub struct Head {
    pub id: String,
    pub committed_date: Option<String>,
}

#[derive(Deserialize)]
pub struct Commit {
    pub id: String,
    pub message: Option<String>,
    pub author_name: Option<String>,
    pub author_email: Option<String>,
    pub authored_date: Option<String>,
    /// Unlike the other date, it changes when the commit is written anew, by a rebase.
    pub committed_date: Option<String>,
}

/// A webhook of a project. GitLab never answers with its tokens.
#[derive(Deserialize)]
pub struct Hook {
    pub id: i64,
    pub url: Option<String>,
    /// `executable`, or how it stopped after failures.
    pub alert_status: Option<String>,
    #[serde(default)]
    pub signing_token_present: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_has_no_more_items_than_gitlab_sends() {
        let page = |items: usize| serde_json::from_str::<Page<Reviewer>>(&format!("[{}]", vec!["{}"; items].join(",")));

        assert_eq!(page(PAGE_ITEMS).unwrap().0.len(), PAGE_ITEMS);
        assert!(page(PAGE_ITEMS + 1).is_err());
        assert!(serde_json::from_str::<Page<Reviewer>>(r#"{"message":"403 Forbidden"}"#).is_err());
    }

    #[test]
    fn a_part_of_a_project_is_on_unless_gitlab_says_otherwise() {
        let project = |parts: &str| serde_json::from_str::<Project>(&format!(r#"{{"id":7,"path_with_namespace":"acme/web"{parts}}}"#)).unwrap();

        assert!(project("").has_merge_requests());
        assert!(project(r#","merge_requests_access_level":"private","merge_requests_enabled":false"#).has_merge_requests());
        assert!(!project(r#","merge_requests_access_level":"disabled","merge_requests_enabled":true"#).has_merge_requests());
        assert!(!project(r#","jobs_enabled":false"#).has_pipelines());
        assert!(!project(r#","repository_access_level":"disabled""#).has_repository());
    }
}
