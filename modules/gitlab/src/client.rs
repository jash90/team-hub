//! Requests to the GitLab of one organization, through its REST API (version 4). They read, but for those
//! that make, try and remove team-hub's own webhook in a connected project.
//!
//! The token goes with every request, so a request leaves only for the address an owner entered: through
//! `Outbound::agent`, following no redirect, and going to the next page of a list only when it is under the
//! same address.
//!
//! What answers there is whatever an owner entered, so a read has limits (`Limits`): of the bytes it takes
//! and of its time.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::time::{Duration, Instant};

use hub_app::outbound::{self, Outbound};
use hub_app::{ApiError, ApiResult};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use url::{Host, Url};

use crate::answers::{Account, Approvals, Branch, Commit, Hook, MergeRequest, Page, Pipeline, Project, Reviewer, Token};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ANSWER_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PAGES: usize = 100;
const PAGE_SIZE: &str = "100";
/// How many questions that can wait GitLab may fail to answer in one read, before it is asked no more of them.
const MAX_FAILURES: usize = 5;
/// How long to wait when GitLab is asked too often and does not say.
const DEFAULT_WAIT: Duration = Duration::from_secs(60);

pub const TOKEN_REJECTED: &str = "GitLab rejected the token: it is wrong, expired or revoked";
const NO_ACCESS: &str = "GitLab does not let the token read this; it needs the scope read_api and at least the role Reporter in the project";
const NOT_THERE: &str = "GitLab does not have this project, or does not show it to the token's account";
const REDIRECTED: &str = "GitLab sent the request on to another address, and team-hub does not follow it with the token; check the GitLab address";
const TOO_MUCH: &str = "GitLab sent more than team-hub reads at once; check the GitLab address";
const OTHER_PAGE: &str = "GitLab's list goes on at another address, and team-hub does not follow it with the token; check the GitLab address";

pub fn unreadable() -> ApiError {
    ApiError::upstream("GitLab sent an answer team-hub cannot read; check the GitLab address")
}

/// Why a request to GitLab brought nothing.
#[derive(Debug)]
pub enum Fault {
    /// 401. For a request about one project it need not mean the token itself.
    Rejected,
    /// 403.
    Forbidden,
    /// 404: not there, or not shown to the token.
    Missing,
    /// 400 or 422: GitLab does not take what it was sent.
    Refused(u16),
    /// GitLab asked to wait this long, which is longer than this read waits.
    Held(Duration),
    /// The time of this read is over.
    Late,
    /// The module was switched off, or the project or the connection went, while GitLab was being read.
    Stopped,
    Other(ApiError),
}

impl From<ApiError> for Fault {
    fn from(error: ApiError) -> Self {
        Self::Other(error)
    }
}

impl From<Fault> for ApiError {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Rejected => ApiError::upstream(TOKEN_REJECTED),
            Fault::Forbidden => ApiError::upstream(NO_ACCESS),
            Fault::Missing => ApiError::upstream(NOT_THERE),
            Fault::Refused(status) => ApiError::upstream(format!("GitLab answered with status {status}")),
            Fault::Held(_) => ApiError::upstream("GitLab is asked too often now and wants team-hub to wait; try again later"),
            Fault::Late => ApiError::upstream("GitLab answers too slowly, so nothing was read; team-hub tries again later"),
            Fault::Stopped => ApiError::conflict("GitLab was switched off or disconnected meanwhile, so nothing was read"),
            Fault::Other(error) => error,
        }
    }
}

/// What the reading of one GitLab may take, so that a slow, broken or hostile one costs the instance little.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Of all answers of one read together. Past half of it, a read leaves what can wait to the next one.
    pub bytes: u64,
    /// Of one read, and after which an organization's turn is over.
    pub time: Duration,
    /// The longest wait when GitLab says that it is asked too often.
    pub wait: Duration,
    /// How many organizations the timer reads side by side.
    pub at_once: usize,
}

impl Limits {
    /// Nobody waits for the answer.
    pub const LONG: Self = Self { bytes: 128 * 1024 * 1024, time: Duration::from_secs(300), wait: Duration::from_secs(120), at_once: 4 };
    /// Somebody does.
    pub const SHORT: Self = Self { time: Duration::from_secs(60), wait: Duration::from_secs(10), ..Self::LONG };
}

/// One request to GitLab.
enum Ask<'a> {
    Get,
    /// Without a body when there is none.
    Post(Option<&'a Value>),
    Delete,
}

pub struct Gitlab<'a> {
    agent: ureq::Agent,
    /// `https://gitlab.example.com/api/v4/`.
    api: Url,
    token: String,
    limits: Limits,
    until: Instant,
    /// The bytes of the answers so far.
    taken: Cell<u64>,
    /// GitLab asked to wait this long in the middle of a read; see `if_room`.
    held: Cell<Option<Duration>>,
    /// How many questions GitLab failed to answer in `if_room`, and why the first of them.
    failures: Cell<usize>,
    failure: RefCell<Option<String>>,
    /// Asked before every request: whether GitLab may still be read.
    go_on: &'a dyn Fn() -> ApiResult<bool>,
}

/// What became of a question that can wait; see `Gitlab::if_room`.
pub enum Answer<T> {
    Here(T),
    /// It was not asked, or there was no time to answer.
    Later,
    /// GitLab failed to answer it, for this reason.
    Failed(String),
}

impl<T> Answer<T> {
    pub fn map<U>(self, with: impl FnOnce(T) -> U) -> Answer<U> {
        match self {
            Self::Here(answer) => Answer::Here(with(answer)),
            Self::Later => Answer::Later,
            Self::Failed(reason) => Answer::Failed(reason),
        }
    }
}

/// A list read page by page.
pub struct Listed<T> {
    pub items: Vec<T>,
    pub pages: usize,
    /// Whether it was read to its end.
    pub complete: bool,
}

impl<T> Listed<T> {
    /// The list of a project that has none.
    pub fn none() -> Self {
        Self { items: Vec::new(), pages: 0, complete: true }
    }
}

/// The address of a GitLab as it is stored, without a trailing slash; GitLab may live under a path. Only
/// `https://` is taken, so that the token never crosses the network in the clear, and `http://` for this
/// machine.
pub fn clean_base_url(text: &str) -> ApiResult<String> {
    let malformed = || ApiError::bad_request("That does not look like a GitLab address, e.g. https://gitlab.com");
    let url = Url::parse(text.trim()).map_err(|_| malformed())?;
    let here = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(malformed()),
    };

    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(malformed());
    }

    if url.scheme() != "https" && !(url.scheme() == "http" && here) {
        return Err(ApiError::bad_request("The GitLab address must start with https://"));
    }

    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// The address of the next page in a `Link` header: `<https://…?page=2>; rel="next", <…>; rel="last"`.
fn next_page(link: &str) -> Option<&str> {
    link.split('<').skip(1).find_map(|part| {
        let (address, relation) = part.split_once('>')?;

        relation.contains("rel=\"next\"").then_some(address)
    })
}

impl<'a> Gitlab<'a> {
    pub fn new(base_url: &str, token: String, outbound: &Outbound, limits: Limits, go_on: &'a dyn Fn() -> ApiResult<bool>) -> ApiResult<Self> {
        let api = Url::parse(&format!("{base_url}/api/v4/")).map_err(|_| ApiError::internal("the stored GitLab address is not one"))?;
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(api.scheme() == "https")
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .user_agent("team-hub");

        Ok(Self {
            agent: outbound.agent(config),
            api,
            token,
            limits,
            until: Instant::now() + limits.time,
            taken: Cell::default(),
            held: Cell::default(),
            failures: Cell::default(),
            failure: RefCell::default(),
            go_on,
        })
    }

    /// `segments` under `/api/v4`, each written so that a slash in a branch's name stays part of it.
    fn url(&self, segments: &[&str], query: &[(&str, &str)]) -> Url {
        let mut url = self.api.clone();

        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }

        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }

        url
    }

    /// Asks what can wait for the next read. It is left to it when GitLab asked to wait, when this read has
    /// taken its time or half of its bytes (the other half is for the question that is asked last), when GitLab
    /// fails to answer, and once it failed to answer several others. That is no error, so what was read by then
    /// is stored. Only what concerns the whole connection is one: a rejected token, and `Stopped`.
    pub fn if_room<T>(&self, answer: impl FnOnce() -> Result<T, Fault>) -> Result<Answer<T>, Fault> {
        if self.held.get().is_some() || self.taken.get() > self.limits.bytes / 2 || self.failures.get() == MAX_FAILURES {
            return Ok(Answer::Later);
        }

        let fault = match answer() {
            Ok(answer) => return Ok(Answer::Here(answer)),
            Err(Fault::Rejected) if !self.rejects_token() => Fault::Forbidden,
            Err(fault) => fault,
        };

        match fault {
            Fault::Rejected | Fault::Stopped => Err(fault),
            Fault::Held(wait) => {
                self.held.set(Some(wait));
                Ok(Answer::Later)
            }
            Fault::Late => Ok(Answer::Later),
            fault => {
                let reason = ApiError::from(fault).message;
                self.failures.set(self.failures.get() + 1);
                self.failure.borrow_mut().get_or_insert_with(|| reason.clone());

                Ok(Answer::Failed(reason))
            }
        }
    }

    /// How long GitLab asked to wait where `if_room` answered nothing.
    pub fn held(&self) -> Option<Duration> {
        self.held.get()
    }

    /// Why GitLab failed to answer the first question it failed at in `if_room`.
    pub fn failure(&self) -> Option<String> {
        self.failure.borrow().clone()
    }

    /// Whether a 401 is about the token. GitLab also answers one where the token may not look.
    pub fn rejects_token(&self) -> bool {
        matches!(self.user(), Err(Fault::Rejected))
    }

    /// The answer, and the address of the next page when it is a list that goes on.
    fn send<T: DeserializeOwned>(&self, url: &Url) -> Result<(T, Option<Url>), Fault> {
        let (body, next) = self.ask(&Ask::Get, url)?;

        Ok((serde_json::from_slice(&body).map_err(|_| unreadable())?, next))
    }

    fn signed<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        request.header("Authorization", format!("Bearer {}", self.token)).header("Accept", "application/json")
    }

    fn ask(&self, ask: &Ask, url: &Url) -> Result<(Vec<u8>, Option<Url>), Fault> {
        loop {
            if !(self.go_on)()? {
                return Err(Fault::Stopped);
            }

            if Instant::now() >= self.until {
                return Err(Fault::Late);
            }

            let answer = match ask {
                Ask::Get => self.signed(self.agent.get(url.as_str())).call(),
                Ask::Post(Some(body)) => self.signed(self.agent.post(url.as_str())).send_json(body),
                Ask::Post(None) => self.signed(self.agent.post(url.as_str())).send_empty(),
                Ask::Delete => self.signed(self.agent.delete(url.as_str())).call(),
            };
            let mut response =
                answer.map_err(|error| outbound::refusal(&error).unwrap_or_else(|| ApiError::upstream(format!("Could not reach GitLab: {error}"))))?;
            let status = response.status().as_u16();
            let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok());

            match status {
                200..=299 => {
                    let next = header("link").and_then(next_page).map(|address| self.own(address)).transpose()?;
                    let left = self.limits.bytes.saturating_sub(self.taken.get());
                    let mut body = Vec::new();
                    let read = response.body_mut().with_config().limit(left.min(MAX_ANSWER_BYTES)).reader().read_to_end(&mut body);
                    // An answer that breaks off, or is too large, has been taken all the same.
                    self.taken.set(self.taken.get() + body.len() as u64);
                    read.map_err(|error| match ureq::Error::from(error) {
                        ureq::Error::BodyExceedsLimit(_) => ApiError::upstream(TOO_MUCH),
                        _ => unreadable(),
                    })?;

                    return Ok((body, next));
                }
                300..=399 => return Err(ApiError::upstream(REDIRECTED).into()),
                401 => return Err(Fault::Rejected),
                403 => return Err(Fault::Forbidden),
                404 => return Err(Fault::Missing),
                400 | 422 => return Err(Fault::Refused(status)),
                429 | 503 => {
                    let asked = header("retry-after").and_then(|value| value.trim().parse().ok()).map(Duration::from_secs);
                    let wait = match (status, asked) {
                        // Never at once again, also when it says so.
                        (_, Some(asked)) => asked.max(Duration::from_secs(1)),
                        (429, None) => DEFAULT_WAIT,
                        _ => return Err(ApiError::upstream(format!("GitLab answered with status {status}")).into()),
                    };

                    if wait > self.limits.wait || Instant::now() + wait >= self.until {
                        return Err(Fault::Held(wait));
                    }

                    std::thread::sleep(wait);
                }
                other => return Err(ApiError::upstream(format!("GitLab answered with status {other}")).into()),
            }
        }
    }

    /// The address of a next page, when it is one of this GitLab's API.
    fn own(&self, address: &str) -> Result<Url, Fault> {
        Url::parse(address)
            .ok()
            .filter(|url| url.origin() == self.api.origin() && url.path().starts_with(self.api.path()) && url.username().is_empty() && url.password().is_none())
            .ok_or_else(|| ApiError::upstream(OTHER_PAGE).into())
    }

    fn one<T: DeserializeOwned>(&self, segments: &[&str]) -> Result<T, Fault> {
        self.send(&self.url(segments, &[])).map(|(answer, _)| answer)
    }

    /// The first `max_pages` of a list. All of them or none, unless `rest_can_wait`: then only the first one
    /// is needed.
    fn list<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        max_pages: usize,
        rest_can_wait: bool,
    ) -> Result<Listed<T>, Fault> {
        let mut url = self.url(segments, query);
        url.query_pairs_mut().append_pair("per_page", PAGE_SIZE);
        let mut listed = Listed { items: Vec::new(), pages: 0, complete: false };

        while listed.pages < max_pages {
            let answer = match rest_can_wait && listed.pages > 0 {
                true => self.if_room(|| self.send(&url))?,
                false => Answer::Here(self.send(&url)?),
            };
            let Answer::Here((Page(items), next)) = answer else { break };
            listed.items.extend(items);
            listed.pages += 1;

            match next {
                Some(next) => url = next,
                None => {
                    listed.complete = true;
                    break;
                }
            }
        }

        Ok(listed)
    }

    /// The account the token belongs to.
    pub fn user(&self) -> Result<Account, Fault> {
        self.one(&["user"])
    }

    /// The token itself: `scopes` and `expires_at`. Documented for personal access tokens; that a group's or
    /// a project's token may ask the same of itself is an assumption, so a refusal means "not known".
    pub fn token(&self) -> Result<Token, Fault> {
        self.one(&["personal_access_tokens", "self"])
    }

    pub fn project(&self, id: i64) -> Result<Project, Fault> {
        self.one(&["projects", &id.to_string()])
    }

    /// The projects the token's account is a member of, with `search` in their path; the first hundred, the
    /// ones worked on last first.
    pub fn projects(&self, search: &str) -> Result<Vec<Project>, Fault> {
        let mut query = vec![("membership", "true"), ("simple", "true"), ("archived", "false"), ("order_by", "last_activity_at")];

        if !search.is_empty() {
            query.extend([("search", search), ("search_namespaces", "true")]);
        }

        Ok(self.list(&["projects"], &query, 1, false)?.items)
    }

    /// The merge requests of a project, the ones changed last first: all, or those changed since `after`, or
    /// until `before`; both count in. The list ends early when there is no room for all of it.
    pub fn merge_requests(&self, id: i64, after: Option<&str>, before: Option<&str>) -> Result<Listed<MergeRequest>, Fault> {
        let mut query = vec![("scope", "all"), ("state", "all"), ("order_by", "updated_at"), ("sort", "desc")];
        query.extend(after.map(|after| ("updated_after", after)));
        query.extend(before.map(|before| ("updated_before", before)));

        self.list(&["projects", &id.to_string(), "merge_requests"], &query, MAX_PAGES, true)
    }

    /// One merge request; unlike in the list, with its `head_pipeline`.
    pub fn merge_request(&self, id: i64, number: i64) -> Result<MergeRequest, Fault> {
        self.one(&["projects", &id.to_string(), "merge_requests", &number.to_string()])
    }

    pub fn approvals(&self, id: i64, number: i64) -> Result<Approvals, Fault> {
        self.one(&["projects", &id.to_string(), "merge_requests", &number.to_string(), "approvals"])
    }

    pub fn reviewers(&self, id: i64, number: i64) -> Result<Vec<Reviewer>, Fault> {
        Ok(self.list(&["projects", &id.to_string(), "merge_requests", &number.to_string(), "reviewers"], &[], 1, false)?.items)
    }

    /// The pipelines changed after `since`, the ones changed last first.
    pub fn pipelines(&self, id: i64, since: &str) -> Result<Vec<Pipeline>, Fault> {
        let query = [("updated_after", since), ("order_by", "updated_at"), ("sort", "desc")];

        Ok(self.list(&["projects", &id.to_string(), "pipelines"], &query, MAX_PAGES, false)?.items)
    }

    pub fn branches(&self, id: i64) -> Result<Listed<Branch>, Fault> {
        self.list(&["projects", &id.to_string(), "repository", "branches"], &[], MAX_PAGES, false)
    }

    pub fn branch(&self, id: i64, name: &str) -> Result<Branch, Fault> {
        self.one(&["projects", &id.to_string(), "repository", "branches", name])
    }

    /// Commits, newest first: of every branch (`range` none) or of a range `from..to`.
    pub fn commits(&self, id: i64, range: Option<&str>, since: Option<&str>, max_pages: usize) -> Result<Vec<Commit>, Fault> {
        let mut query = vec![range.map_or(("all", "true"), |range| ("ref_name", range))];
        query.extend(since.map(|since| ("since", since)));

        Ok(self.list(&["projects", &id.to_string(), "repository", "commits"], &query, max_pages, false)?.items)
    }

    /// The webhooks of a project, also those others made. Only a Maintainer's token may see them.
    pub fn hooks(&self, id: i64) -> Result<Vec<Hook>, Fault> {
        Ok(self.list(&["projects", &id.to_string(), "hooks"], &[], MAX_PAGES, false)?.items)
    }

    /// Makes a webhook that sends what happens to branches, merge requests and pipelines to `url`. GitLab
    /// signs with `signing_token` since version 19.0; an older one leaves it out of its answer and only sends
    /// `token` along.
    pub fn create_hook(&self, id: i64, url: &str, signing_token: &str, token: &str) -> Result<Hook, Fault> {
        let hook = json!({
            "url": url,
            "name": "team-hub",
            "signing_token": signing_token,
            "token": token,
            "push_events": true,
            "merge_requests_events": true,
            "pipeline_events": true,
            "enable_ssl_verification": true,
        });
        let (answer, _) = self.ask(&Ask::Post(Some(&hook)), &self.url(&["projects", &id.to_string(), "hooks"], &[]))?;

        Ok(serde_json::from_slice(&answer).map_err(|_| unreadable())?)
    }

    /// Has GitLab send something through a webhook now, also through one it stopped using after failures. It
    /// answers `Refused` when that did not arrive; versions before 16.11 cannot do it (`Missing`).
    pub fn try_hook(&self, id: i64, hook: i64) -> Result<(), Fault> {
        let url = self.url(&["projects", &id.to_string(), "hooks", &hook.to_string(), "test", "push_events"], &[]);

        self.ask(&Ask::Post(None), &url).map(|_| ())
    }

    pub fn delete_hook(&self, id: i64, hook: i64) -> Result<(), Fault> {
        match self.ask(&Ask::Delete, &self.url(&["projects", &id.to_string(), "hooks", &hook.to_string()], &[])) {
            // Somebody was faster.
            Ok(_) | Err(Fault::Missing) => Ok(()),
            Err(fault) => Err(fault),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_kept_in_one_form_and_never_without_encryption() {
        for (text, clean) in [
            ("https://gitlab.com", "https://gitlab.com"),
            (" https://GitLab.Example.com:443/ ", "https://gitlab.example.com"),
            ("https://example.com/gitlab/", "https://example.com/gitlab"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://localhost:8080/", "http://localhost:8080"),
        ] {
            assert_eq!(clean_base_url(text).unwrap(), clean, "{text}");
        }

        for text in [
            "",
            "gitlab.com",
            "http://gitlab.com",
            "ftp://gitlab.com",
            "https://user:password@gitlab.com",
            "https://gitlab.com?x=1",
            "https://gitlab.com#x",
            "https://",
        ] {
            assert!(clean_base_url(text).is_err(), "{text}");
        }
    }

    #[test]
    fn the_next_page_is_found_among_the_links() {
        let link = r#"<https://gitlab.com/api/v4/projects?page=1>; rel="prev", <https://gitlab.com/api/v4/projects?page=3>; rel="next", <https://gitlab.com/api/v4/projects?page=9>; rel="last""#;

        assert_eq!(next_page(link), Some("https://gitlab.com/api/v4/projects?page=3"));
        assert_eq!(next_page(r#"<https://gitlab.com/api/v4/projects?a=1,2&page=2>; rel="next""#), Some("https://gitlab.com/api/v4/projects?a=1,2&page=2"));
        assert_eq!(next_page(r#"<https://gitlab.com/api/v4/projects?page=1>; rel="first""#), None);
        assert_eq!(next_page(""), None);
    }

    #[test]
    fn a_page_is_followed_only_under_the_same_address() {
        let go_on = || Ok(true);
        let gitlab = Gitlab::new("https://example.com/gitlab", "t".into(), &Outbound::for_tests(), Limits::SHORT, &go_on).unwrap();

        assert!(gitlab.own("https://example.com/gitlab/api/v4/projects?page=2").is_ok());
        for address in [
            "https://other.example.com/gitlab/api/v4/projects?page=2",
            "http://example.com/gitlab/api/v4/projects?page=2",
            "https://example.com:8443/gitlab/api/v4/projects?page=2",
            "https://example.com/api/v4/projects?page=2",
            "https://example.com/gitlab/api/v4/../../../other?page=2",
            "https://example.com@other.example.com/gitlab/api/v4/projects",
            "https://x@example.com/gitlab/api/v4/projects",
            "/gitlab/api/v4/projects?page=2",
        ] {
            assert!(matches!(gitlab.own(address), Err(Fault::Other(_))), "{address}");
        }
    }

    #[test]
    fn a_branch_with_slashes_is_one_part_of_the_path() {
        let go_on = || Ok(true);
        let gitlab = Gitlab::new("https://gitlab.com", "t".into(), &Outbound::for_tests(), Limits::SHORT, &go_on).unwrap();

        assert_eq!(
            gitlab.url(&["projects", "7", "repository", "branches", "feature/WEB-1 x"], &[]).as_str(),
            "https://gitlab.com/api/v4/projects/7/repository/branches/feature%2FWEB-1%20x"
        );
        assert_eq!(gitlab.url(&["projects"], &[("ref_name", "a..b")]).as_str(), "https://gitlab.com/api/v4/projects?ref_name=a..b");
    }
}
