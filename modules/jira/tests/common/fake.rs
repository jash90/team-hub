//! A stand-in for Jira on a port of this machine, in both flavours: Jira Cloud (REST v3,
//! ADF, `nextPageToken`, account ids) and Jira Server (REST v2, wiki markup, `startAt`,
//! user names, sprints as text). The tests use it, and `examples/fake_jira.rs` serves it
//! with a realistic project for trying the import by hand.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, LocalResult, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};

pub const POINTS_FIELD: &str = "customfield_10016";
pub const SPRINT_FIELD: &str = "customfield_10020";
/// The account behind the token.
pub const OWN: &str = "acc-own";
pub const EPIC_LINK_FIELD: &str = "customfield_10014";

/// A text in both of Jira's formats; the fake serves the one its flavour stores.
#[derive(Clone, Debug, Default)]
pub struct Text {
    pub adf: Value,
    pub wiki: String,
}

impl Text {
    /// Plain paragraphs, one per line.
    pub fn plain(text: &str) -> Self {
        let paragraphs: Vec<Value> = text
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(|line| json!({ "type": "paragraph", "content": [{ "type": "text", "text": line }] }))
            .collect();

        Self { adf: json!({ "type": "doc", "version": 1, "content": paragraphs }), wiki: text.replace('\n', "\n\n") }
    }

    pub fn new(adf: Value, wiki: &str) -> Self {
        Self { adf, wiki: wiki.to_string() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FakeUser {
    /// The account id on Cloud, the user name on Server.
    pub account: String,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct FakeSprint {
    pub id: i64,
    pub board: i64,
    pub name: String,
    /// `closed`, `active` or `future`.
    pub state: String,
    pub start: Option<String>,
    pub end: Option<String>,
    pub complete: Option<String>,
    pub goal: String,
}

#[derive(Clone, Debug, Default)]
pub struct FakeVersion {
    pub name: String,
    pub released: bool,
    pub archived: bool,
    pub start: Option<String>,
    pub release: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct FakeBoard {
    pub id: i64,
    pub name: String,
    pub scrum: bool,
    /// Status names per column, left to right.
    pub columns: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct FakeProject {
    pub key: String,
    pub name: String,
    pub description: String,
    pub lead: Option<String>,
    /// Name, whether it is a subtask type, whether it is the epic type.
    pub types: Vec<(String, bool, bool)>,
    /// Name and status category key (`new`, `indeterminate`, `done`), in the order Jira lists them.
    pub statuses: Vec<(String, String)>,
    pub components: Vec<String>,
    pub versions: Vec<FakeVersion>,
    pub boards: Vec<FakeBoard>,
    pub sprints: Vec<FakeSprint>,
}

#[derive(Clone, Debug, Default)]
pub struct FakeComment {
    pub id: i64,
    pub author: String,
    pub body: Text,
    pub created: String,
    pub updated: String,
}

#[derive(Clone, Debug, Default)]
pub struct FakeWorklog {
    pub id: i64,
    pub author: String,
    pub seconds: i64,
    pub started: String,
    pub comment: Option<Text>,
}

/// One changelog item: field, from (id), fromString, to (id), toString.
pub type FakeChange = (String, Option<String>, Option<String>, Option<String>, Option<String>);

#[derive(Clone, Debug, Default)]
pub struct FakeHistory {
    pub id: i64,
    pub author: String,
    pub created: String,
    pub items: Vec<FakeChange>,
}

#[derive(Clone, Debug, Default)]
pub struct FakeIssue {
    pub key: String,
    pub kind: String,
    pub status: String,
    pub priority: Option<String>,
    pub summary: String,
    pub description: Option<Text>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    pub labels: Vec<String>,
    pub components: Vec<String>,
    pub versions: Vec<String>,
    /// Ids of every sprint the issue has been in, oldest first.
    pub sprints: Vec<i64>,
    pub points: Option<f64>,
    pub due: Option<String>,
    pub estimate: Option<i64>,
    pub parent: Option<String>,
    pub created: String,
    pub updated: String,
    pub resolved: Option<String>,
    pub comments: Vec<FakeComment>,
    pub worklogs: Vec<FakeWorklog>,
    /// Link type name, whether this issue is the outward side, the other issue's key.
    pub links: Vec<(String, bool, String)>,
    /// File name and size.
    pub attachments: Vec<(String, i64)>,
    pub history: Vec<FakeHistory>,
}

/// A request, as `METHOD /path`, and what happens while it is being answered.
pub type Meanwhile = (String, Box<dyn FnOnce(&mut Upstream) + Send>);

/// One of the app's dynamic webhooks the fake keeps (TEAM-57).
#[derive(Debug, Clone, PartialEq)]
pub struct FakeWebhook {
    pub id: i64,
    pub url: String,
    pub jql: String,
    pub events: Vec<String>,
    pub expires: chrono::DateTime<chrono::Utc>,
}

/// Which bearer tokens the server takes, when another stand-in hands them out.
pub type Bearers = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub struct Upstream {
    pub cloud: bool,
    /// The only `Authorization` header the server accepts; anything else gets a 401.
    pub accepts: String,
    /// Served through Atlassian: only under this prefix (`/ex/jira/<cloud id>`), anything else
    /// is not found, and with a bearer token `bearers` takes instead of `accepts`.
    pub prefix: Option<String>,
    pub bearers: Option<Bearers>,
    /// The `Authorization` header of every request, in the order of `requests`.
    pub signed: Vec<String>,
    /// The most results the server returns at once, whatever the client asks for.
    pub page_size: usize,
    /// Whether the agile API exists (boards, sprints).
    pub agile: bool,
    /// How many comments, work logs and changelog entries a search result carries per issue;
    /// the rest must be asked for.
    pub embedded_comments: usize,
    pub embedded_worklogs: usize,
    pub embedded_history: usize,
    /// `total` of an embedded list says how many are on the page, as Atlassian describes it,
    /// not how many the issue has.
    pub no_totals: bool,
    /// Embedded lists come without `maxResults`.
    pub no_max_results: bool,
    /// Changed in Jira, but not in its search index yet, so a search does not find them.
    pub unindexed: Vec<String>,
    /// Answers to give the coming requests instead of the proper ones: status and `Retry-After`.
    pub failures: Vec<(u16, Option<u64>)>,
    /// The same, for the coming requests for one issue on its own only.
    pub issue_failures: Vec<(u16, Option<u64>)>,
    /// Every request, as `METHOD path?query`.
    pub requests: Vec<String>,
    /// Milliseconds every answer takes.
    pub delay: u64,
    pub base_url: String,
    pub users: Vec<FakeUser>,
    pub projects: Vec<FakeProject>,
    pub issues: Vec<FakeIssue>,
    /// Audit only.
    pub overrides: HashMap<String, Value>,
    /// Comments and work logs with a `visibility` object, and comments a service desk keeps
    /// from the customer (`jsdPublic: false`): by id.
    pub restricted: Vec<i64>,
    pub restricted_worklogs: Vec<i64>,
    pub internal_comments: Vec<i64>,
    pub hierarchy: HashMap<String, i64>,
    pub jql_shift_hours: i64,
    /// Parts of paths answered with 403; one that starts with a method and a space (`DELETE /x`)
    /// only for that method.
    pub forbidden: Vec<String>,
    /// The time zone of the account behind the token, as `/myself` names it (empty: Jira does
    /// not say). An absolute JQL date is read in it.
    pub time_zone: String,
    /// Seconds east of UTC of the offset Jira reads an absolute JQL date in when the account's
    /// zone is not named or is no zone of the list: the one it writes its timestamps with there.
    pub no_zone_offset_seconds: i64,
    /// Whether `serverInfo` says what time Jira has.
    pub server_time: bool,
    /// How far Jira's clock is ahead of this machine's (negative: behind it), and how much
    /// further it moves with every page a search is asked for (a run that takes long): a relative
    /// JQL date is read against it.
    pub clock_ahead: chrono::Duration,
    pub clock_step: chrono::Duration,
    /// Pages of searches asked for so far.
    pub searches: usize,
    /// Changed in Jira while an import runs, too late for its search: key, summary, and minutes
    /// ahead of Jira's clock then. Applied when a search is asked for a page other than its first;
    /// from then on the issues are `unindexed`, until the test says otherwise.
    pub changed_mid_run: Vec<(String, String, i64)>,
    /// Issues Jira sends without a key.
    pub keyless: Vec<String>,
    /// Every body of a change, in order: `METHOD path`, and what it said.
    pub writes: Vec<(String, Value)>,
    /// Changes whose path holds one of these are made, but the answer is lost. Each counts once.
    pub lost_answers: Vec<String>,
    /// Fields Jira refuses a value for.
    pub refused_fields: Vec<String>,
    /// Statuses no step of the workflow leads to.
    pub unreachable: Vec<String>,
    /// What somebody else does in Jira right after the next edit of an issue: key and summary.
    pub meddle: Option<(String, String)>,
    /// The references of the issues created through the API.
    pub references: HashMap<String, Value>,
    /// Descriptions of components and versions written through the API, by name.
    pub described: HashMap<String, String>,
    pub next_id: i64,
    /// Its projects are team-managed: the type of their boards says nothing.
    pub team_managed: bool,
    /// A field whose edits are answered with success and not made.
    pub deaf_to: Option<String>,
    /// The search does not know of any comments or work logs yet.
    pub search_lags: bool,
    /// The order of the issues, where it is not that of their numbers.
    pub order: Vec<String>,
    pub default_assignee: Option<String>,
    pub stubborn: Option<(String, String)>,
    pub down_after_lost: bool,
    /// The features of the boards that are on, as Jira names them.
    pub features: Vec<String>,
    /// The issues in the backlog of the boards, finished ones among them.
    pub backlog: Vec<String>,
    /// Boards' backlogs fail whoever asks in another language than English, or everybody.
    pub backlog_english_only: bool,
    pub backlog_down: bool,
    /// Moves between a board and its backlog are refused.
    pub immovable: bool,
    /// The backlog's listing ends after so many issues, whatever it says there are.
    pub backlog_cut: Option<usize>,
    /// What is answered instead of a board's backlog, and whether its features are answered with nothing.
    pub backlog_odd: Option<Value>,
    pub features_odd: bool,
    /// An issue put on a board starts over in its first column.
    pub starts_over: bool,
    /// A board somebody made from a filter that finds the project's issues.
    pub filter_board: bool,
    /// What happens once while a request is being answered: its method and path, and the work.
    pub meanwhile: Option<Meanwhile>,
    /// The app's dynamic webhooks (TEAM-57), and how many it may have: Jira allows an OAuth 2.0
    /// app 5 per user on a site.
    pub webhooks: Vec<FakeWebhook>,
    pub webhook_limit: usize,
    /// A webhook whose JQL filter holds one of these is refused with an error of Jira's.
    pub refused_filters: Vec<String>,
    /// Files are listed without their size.
    pub sizeless: bool,
    /// The next download of a file is answered with a redirect here instead.
    pub file_redirect: Option<String>,
}

impl Upstream {
    pub fn new(cloud: bool, accepts: &str) -> Self {
        Self {
            cloud,
            accepts: accepts.to_string(),
            prefix: None,
            bearers: None,
            signed: Vec::new(),
            page_size: 50,
            agile: true,
            embedded_comments: 1000,
            embedded_worklogs: 20,
            embedded_history: 100,
            no_max_results: false,
            unindexed: Vec::new(),
            failures: Vec::new(),
            issue_failures: Vec::new(),
            requests: Vec::new(),
            delay: 0,
            base_url: String::new(),
            users: Vec::new(),
            projects: Vec::new(),
            issues: Vec::new(),
            overrides: HashMap::new(),
            restricted: Vec::new(),
            restricted_worklogs: Vec::new(),
            internal_comments: Vec::new(),
            hierarchy: HashMap::new(),
            jql_shift_hours: 0,
            no_totals: false,
            forbidden: Vec::new(),
            time_zone: "Europe/Warsaw".to_string(),
            no_zone_offset_seconds: 3600,
            server_time: true,
            clock_ahead: chrono::Duration::zero(),
            clock_step: chrono::Duration::zero(),
            searches: 0,
            changed_mid_run: Vec::new(),
            keyless: Vec::new(),
            writes: Vec::new(),
            lost_answers: Vec::new(),
            refused_fields: Vec::new(),
            unreachable: Vec::new(),
            meddle: None,
            references: HashMap::new(),
            described: HashMap::new(),
            next_id: 70_000,
            team_managed: false,
            deaf_to: None,
            search_lags: false,
            order: Vec::new(),
            default_assignee: None,
            stubborn: None,
            down_after_lost: false,
            features: Vec::new(),
            backlog: Vec::new(),
            backlog_english_only: false,
            backlog_down: false,
            immovable: false,
            backlog_cut: None,
            backlog_odd: None,
            features_odd: false,
            starts_over: false,
            filter_board: false,
            meanwhile: None,
            webhooks: Vec::new(),
            webhook_limit: 5,
            refused_filters: Vec::new(),
            sizeless: false,
            file_redirect: None,
        }
    }

    pub fn issue(&mut self, key: &str) -> &mut FakeIssue {
        self.issues.iter_mut().find(|issue| issue.key == key).unwrap_or_else(|| panic!("the fake has no issue {key}"))
    }

    fn api(&self) -> &'static str {
        if self.cloud {
            "3"
        } else {
            "2"
        }
    }

    fn user(&self, account: &str) -> Value {
        if account == OWN {
            return json!({ "accountId": OWN, "displayName": "The token's owner", "active": true });
        }

        let Some(user) = self.users.iter().find(|user| user.account == account) else { return Value::Null };
        let mut value = if self.cloud {
            json!({ "accountId": user.account, "displayName": user.name, "active": true, "accountType": "atlassian" })
        } else {
            json!({ "name": user.account, "key": user.account, "displayName": user.name, "active": true })
        };

        if let Some(email) = &user.email {
            value["emailAddress"] = json!(email);
        }

        value
    }

    fn text(&self, text: &Text) -> Value {
        if self.cloud {
            text.adf.clone()
        } else {
            json!(text.wiki)
        }
    }

    fn status_id(&self, name: &str) -> String {
        let all: Vec<&str> = self.projects.iter().flat_map(|project| project.statuses.iter().map(|(name, _)| name.as_str())).collect();

        (10000 + all.iter().position(|known| *known == name).unwrap_or(999)).to_string()
    }

    fn status(&self, name: &str) -> Value {
        let category = self
            .projects
            .iter()
            .flat_map(|project| &project.statuses)
            .find(|(known, _)| known == name)
            .map_or("indeterminate", |(_, key)| key.as_str());
        let category_name = match category {
            "new" => "To Do",
            "done" => "Done",
            _ => "In Progress",
        };

        json!({ "id": self.status_id(name), "name": name, "statusCategory": { "id": 2, "key": category, "name": category_name } })
    }

    fn sprint(&self, id: i64) -> Option<&FakeSprint> {
        self.projects.iter().flat_map(|project| &project.sprints).find(|sprint| sprint.id == id)
    }

    fn sprint_value(&self, sprint: &FakeSprint) -> Value {
        if self.cloud {
            json!({
                "id": sprint.id, "name": sprint.name, "state": sprint.state, "boardId": sprint.board, "goal": sprint.goal,
                "startDate": sprint.start, "endDate": sprint.end, "completeDate": sprint.complete,
            })
        } else {
            let date = |date: &Option<String>| date.clone().unwrap_or_else(|| "<null>".to_string());

            json!(format!(
                "com.atlassian.greenhopper.service.sprint.Sprint@1f2e3d[id={},rapidViewId={},state={},name={},goal={},startDate={},endDate={},completeDate={},sequence={}]",
                sprint.id,
                sprint.board,
                sprint.state.to_uppercase(),
                sprint.name,
                sprint.goal,
                date(&sprint.start),
                date(&sprint.end),
                date(&sprint.complete),
                sprint.id
            ))
        }
    }

    fn project_of(&self, key: &str) -> Option<&FakeProject> {
        self.projects.iter().find(|project| key.starts_with(&format!("{}-", project.key)))
    }

    fn comment(&self, key: &str, comment: &FakeComment) -> Value {
        json!({
            "self": format!("{}/rest/api/{}/issue/{key}/comment/{}", self.base_url, self.api(), comment.id),
            "id": comment.id.to_string(),
            "author": self.user(&comment.author),
            "body": self.text(&comment.body),
            "created": comment.created,
            "updated": comment.updated,
            "visibility": self.restricted.contains(&comment.id).then(|| json!({ "type": "role", "value": "Administrators" })),
            "jsdPublic": self.internal_comments.contains(&comment.id).then(|| false),
        })
    }

    fn worklog(&self, worklog: &FakeWorklog) -> Value {
        json!({
            "id": worklog.id.to_string(),
            "author": self.user(&worklog.author),
            "timeSpentSeconds": worklog.seconds,
            "started": worklog.started,
            "comment": worklog.comment.as_ref().map(|text| self.text(text)),
            "visibility": self.restricted_worklogs.contains(&worklog.id).then(|| json!({ "type": "group", "value": "jira-software-users" })),
        })
    }

    fn history(&self, entry: &FakeHistory) -> Value {
        let items: Vec<Value> = entry
            .items
            .iter()
            .map(|(field, from, from_text, to, to_text)| {
                let mut item = json!({ "field": field, "fieldtype": "jira", "from": from, "fromString": from_text, "to": to, "toString": to_text });

                if self.cloud {
                    item["fieldId"] = json!(match field.as_str() {
                        "Sprint" => SPRINT_FIELD.to_string(),
                        "Story point estimate" | "Story Points" => POINTS_FIELD.to_string(),
                        other => other.to_string(),
                    });
                }

                item
            })
            .collect();

        json!({ "id": entry.id.to_string(), "author": self.user(&entry.author), "created": entry.created, "items": items })
    }

    /// An issue as a search has it.
    fn found(&self, issue: &FakeIssue) -> Value {
        match self.search_lags {
            true => self.render(&FakeIssue { comments: Vec::new(), worklogs: Vec::new(), ..issue.clone() }),
            false => self.render(issue),
        }
    }

    /// An issue as Jira has it.
    fn render(&self, issue: &FakeIssue) -> Value {
        let id = 10_000 + issue.key.rsplit('-').next().and_then(|number| number.parse::<i64>().ok()).unwrap_or(0);
        let project = self.project_of(&issue.key);
        let kind = project.and_then(|project| project.types.iter().find(|(name, _, _)| *name == issue.kind));
        let named = |names: &[String]| names.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>();
        let parent_is_epic = issue
            .parent
            .as_ref()
            .and_then(|parent| self.issues.iter().find(|other| other.key == *parent))
            .is_some_and(|parent| parent.kind == "Epic");
        let mut histories: Vec<Value> = issue.history.iter().map(|entry| self.history(entry)).collect();

        if self.cloud {
            histories.reverse();
        }

        let mut fields = json!({
            "summary": issue.summary,
            "description": issue.description.as_ref().map(|text| self.text(text)),
            "issuetype": { "name": issue.kind, "subtask": kind.is_some_and(|(_, subtask, _)| *subtask) },
            "status": self.status(&issue.status),
            "priority": issue.priority.as_ref().map(|name| json!({ "name": name })),
            "assignee": issue.assignee.as_ref().map(|account| self.user(account)),
            "reporter": issue.reporter.as_ref().map(|account| self.user(account)),
            "labels": issue.labels,
            "components": named(&issue.components),
            "fixVersions": named(&issue.versions),
            "duedate": issue.due,
            "timeoriginalestimate": issue.estimate,
            "created": issue.created,
            "updated": issue.updated,
            "resolutiondate": issue.resolved,
            "comment": embedded(issue.comments.iter().map(|comment| self.comment(&issue.key, comment)).collect(), self.embedded_comments, "comments", self),
            "worklog": embedded(issue.worklogs.iter().map(|worklog| self.worklog(worklog)).collect(), self.embedded_worklogs, "worklogs", self),
            "issuelinks": issue.links.iter().enumerate().map(|(index, (kind, outward, other))| {
                let side = if *outward { "outwardIssue" } else { "inwardIssue" };
                let mut link = json!({ "id": (id * 10 + index as i64).to_string(), "type": { "name": kind, "inward": "is affected by", "outward": "affects" } });
                link[side] = json!({ "key": other, "fields": { "summary": "…" } });

                link
            }).collect::<Vec<_>>(),
            // On Cloud through the API (through Atlassian under its prefix), on Server on the site.
            "attachment": issue.attachments.iter().enumerate().map(|(index, (name, size))| json!({
                "id": (id * 10 + index as i64).to_string(), "filename": name, "size": (!self.sizeless).then_some(size), "mimeType": mime_of(name),
                "content": if self.cloud {
                    format!("{}{}/rest/api/3/attachment/content/{}", self.base_url, self.prefix.as_deref().unwrap_or(""), id * 10 + index as i64)
                } else {
                    format!("{}/secure/attachment/{}/{}", self.base_url, id * 10 + index as i64, name)
                },
            })).collect::<Vec<_>>(),
        });

        fields[POINTS_FIELD] = json!(issue.points);
        fields[SPRINT_FIELD] = match issue.sprints.as_slice() {
            [] => Value::Null,
            ids => json!(ids.iter().filter_map(|id| self.sprint(*id)).map(|sprint| self.sprint_value(sprint)).collect::<Vec<_>>()),
        };

        for (name, value) in self.overrides.get(&issue.key).and_then(Value::as_object).into_iter().flatten() {
            fields[name.as_str()] = value.clone();
        }

        // Cloud names every parent in `parent`; Server keeps an epic in the "Epic Link" field.
        match &issue.parent {
            Some(parent) if !self.cloud && parent_is_epic => fields[EPIC_LINK_FIELD] = json!(parent),
            Some(parent) => fields["parent"] = json!({ "id": "1", "key": parent }),
            None => {}
        }

        json!({
            "id": id.to_string(),
            "key": if self.keyless.contains(&issue.key) { Value::Null } else { json!(issue.key) },
            "self": format!("{}/rest/api/{}/issue/{id}", self.base_url, self.api()),
            "fields": fields,
            // Server and Data Center put the whole changelog into the search result; Cloud the
            // newest entries, the newest first.
            "changelog": if self.cloud {
                embedded(histories, self.embedded_history, "histories", self)
            } else {
                json!({ "startAt": 0, "maxResults": histories.len(), "total": histories.len(), "histories": histories })
            },
        })
    }

    /// Jira's clock, for a relative JQL date.
    fn clock(&self) -> DateTime<Utc> {
        Utc::now() + self.clock_ahead + self.clock_step * self.searches as i32
    }

    /// An absolute JQL date, as the instant Jira reads it at: a local time in the zone of the
    /// account behind the token. One in an hour that exists twice (the clocks go back) is the
    /// earlier of its two instants; one in an hour that does not exist (they spring forward) is
    /// moved back to before the jump.
    fn read_date(&self, text: &str) -> Option<DateTime<Utc>> {
        let local = NaiveDateTime::parse_from_str(&text.replace(' ', "T"), "%Y-%m-%dT%H:%M").ok()? - chrono::Duration::hours(self.jql_shift_hours);

        // Without a usable zone Jira keeps the one its timestamps are written in here.
        let Ok(zone) = self.time_zone.parse::<Tz>() else {
            return chrono::FixedOffset::east_opt(self.no_zone_offset_seconds as i32)?
                .from_local_datetime(&local)
                .single()
                .map(|at| at.with_timezone(&Utc));
        };

        match zone.from_local_datetime(&local) {
            LocalResult::Single(at) => Some(at.with_timezone(&Utc)),
            LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
            LocalResult::None => (1..=1440)
                .find_map(|minutes| zone.from_local_datetime(&(local - chrono::Duration::minutes(minutes))).single())
                .map(|at| at.with_timezone(&Utc)),
        }
    }

    /// The changes made in Jira while an import runs, once its search is past the first page:
    /// the key, the new summary, and how many minutes ahead of Jira's clock at that moment the
    /// issue is then dated.
    fn change_mid_run(&mut self) {
        let now = self.clock();

        for (key, summary, ahead) in std::mem::take(&mut self.changed_mid_run) {
            let Some(issue) = self.issues.iter_mut().find(|issue| issue.key == key) else { continue };

            issue.summary = summary;
            issue.updated = (now + chrono::Duration::minutes(ahead)).format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string();
            self.unindexed.push(key);
        }
    }

    /// The issues a JQL query of the kind the import writes matches, ordered by key.
    fn search(&self, jql: &str) -> Result<Vec<&FakeIssue>, String> {
        let quoted: Vec<&str> = jql.split('"').collect();
        let (Some(project), true) =
            (quoted.get(1), jql.starts_with("project = \"") && (jql.contains("ORDER BY key") || jql.contains("ORDER BY Rank")))
        else {
            return Err(format!("The fake does not understand this JQL: {jql}"));
        };
        let operand = quoted.get(3).copied();
        // A relative date (`updated >= "-90m"`) is worked out from Jira's own clock on every page.
        let since = jql
            .contains("updated >= \"-")
            .then(|| operand.and_then(|operand| operand.strip_prefix('-')))
            .flatten()
            .and_then(|relative| relative.strip_suffix('m'))
            .and_then(|minutes| minutes.parse::<i64>().ok())
            .map(|minutes| self.clock() - chrono::Duration::minutes(minutes));
        // An absolute one (`updated >= "2024-03-20 11:45"`) is a local time in the zone of the
        // account behind the token.
        let since = if jql.contains("updated >= \"2") { operand.and_then(|operand| self.read_date(operand)) } else { since };
        let number = |issue: &FakeIssue| issue.key.rsplit('-').next().and_then(|number| number.parse::<i64>().ok()).unwrap_or(0);
        let mut found: Vec<&FakeIssue> = self
            .issues
            .iter()
            .filter(|issue| issue.key.starts_with(&format!("{project}-")) && !self.unindexed.contains(&issue.key))
            .filter(|issue| since.is_none_or(|since| instant(&issue.updated).is_some_and(|updated| updated >= since)))
            .collect();

        found.sort_by_key(|issue| number(issue));

        if jql.contains("ORDER BY Rank") {
            // With a clause for the finished ones, those are found too.
            found.retain(|issue| jql.contains("resolved >= ") || self.status(&issue.status)["statusCategory"]["key"] != "done");
            found.sort_by_key(|issue| self.order.iter().position(|key| *key == issue.key));
        }

        if let Some((_, rest)) = jql.split_once("status NOT IN (") {
            let left_out: Vec<&str> = rest.split(')').next().unwrap_or("").split(", ").collect();

            found.retain(|issue| !left_out.contains(&self.status_id(&issue.status).as_str()));
        } else if let Some((_, rest)) = jql.split_once("status IN (") {
            let only: Vec<&str> = rest.split(')').next().unwrap_or("").split(", ").collect();

            found.retain(|issue| only.contains(&self.status_id(&issue.status).as_str()));
        }

        Ok(found)
    }
}

/// A stand-in for Jira on a port of this machine.
#[derive(Clone)]
pub struct Fake {
    pub state: Arc<Mutex<Upstream>>,
    pub base_url: String,
}

impl Fake {
    pub async fn start(upstream: Upstream) -> Self {
        Self::serve(upstream, "127.0.0.1:0").await
    }

    pub async fn serve(mut upstream: Upstream, address: &str) -> Self {
        let listener = tokio::net::TcpListener::bind(address).await.expect("a free port");
        let base_url = format!("http://{}", listener.local_addr().expect("an address"));

        upstream.base_url = base_url.clone();

        let state = Arc::new(Mutex::new(upstream));
        let routes = Router::new().fallback(handle).with_state(state.clone());

        tokio::spawn(async move {
            axum::serve(listener, routes).await.expect("the fake Jira serves");
        });

        Self { state, base_url }
    }

    pub fn with<T>(&self, change: impl FnOnce(&mut Upstream) -> T) -> T {
        change(&mut self.state.lock().expect("the fake's state"))
    }

    /// The requests made since the last call.
    pub fn take_requests(&self) -> Vec<String> {
        self.with(|upstream| std::mem::take(&mut upstream.requests))
    }
}

fn query_of(uri: &Uri) -> HashMap<String, String> {
    let decode = |text: &str| {
        let bytes = text.replace('+', " ").into_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;

        while index < bytes.len() {
            let escaped = (bytes[index] == b'%')
                .then(|| std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok().and_then(|digits| u8::from_str_radix(digits, 16).ok()))
                .flatten();

            decoded.push(escaped.unwrap_or(bytes[index]));
            index += if escaped.is_some() { 3 } else { 1 };
        }

        String::from_utf8_lossy(&decoded).into_owned()
    };

    uri.query().unwrap_or("").split('&').filter_map(|pair| pair.split_once('=')).map(|(name, value)| (decode(name), decode(value))).collect()
}

/// The kind of a file Jira says it is, by its name.
pub fn mime_of(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// What a file attached in the fake Jira holds: its name over and over, `size` bytes of it.
pub fn file_bytes(name: &str, size: i64) -> Vec<u8> {
    name.bytes().cycle().take(usize::try_from(size).unwrap_or(0)).collect()
}

/// The content of the file with Jira's id `id` (`(10 000 + number) × 10 + its place on the issue`),
/// as Jira answers a download: the file itself.
fn file_content(upstream: &mut Upstream, id: &str) -> Response {
    if let Some(location) = upstream.file_redirect.take() {
        return (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    }

    let Ok(id) = id.parse::<i64>() else { return not_found() };
    let (number, index) = (id / 10 - 10_000, usize::try_from(id % 10).unwrap_or(usize::MAX));
    let file = upstream
        .issues
        .iter()
        .find(|issue| issue.key.rsplit('-').next().and_then(|digits| digits.parse::<i64>().ok()) == Some(number))
        .and_then(|issue| issue.attachments.get(index));

    match file {
        Some((name, size)) => ([(header::CONTENT_TYPE, mime_of(name))], file_bytes(name, *size)).into_response(),
        None => not_found(),
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "errorMessages": ["No such thing here"], "errors": {} }))).into_response()
}

/// Jira's way of writing an instant, as an instant in UTC.
fn instant(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(text)
        .or_else(|_| chrono::DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|at| at.with_timezone(&chrono::Utc))
}

/// A list Jira embeds in a search result: the first `shown` of its entries (the newest
/// changelog entries first, as Cloud lists them), and what Jira says of it.
fn embedded(all: Vec<Value>, shown: usize, list: &str, upstream: &Upstream) -> Value {
    let total = all.len();
    let page: Vec<Value> = all.into_iter().take(shown).collect();
    let on_page = page.len();
    let mut block = json!({ list: page, "startAt": 0 });

    if !upstream.no_max_results {
        block["maxResults"] = json!(shown);
    }
    if upstream.no_totals {
        block["total"] = json!(on_page);
    } else {
        block["total"] = json!(total);
    }

    block
}

fn page(query: &HashMap<String, String>, limit: usize, all: Vec<Value>, list: &str) -> Value {
    let start: usize = query.get("startAt").and_then(|value| value.parse().ok()).unwrap_or(0);
    let size = query.get("maxResults").and_then(|value| value.parse().ok()).unwrap_or(50).min(limit);
    let values: Vec<Value> = all.iter().skip(start).take(size).cloned().collect();
    let mut answer = json!({ "startAt": start, "maxResults": size, "total": all.len(), "isLast": start + values.len() >= all.len() });

    answer[list] = json!(values);

    answer
}

async fn handle(State(state): State<Arc<Mutex<Upstream>>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let delay = state.lock().expect("the fake's state").delay;

    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }

    let mut upstream = state.lock().expect("the fake's state");
    let query = query_of(&uri);
    let path = uri.path().to_string();

    if upstream.meanwhile.as_ref().is_some_and(|(request, _)| *request == format!("{method} {path}")) {
        if let Some((_, work)) = upstream.meanwhile.take() {
            work(&mut upstream);
        }
    }

    let authorization = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();

    upstream.requests.push(format!("{method} {}", uri.path_and_query().map_or(path.as_str(), |target| target.as_str())));
    upstream.signed.push(authorization.clone());

    if !upstream.failures.is_empty() {
        let (status, retry_after) = upstream.failures.remove(0);
        let mut response = (StatusCode::from_u16(status).expect("a status"), "try later").into_response();

        if let Some(seconds) = retry_after {
            response.headers_mut().insert(header::RETRY_AFTER, seconds.into());
        }

        return response;
    }

    // Through Atlassian the site's API is under its cloud id; the rest is as on the site.
    let path = match upstream.prefix.clone() {
        Some(prefix) => match path.strip_prefix(&prefix).filter(|rest| rest.starts_with('/')) {
            Some(rest) => rest.to_string(),
            None => return not_found(),
        },
        None => path,
    };
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let api = upstream.api();

    // Like the real one, the fake says what it is to anyone.
    if segments == ["rest", "api", "2", "serverInfo"] {
        return Json(json!({
            "baseUrl": upstream.base_url,
            "version": if upstream.cloud { "1001.0.0-SNAPSHOT" } else { "9.12.4" },
            "deploymentType": if upstream.cloud { "Cloud" } else { "Server" },
            "serverTitle": if upstream.cloud { "Jira" } else { "Jira Data Center" },
            // The clock Jira dates its issues by, as Jira writes a moment.
            "serverTime": upstream.server_time.then(|| upstream.clock().format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string()),
        }))
        .into_response();
    }

    let accepted = match (&upstream.bearers, authorization.strip_prefix("Bearer ")) {
        (Some(bearers), Some(token)) => bearers(token),
        (Some(_), None) => false,
        (None, _) => authorization == upstream.accepts,
    };

    if !accepted {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "errorMessages": ["You are not authenticated."], "errors": {} }))).into_response();
    }

    let limit = upstream.page_size;

    let refused = |part: &String| match part.split_once(' ') {
        Some((verb, part)) => verb == method.as_str() && path.contains(part),
        None => path.contains(part.as_str()),
    };

    if upstream.forbidden.iter().any(refused) {
        return (StatusCode::FORBIDDEN, "refused").into_response();
    }

    if method == Method::GET && upstream.cloud && segments == ["rest", "api", "3", "webhook"] {
        let all = upstream
            .webhooks
            .iter()
            .map(|webhook| json!({
                "id": webhook.id,
                "url": webhook.url,
                "jqlFilter": webhook.jql,
                "events": webhook.events,
                "expirationDate": webhook.expires.format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string(),
            }))
            .collect();

        return Json(page(&query, limit, all, "values")).into_response();
    }

    if let Some(response) = upstream.written(&method, &path, &segments, &body, &headers) {
        return response;
    }

    match (method.as_str(), segments.as_slice()) {
        ("GET", ["rest", "api", "2", "field"]) => Json(json!([
            { "id": "summary", "name": "Summary", "custom": false, "schema": { "type": "string", "system": "summary" } },
            { "id": POINTS_FIELD, "name": if upstream.cloud { "Story point estimate" } else { "Story Points" }, "custom": true, "schema": { "type": "number" } },
            { "id": SPRINT_FIELD, "name": "Sprint", "custom": true, "schema": { "type": "array", "custom": "com.pyxis.greenhopper.jira:gh-sprint" } },
            { "id": EPIC_LINK_FIELD, "name": "Epic Link", "custom": true, "schema": { "type": "any", "custom": "com.pyxis.greenhopper.jira:gh-epic-link" } },
        ]))
        .into_response(),
        ("GET", ["rest", "api", version, rest @ ..]) | ("POST", ["rest", "api", version, rest @ ..]) if *version == api => match (method.as_str(), rest) {
            ("GET", ["myself"]) => Json(json!({ "accountId": upstream.cloud.then_some(OWN), "displayName": "The token's owner", "active": true, "timeZone": (!upstream.time_zone.is_empty()).then(|| upstream.time_zone.clone()) })).into_response(),
            ("GET", ["project", "search"]) if upstream.cloud => {
                let all = upstream.projects.iter().map(|project| json!({ "id": "1", "key": project.key, "name": project.name })).collect();

                Json(page(&query, limit, all, "values")).into_response()
            }
            ("GET", ["project"]) if !upstream.cloud => {
                Json(json!(upstream.projects.iter().map(|project| json!({ "id": "1", "key": project.key, "name": project.name })).collect::<Vec<_>>())).into_response()
            }
            ("GET", ["project", key]) => match upstream.projects.iter().find(|project| project.key == *key) {
                Some(project) => Json(json!({
                    "id": "1",
                    "key": project.key,
                    "name": project.name,
                    "description": project.description,
                    "lead": project.lead.as_ref().map(|account| upstream.user(account)),
                    "issueTypes": project.types.iter().map(|(name, subtask, epic)| json!({
                        "id": "1", "name": name, "subtask": subtask, "hierarchyLevel": if let Some(level) = upstream.hierarchy.get(name) { *level } else if *subtask { -1 } else if *epic { 1 } else { 0 },
                    })).collect::<Vec<_>>(),
                    "components": project.components.iter().enumerate().map(|(index, name)| json!({ "id": (500 + index).to_string(), "name": name, "description": upstream.described.get(name).cloned().unwrap_or(format!("Everything about {name}")) })).collect::<Vec<_>>(),
                    "versions": project.versions.iter().enumerate().map(|(index, version)| json!({
                        "id": (900 + index).to_string(), "name": version.name, "released": version.released, "archived": version.archived,
                        "startDate": version.start, "releaseDate": version.release, "description": upstream.described.get(&version.name).cloned().unwrap_or_default(),
                    })).collect::<Vec<_>>(),
                }))
                .into_response(),
                None => not_found(),
            },
            ("GET", ["project", key, "statuses"]) => match upstream.projects.iter().find(|project| project.key == *key) {
                Some(project) => Json(json!(project
                    .types
                    .iter()
                    .map(|(name, _, _)| json!({ "name": name, "statuses": project.statuses.iter().map(|(status, _)| upstream.status(status)).collect::<Vec<_>>() }))
                    .collect::<Vec<_>>()))
                .into_response(),
                None => not_found(),
            },
            ("GET", ["priority"]) => {
                Json(json!(["Highest", "High", "Medium", "Low", "Lowest"].iter().map(|name| json!({ "name": name })).collect::<Vec<_>>())).into_response()
            }
            ("GET", ["user", "assignable", "search"]) => {
                let start: usize = query.get("startAt").and_then(|value| value.parse().ok()).unwrap_or(0);
                let all: Vec<Value> = upstream.users.iter().map(|user| upstream.user(&user.account)).collect();

                Json(json!(all.into_iter().skip(start).take(limit).collect::<Vec<_>>())).into_response()
            }
            ("GET", ["search", "jql"]) if upstream.cloud => {
                if query.contains_key("nextPageToken") {
                    upstream.change_mid_run();
                }

                let answer = match upstream.search(query.get("jql").map_or("", String::as_str)) {
                    Ok(found) => {
                        let start: usize = query.get("nextPageToken").and_then(|token| token.strip_prefix("page-")).and_then(|start| start.parse().ok()).unwrap_or(0);
                        let size = query.get("maxResults").and_then(|value| value.parse().ok()).unwrap_or(50).min(limit);
                        let issues: Vec<Value> = found.iter().skip(start).take(size).map(|issue| upstream.found(issue)).collect();
                        let last = start + issues.len() >= found.len();
                        let mut answer = json!({ "issues": issues, "isLast": last });

                        if !last {
                            answer["nextPageToken"] = json!(format!("page-{}", start + size));
                        }

                        if query.get("fields").map(String::as_str) != Some("key")
                            && (query.get("expand").map(String::as_str) != Some("changelog") || !query.contains_key("fields"))
                        {
                            return (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": ["The import must ask for its fields and the changelog"] }))).into_response();
                        }

                        Json(answer).into_response()
                    }
                    Err(message) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": [message] }))).into_response(),
                };

                upstream.searches += 1;

                answer
            }
            ("POST", ["search", "approximate-count"]) if upstream.cloud => {
                let jql = serde_json::from_slice::<Value>(&body).ok().and_then(|body| body["jql"].as_str().map(String::from)).unwrap_or_default();

                match upstream.search(&format!("{jql} ORDER BY key")) {
                    Ok(found) => Json(json!({ "count": found.len() })).into_response(),
                    Err(message) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": [message] }))).into_response(),
                }
            }
            ("GET", ["search"]) if !upstream.cloud => {
                let jql = query.get("jql").cloned().unwrap_or_default();
                let jql = if jql.contains("ORDER BY") { jql } else { format!("{jql} ORDER BY key") };
                // Without `maxResults=0`, which only asks how many there are.
                if query.get("maxResults").map(String::as_str) != Some("0") {
                    if query.get("startAt").and_then(|value| value.parse::<usize>().ok()).unwrap_or(0) > 0 {
                        upstream.change_mid_run();
                    }

                    let answer = match upstream.search(&jql) {
                        Ok(found) => Json(page(&query, limit, found.iter().map(|issue| upstream.render(issue)).collect(), "issues")).into_response(),
                        Err(message) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": [message] }))).into_response(),
                    };

                    upstream.searches += 1;

                    return answer;
                }

                match upstream.search(&jql) {
                    Ok(found) => Json(page(&query, limit, found.iter().map(|issue| upstream.render(issue)).collect(), "issues")).into_response(),
                    Err(message) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": [message] }))).into_response(),
                }
            }
            ("GET", ["issue", key]) if !upstream.issue_failures.is_empty() => {
                let (status, retry_after) = upstream.issue_failures.remove(0);
                let mut response = (StatusCode::from_u16(status).expect("a status"), "try later").into_response();

                if let Some(seconds) = retry_after {
                    response.headers_mut().insert(header::RETRY_AFTER, seconds.into());
                }

                response
            }
            ("GET", ["issue", key]) => match upstream.issues.iter().find(|issue| issue.key == *key) {
                // One issue on its own, with everything a search result has: asked for the same way.
                Some(issue) if query.get("expand").map(String::as_str) == Some("changelog") && query.contains_key("fields") => Json(upstream.render(issue)).into_response(),
                Some(_) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": ["The import must ask for its fields and the changelog"] }))).into_response(),
                None => not_found(),
            },
            // On Cloud, asked not to be sent elsewhere, it answers with the file itself.
            ("GET", ["attachment", "content", id]) if query.get("redirect").map(String::as_str) == Some("false") => file_content(&mut upstream, id),
            ("GET", ["issue", key, what @ ("comment" | "worklog" | "changelog")]) => match upstream.issues.iter().find(|issue| issue.key == *key) {
                Some(issue) => match *what {
                    "comment" => Json(page(&query, limit, issue.comments.iter().map(|comment| upstream.comment(key, comment)).collect(), "comments")).into_response(),
                    "worklog" => Json(page(&query, limit, issue.worklogs.iter().map(|worklog| upstream.worklog(worklog)).collect(), "worklogs")).into_response(),
                    _ => Json(page(&query, limit, issue.history.iter().map(|entry| upstream.history(entry)).collect(), "values")).into_response(),
                },
                None => not_found(),
            },
            _ => not_found(),
        },
        // Server and Data Center: the file is where `content` says, on the site.
        ("GET", ["secure", "attachment", id, _]) => file_content(&mut upstream, id),
        // Where Jira sends a request it does not let through, on the site: a page, not a file.
        ("GET", ["login.jsp"]) => ([(header::CONTENT_TYPE, "text/html")], "<html><body>Log in</body></html>").into_response(),
        ("GET", ["rest", "agile", "1.0", rest @ ..]) if upstream.agile => match rest {
            ["board"] => {
                let wanted = query.get("projectKeyOrId").cloned().unwrap_or_default();
                let mut all: Vec<Value> = upstream
                    .projects
                    .iter()
                    .filter(|project| project.key == wanted)
                    .flat_map(|project| &project.boards)
                    .map(|board| json!({ "id": board.id, "name": board.name, "type": if upstream.team_managed { "simple" } else if board.scrum { "scrum" } else { "kanban" } }))
                    .collect();

                if upstream.filter_board {
                    all.push(json!({ "id": 99, "name": "From a filter", "type": "kanban" }));
                }

                Json(page(&query, limit, all, "values")).into_response()
            }
            ["board", id, "sprint"] => {
                let id: i64 = id.parse().unwrap_or(0);
                let board = upstream.projects.iter().flat_map(|project| &project.boards).find(|board| board.id == id);

                match board {
                    Some(board) if board.scrum => {
                        let all = upstream
                            .projects
                            .iter()
                            .flat_map(|project| &project.sprints)
                            .filter(|sprint| sprint.board == id)
                            .map(|sprint| {
                                json!({
                                    "id": sprint.id, "name": sprint.name, "state": sprint.state, "originBoardId": sprint.board, "goal": sprint.goal,
                                    "startDate": sprint.start, "endDate": sprint.end, "completeDate": sprint.complete,
                                })
                            })
                            .collect();

                        Json(page(&query, limit, all, "values")).into_response()
                    }
                    Some(_) => (StatusCode::BAD_REQUEST, Json(json!({ "errorMessages": ["The board does not support sprints"] }))).into_response(),
                    None => not_found(),
                }
            }
            ["board", _, "features"] => {
                if upstream.features_odd {
                    return Json(json!({})).into_response();
                }

                let features: Vec<Value> = ["jsw.agility.board", "jsw.agility.backlog", "jsw.agility.sprints"]
                    .iter()
                    .map(|name| json!({ "feature": name, "state": if upstream.features.iter().any(|on| on == name) { "ENABLED" } else { "DISABLED" } }))
                    .collect();

                Json(json!({ "features": features })).into_response()
            }
            ["board", _, "backlog"] => {
                if upstream.backlog_down || (upstream.backlog_english_only && headers.get(header::ACCEPT_LANGUAGE).is_none_or(|language| language != "en")) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "errorMessages": ["No field of that name"] }))).into_response();
                }

                if let Some(odd) = &upstream.backlog_odd {
                    return Json(odd.clone()).into_response();
                }

                // Jira leaves the last column out, even of an issue moved to the backlog.
                let last = upstream.projects[0].boards[0].columns.iter().rfind(|statuses| !statuses.is_empty()).cloned().unwrap_or_default();
                let all: Vec<Value> = upstream
                    .backlog
                    .iter()
                    .filter(|key| upstream.issues.iter().find(|issue| issue.key == **key).is_none_or(|issue| !last.contains(&issue.status)))
                    .map(|key| json!({ "key": key }))
                    .collect();
                let start: usize = query.get("startAt").and_then(|value| value.parse().ok()).unwrap_or(0);
                let mut answer = page(&query, limit, all, "issues");

                // Jira says how many there are, and not which page is the last.
                if let Some(fields) = answer.as_object_mut() {
                    fields.remove("isLast");
                }

                if let (Some(cut), Some(issues)) = (upstream.backlog_cut, answer["issues"].as_array_mut()) {
                    issues.truncate(cut.saturating_sub(start));
                }

                Json(answer).into_response()
            }
            ["board", id, "configuration"] => {
                let id: i64 = id.parse().unwrap_or(0);

                match upstream.projects.iter().flat_map(|project| &project.boards).find(|board| board.id == id) {
                    Some(board) => Json(json!({
                        "id": board.id,
                        "name": board.name,
                        "columnConfig": { "columns": board.columns.iter().enumerate().map(|(index, statuses)| json!({
                            "name": format!("Column {}", index + 1),
                            "statuses": statuses.iter().map(|name| json!({ "id": upstream.status_id(name) })).collect::<Vec<_>>(),
                        })).collect::<Vec<_>>() },
                    }))
                    .into_response(),
                    None => not_found(),
                }
            }
            _ => not_found(),
        },
        _ => not_found(),
    }
}

// ---------- changes ----------

fn refusal(status: StatusCode, field: &str, message: &str) -> Response {
    (status, Json(json!({ "errorMessages": [], "errors": { field: message } }))).into_response()
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(String::from)
}

fn adf(value: &Value) -> Option<Text> {
    (!value.is_null()).then(|| Text { adf: value.clone(), wiki: String::new() })
}

impl Upstream {
    fn fresh_id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    fn now(&self) -> String {
        self.clock().format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string()
    }

    /// Somebody changes an issue's summary in Jira.
    pub fn retitle(&mut self, key: &str, author: &str, summary: &str) {
        let (id, at) = (self.fresh_id(), self.now());
        let issue = self.issue(key);
        let items = vec![change("summary", None, Some(&issue.summary.clone()), None, Some(summary))];

        issue.summary = summary.to_string();
        issue.updated = at.clone();
        issue.history.push(FakeHistory { id, author: author.to_string(), created: at, items });
    }

    /// Registers, refreshes and deletes the app's dynamic webhooks as Jira's reference describes
    /// (https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-webhooks/); none for
    /// any other change.
    fn webhook_change(&mut self, method: &str, segments: &[&str], said: &Value) -> Option<Response> {
        let ids = |said: &Value| said["webhookIds"].as_array().map(|ids| ids.iter().filter_map(Value::as_i64).collect::<Vec<_>>()).unwrap_or_default();
        let lifetime = chrono::Utc::now() + chrono::Duration::days(30);

        match (method, segments) {
            ("POST", ["rest", "api", "3", "webhook"]) => {
                let url = said["url"].as_str().unwrap_or_default().to_string();
                let mut results = Vec::new();

                for wanted in said["webhooks"].as_array().cloned().unwrap_or_default() {
                    let jql = wanted["jqlFilter"].as_str().unwrap_or_default().to_string();

                    if let Some(refused) = self.refused_filters.iter().find(|part| jql.contains(part.as_str())) {
                        results.push(json!({ "errors": [format!("The value '{refused}' does not exist for the field 'project'.")] }));
                    } else if self.webhooks.len() >= self.webhook_limit {
                        results.push(json!({ "errors": ["The limit of webhooks for this app and user has been reached"] }));
                    } else {
                        let id = self.fresh_id();
                        let events = wanted["events"].as_array().cloned().unwrap_or_default().iter().filter_map(|event| event.as_str().map(String::from)).collect();

                        self.webhooks.push(FakeWebhook { id, url: url.clone(), jql, events, expires: lifetime });
                        results.push(json!({ "createdWebhookId": id }));
                    }
                }

                Some(Json(json!({ "webhookRegistrationResult": results })).into_response())
            }
            ("PUT", ["rest", "api", "3", "webhook", "refresh"]) => {
                let asked = ids(said);

                // Ids it does not know are ignored.
                for webhook in self.webhooks.iter_mut().filter(|webhook| asked.contains(&webhook.id)) {
                    webhook.expires = lifetime;
                }

                Some(Json(json!({ "expirationDate": lifetime.format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string() })).into_response())
            }
            ("DELETE", ["rest", "api", "3", "webhook"]) => {
                let asked = ids(said);

                self.webhooks.retain(|webhook| !asked.contains(&webhook.id));

                Some(StatusCode::ACCEPTED.into_response())
            }
            _ => None,
        }
    }

    /// Answers a change; none for what only reads.
    fn written(&mut self, method: &Method, path: &str, segments: &[&str], body: &Bytes, headers: &HeaderMap) -> Option<Response> {
        let said: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let made = self.change_made(method.as_str(), segments, &said, body, headers)?;

        self.writes.push((format!("{method} {path}"), said));

        if let Some(position) = self.lost_answers.iter().position(|part| path.contains(part.as_str())) {
            self.lost_answers.remove(position);
            if self.down_after_lost {
                self.failures = vec![(503, Some(0)); 40];
            }

            return Some((StatusCode::GATEWAY_TIMEOUT, "lost").into_response());
        }

        Some(made)
    }

    fn change_made(&mut self, method: &str, segments: &[&str], said: &Value, raw: &Bytes, headers: &HeaderMap) -> Option<Response> {
        let ok = |value: Value| Some(Json(value).into_response());
        let done = Some(StatusCode::NO_CONTENT.into_response());

        if segments.first() != Some(&"rest") || !self.cloud {
            return None;
        }

        if let Some(answer) = self.webhook_change(method, segments, said) {
            return Some(answer);
        }

        match (method, &segments[1..]) {
            ("POST", ["api", "3", "issue"]) => {
                let fields = &said["fields"];
                let project = text_of(&fields["project"]["key"])?;

                for field in ["summary", "issuetype"] {
                    if fields[field].is_null() {
                        return Some(refusal(StatusCode::BAD_REQUEST, field, "It is required."));
                    }
                }

                if let Some(field) = self.refused_fields.iter().find(|field| !fields[field.as_str()].is_null()) {
                    return Some(refusal(StatusCode::BAD_REQUEST, field, "It is not on the appropriate screen."));
                }

                let last =
                    self.issues.iter().filter_map(|issue| issue.key.strip_prefix(&format!("{project}-"))?.parse::<i64>().ok()).max().unwrap_or(0);
                let (key, at) = (format!("{project}-{}", last + 1), self.now());

                self.issues.push(FakeIssue {
                    key: key.clone(),
                    kind: text_of(&fields["issuetype"]["name"])?,
                    status: "Open".to_string(),
                    priority: text_of(&fields["priority"]["name"]).or(Some("Medium".to_string())),
                    summary: text_of(&fields["summary"])?,
                    description: adf(&fields["description"]),
                    assignee: text_of(&fields["assignee"]["accountId"]).or(self.default_assignee.clone()),
                    reporter: Some(OWN.to_string()),
                    labels: serde_json::from_value(fields["labels"].clone()).unwrap_or_default(),
                    due: text_of(&fields["duedate"]),
                    parent: text_of(&fields["parent"]["key"]),
                    created: at.clone(),
                    updated: at,
                    ..Default::default()
                });
                self.references.insert(key.clone(), said["properties"][0].clone());

                Some((StatusCode::CREATED, Json(json!({ "id": (10_000 + last + 1).to_string(), "key": key, "self": format!("{}/rest/api/3/issue/{}", self.base_url, 10_001 + last) }))).into_response())
            }
            ("POST", ["api", "3", "search", "jql"]) => {
                let found: Vec<Value> = self
                    .references
                    .iter()
                    .filter(|(key, _)| !self.unindexed.contains(key))
                    .map(|(key, property)| json!({ "id": "1", "key": key, "self": "", "properties": { property["key"].as_str().unwrap_or(""): property["value"] } }))
                    .collect();

                ok(json!({ "issues": found, "isLast": true }))
            }
            ("PUT", ["api", "3", "issue", key]) => {
                if let Some(field) = self.refused_fields.iter().find(|field| !said["fields"][field.as_str()].is_null()) {
                    return Some(refusal(StatusCode::BAD_REQUEST, field, "It is not on the appropriate screen."));
                }

                let (id, at) = (self.fresh_id(), self.now());
                let names = |kind: &str, id: &str| -> Option<String> {
                    let index: usize = id.parse::<usize>().ok()?;
                    let project = self.projects.first()?;

                    match kind {
                        "fixVersions" => Some(project.versions.get(index.checked_sub(900)?)?.name.clone()),
                        _ => project.components.get(index.checked_sub(500)?).cloned(),
                    }
                };
                let mut lists: Vec<(String, bool, String)> = Vec::new();

                for (field, operations) in said["update"].as_object().into_iter().flatten() {
                    for operation in operations.as_array().into_iter().flatten() {
                        let adds = !operation["add"].is_null();
                        let value = if adds { &operation["add"] } else { &operation["remove"] };

                        // Jira answers this with success, and does nothing.
                        if field != "parent" {
                            let name = text_of(value).or_else(|| names(field, value["id"].as_str()?))?;

                            lists.push((field.clone(), adds, name));
                        }
                    }
                }

                let issue = self.issues.iter_mut().find(|issue| issue.key == *key)?;
                let mut items = Vec::new();

                for (field, value) in said["fields"].as_object().into_iter().flatten() {
                    if self.deaf_to.as_ref() == Some(field) {
                        continue;
                    }

                    items.push(change(field, None, None, None, None));

                    match field.as_str() {
                        "summary" => issue.summary = text_of(value)?,
                        "description" => issue.description = adf(value),
                        "priority" => issue.priority = text_of(&value["name"]),
                        "issuetype" => issue.kind = text_of(&value["name"])?,
                        "assignee" => issue.assignee = text_of(&value["accountId"]),
                        "reporter" => issue.reporter = text_of(&value["accountId"]),
                        "duedate" => issue.due = text_of(value),
                        "parent" => issue.parent = text_of(&value["key"]),
                        "timetracking" => {
                            issue.estimate = value["originalEstimate"].as_str()?.strip_suffix('m')?.parse::<i64>().ok().map(|minutes| minutes * 60)
                        }
                        POINTS_FIELD => issue.points = value.as_f64(),
                        other => return Some(refusal(StatusCode::BAD_REQUEST, other, "The fake does not know it.")),
                    }
                }

                for (field, adds, name) in lists {
                    let list = match field.as_str() {
                        "labels" => &mut issue.labels,
                        "components" => &mut issue.components,
                        _ => &mut issue.versions,
                    };

                    list.retain(|known| *known != name);

                    if adds {
                        list.push(name);
                    }

                    items.push(change(&field, None, None, None, None));
                }

                issue.updated = at.clone();
                issue.history.push(FakeHistory { id, author: OWN.to_string(), created: at, items });

                if let Some((author, summary)) = self.stubborn.clone() {
                    self.retitle(key, &author, &summary);
                }

                if let Some((author, summary)) = self.meddle.take() {
                    self.retitle(key, &author, &summary);
                }

                done
            }
            ("GET", ["api", "3", "issue", _, "transitions"]) => {
                let statuses = self.projects.first()?.statuses.clone();
                let steps: Vec<Value> = statuses
                    .iter()
                    .enumerate()
                    .filter(|(_, (name, _))| !self.unreachable.contains(name))
                    .map(|(index, (name, _))| json!({ "id": (11 + index).to_string(), "name": format!("To {name}"), "to": { "name": name } }))
                    .collect();

                ok(json!({ "transitions": steps }))
            }
            ("POST", ["api", "3", "issue", key, "transitions"]) => {
                let index: usize = said["transition"]["id"].as_str()?.parse().ok()?;
                let name = self.projects.first()?.statuses.get(index.checked_sub(11)?)?.0.clone();
                let (id, at) = (self.fresh_id(), self.now());
                let target = self.status_id(&name);
                let before = self.issue(key).status.clone();
                let source = self.status_id(&before);
                let issue = self.issue(key);

                issue.status = name.clone();
                issue.updated = at.clone();
                issue.history.push(FakeHistory {
                    id,
                    author: OWN.to_string(),
                    created: at,
                    items: vec![change("status", Some(&source), Some(&before), Some(&target), Some(&name))],
                });

                done
            }
            ("POST", ["api", "3", "issue", key, "comment"]) => {
                let (id, at) = (self.fresh_id(), self.now());
                let comment = FakeComment { id, author: OWN.to_string(), body: adf(&said["body"])?, created: at.clone(), updated: at.clone() };
                let issue = self.issue(key);

                issue.comments.push(comment.clone());
                issue.updated = at;
                ok(self.comment(key, &comment))
            }
            ("PUT", ["api", "3", "issue", key, "comment", id]) => {
                let (id, at): (i64, String) = (id.parse().ok()?, self.now());
                let issue = self.issue(key);
                let comment = issue.comments.iter_mut().find(|comment| comment.id == id)?;

                comment.body = adf(&said["body"])?;
                comment.updated = at.clone();

                let comment = comment.clone();

                issue.updated = at;
                ok(self.comment(key, &comment))
            }
            ("POST", ["api", "3", "issue", key, "worklog"]) => {
                let (id, at) = (self.fresh_id(), self.now());
                let worklog = FakeWorklog {
                    id,
                    author: OWN.to_string(),
                    seconds: said["timeSpentSeconds"].as_i64()?,
                    started: text_of(&said["started"])?,
                    comment: adf(&said["comment"]),
                };
                let issue = self.issue(key);

                issue.worklogs.push(worklog.clone());
                issue.updated = at;
                ok(self.worklog(&worklog))
            }
            ("POST", ["api", "3", "issue", key, "attachments"]) => {
                let sent = String::from_utf8_lossy(raw);

                if headers.get("X-Atlassian-Token").is_none() {
                    return Some(StatusCode::FORBIDDEN.into_response());
                }

                let name = sent.split("filename=\"").nth(1)?.split('"').next()?.to_string();
                let content = sent.split("\r\n\r\n").nth(1)?.split("\r\n--").next()?;
                let (size, at) = (content.len() as i64, self.now());
                let issue = self.issue(key);
                let number: i64 = key.rsplit('-').next()?.parse().ok()?;
                let id = (10_000 + number) * 10 + issue.attachments.len() as i64;

                issue.attachments.push((name.clone(), size));
                issue.updated = at;
                ok(json!([{ "id": id.to_string(), "filename": name, "size": size }]))
            }
            ("GET", ["api", "3", "issueLinkType"]) => {
                let types: Vec<Value> = ["Blocks", "Cloners", "Duplicate", "Relates"].iter().map(|name| json!({ "name": name })).collect();

                ok(json!({ "issueLinkTypes": types }))
            }
            ("POST", ["api", "3", "issueLink"]) => {
                // "A blocks B" is asked for with A as the inward issue.
                let (kind, source, target) =
                    (text_of(&said["type"]["name"])?, text_of(&said["inwardIssue"]["key"])?, text_of(&said["outwardIssue"]["key"])?);

                self.issue(&source).links.push((kind.clone(), true, target.clone()));
                self.issue(&target).links.push((kind, false, source));
                Some(StatusCode::CREATED.into_response())
            }
            ("DELETE", ["api", "3", "issueLink", id]) => {
                let id: i64 = id.parse().ok()?;
                let (number, index) = (id / 10 - 10_000, (id % 10) as usize);
                let key = format!("WEB-{number}");
                let (kind, outward, other) = self.issue(&key).links.remove(index);

                self.issue(&other).links.retain(|link| *link != (kind.clone(), !outward, key.clone()));
                done
            }
            ("POST", ["api", "3", "version"]) => {
                let project = self.projects.first_mut()?;

                project.versions.push(FakeVersion {
                    name: text_of(&said["name"])?,
                    released: said["released"] == true,
                    archived: said["archived"] == true,
                    start: text_of(&said["startDate"]),
                    release: text_of(&said["releaseDate"]),
                });
                ok(json!({ "id": (899 + project.versions.len()).to_string() }))
            }
            ("PUT", ["api", "3", "version", id]) => {
                let version = self.projects.first_mut()?.versions.get_mut(id.parse::<usize>().ok()? - 900)?;

                for (field, value) in said.as_object()? {
                    match field.as_str() {
                        "name" => version.name = text_of(value)?,
                        "released" => version.released = value == true,
                        "archived" => version.archived = value == true,
                        "startDate" => version.start = text_of(value),
                        "releaseDate" => version.release = text_of(value),
                        _ => {}
                    }
                }

                ok(json!({}))
            }
            ("POST", ["api", "3", "component"]) => {
                let name = text_of(&said["name"])?;

                self.described.insert(name.clone(), text_of(&said["description"]).unwrap_or_default());
                self.projects.first_mut()?.components.push(name);
                ok(json!({ "id": (499 + self.projects[0].components.len()).to_string() }))
            }
            ("PUT", ["api", "3", "component", id]) => {
                let index = id.parse::<usize>().ok()? - 500;
                let before = self.projects[0].components[index].clone();
                let name = text_of(&said["name"]).unwrap_or(before.clone());
                let text = text_of(&said["description"]).or(self.described.remove(&before)).unwrap_or(format!("Everything about {before}"));

                self.described.insert(name.clone(), text);
                self.projects[0].components[index] = name.clone();

                for issue in &mut self.issues {
                    issue.components.iter_mut().filter(|known| **known == before).for_each(|known| *known = name.clone());
                }

                ok(json!({}))
            }
            ("POST", ["agile", "1.0", "sprint"]) => {
                let id = self.fresh_id();

                self.projects.first_mut()?.sprints.push(FakeSprint {
                    id,
                    board: said["originBoardId"].as_i64()?,
                    name: text_of(&said["name"])?,
                    state: "future".to_string(),
                    start: text_of(&said["startDate"]),
                    end: text_of(&said["endDate"]),
                    complete: None,
                    goal: text_of(&said["goal"]).unwrap_or_default(),
                });
                Some((StatusCode::CREATED, Json(json!({ "id": id }))).into_response())
            }
            ("POST", ["agile", "1.0", "sprint", id]) => {
                let (id, at): (i64, String) = (id.parse().ok()?, self.now());
                let sprint = self.projects.first_mut()?.sprints.iter_mut().find(|sprint| sprint.id == id)?;

                for (field, value) in said.as_object()? {
                    match field.as_str() {
                        "name" => sprint.name = text_of(value)?,
                        "goal" => sprint.goal = text_of(value)?,
                        "startDate" => sprint.start = text_of(value),
                        "endDate" => sprint.end = text_of(value),
                        "state" => {
                            let wanted = text_of(value)?;

                            match (sprint.state.as_str(), wanted.as_str()) {
                                ("future", "active") if !said["startDate"].is_null() && !said["endDate"].is_null() => {}
                                ("active", "closed") => sprint.complete = Some(at.clone()),
                                _ => return Some(refusal(StatusCode::BAD_REQUEST, "state", "Not from there.")),
                            }

                            sprint.state = wanted;
                        }
                        _ => {}
                    }
                }

                ok(json!({ "id": id }))
            }
            ("POST", ["agile", "1.0", "sprint", id, "issue"]) => {
                let (id, at): (i64, String) = (id.parse().ok()?, self.now());

                if self.sprint(id)?.state == "closed" {
                    return Some(refusal(StatusCode::BAD_REQUEST, "sprint", "It is completed."));
                }

                let closed: Vec<i64> = self.projects[0].sprints.iter().filter(|sprint| sprint.state == "closed").map(|sprint| sprint.id).collect();
                let issue = self.issue(said["issues"][0].as_str()?);

                issue.sprints.retain(|known| closed.contains(known));
                issue.sprints.push(id);
                issue.updated = at;
                done
            }
            ("POST", ["agile", "1.0", "backlog", "issue"]) => {
                let at = self.now();
                let closed: Vec<i64> = self.projects[0].sprints.iter().filter(|sprint| sprint.state == "closed").map(|sprint| sprint.id).collect();
                let issue = self.issue(said["issues"][0].as_str()?);

                issue.sprints.retain(|known| closed.contains(known));
                issue.updated = at;
                done
            }
            ("POST", ["agile", "1.0", to @ ("board" | "backlog"), _, "issue"]) => {
                if self.backlog_down {
                    return Some(StatusCode::INTERNAL_SERVER_ERROR.into_response());
                }

                if self.backlog_english_only && headers.get(header::ACCEPT_LANGUAGE).is_none_or(|language| language != "en") {
                    return Some(StatusCode::INTERNAL_SERVER_ERROR.into_response());
                }

                if self.immovable {
                    let entry = json!({ "issueKey": said["issues"][0], "status": 403, "errors": ["It cannot be moved."] });

                    return Some((StatusCode::MULTI_STATUS, Json(json!({ "entries": [entry] }))).into_response());
                }

                let key = text_of(&said["issues"][0])?;

                self.backlog.retain(|known| *known != key);

                if *to == "backlog" {
                    self.backlog.push(key);
                } else if self.starts_over {
                    let first = self.projects[0].boards[0].columns[0][0].clone();
                    let (id, at) = (self.fresh_id(), self.now());
                    let target = self.status_id(&first);
                    let before = self.issue(&key).status.clone();
                    let source = self.status_id(&before);
                    let issue = self.issue(&key);

                    if before != first {
                        issue.status = first.clone();
                        issue.updated = at.clone();
                        issue.history.push(FakeHistory {
                            id,
                            author: OWN.to_string(),
                            created: at,
                            items: vec![change("status", Some(&source), Some(&before), Some(&target), Some(&first))],
                        });
                    }
                }

                done
            }
            ("PUT", ["agile", "1.0", "issue", "rank"]) => {
                let key = text_of(&said["issues"][0])?;

                if self.order.is_empty() {
                    self.order = self.search("project = \"WEB\" ORDER BY key").ok()?.into_iter().map(|issue| issue.key.clone()).collect();
                }

                self.order.retain(|known| *known != key);

                let beside = |name: &str| text_of(&said[name]).and_then(|other| self.order.iter().position(|known| *known == other));
                let place = beside("rankBeforeIssue").or_else(|| beside("rankAfterIssue").map(|place| place + 1))?;

                self.order.insert(place, key);
                done
            }
            _ => None,
        }
    }
}

// ---------- a realistic project ----------

fn change(field: &str, from: Option<&str>, from_text: Option<&str>, to: Option<&str>, to_text: Option<&str>) -> FakeChange {
    (field.to_string(), from.map(String::from), from_text.map(String::from), to.map(String::from), to_text.map(String::from))
}

/// A web shop's project, about two months into its life: four epics, stories, bugs and tasks
/// across three completed sprints, a running one and a planned one, subtasks, comments, work
/// logs, links, attachments and a status history for every issue that has moved.
pub fn demo(cloud: bool, accepts: &str) -> Upstream {
    let mut upstream = Upstream::new(cloud, accepts);
    // Jira's way of writing an instant, `days` days and `hours` hours from the start of this hour.
    let now = chrono::Utc::now().timestamp() / 3600 * 3600;
    let at = |days: i64, hours: i64| {
        chrono::DateTime::from_timestamp(now + days * 86_400 + hours * 3600, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string()
    };
    let people = [
        ("anna", "Anna Nowak", Some("anna.nowak@example.com")),
        ("jan", "Jan Kowalski", Some("jan.kowalski@example.com")),
        ("ola", "Aleksandra Wiśniewska", None),
        ("piotr", "Piotr Zieliński", Some("piotr.zielinski@example.com")),
        ("kasia", "Katarzyna Wójcik", None),
        ("marek", "Marek Lewandowski", None),
    ];

    upstream.users = people
        .iter()
        .enumerate()
        .map(|(index, (login, name, email))| FakeUser {
            account: if cloud { format!("5b10ac8d82e05b22cc7d4e{index:02}") } else { login.to_string() },
            name: name.to_string(),
            email: email.map(String::from),
        })
        .collect();

    let accounts: Vec<String> = upstream.users.iter().map(|user| user.account.clone()).collect();
    let account = |index: usize| accounts[index % accounts.len()].clone();
    // Sprints of two weeks; the fourth is running.
    let sprint_days: [(i64, i64); 5] = [(-49, -35), (-35, -21), (-21, -7), (-7, 7), (7, 21)];
    let sprints: Vec<FakeSprint> = sprint_days
        .iter()
        .enumerate()
        .map(|(index, (start, end))| {
            let state = match index {
                0..=2 => "closed",
                3 => "active",
                _ => "future",
            };

            FakeSprint {
                id: 41 + index as i64,
                board: 7,
                name: format!("WEB Sprint {}", index + 1),
                state: state.to_string(),
                start: (state != "future").then(|| at(*start, 0)),
                end: (state != "future").then(|| at(*end, 0)),
                complete: (state == "closed").then(|| at(*end, 2)),
                goal: ["Koszyk działa od początku do końca", "Płatności kartą", "Konto klienta", "BLIK i e-maile", ""][index].to_string(),
            }
        })
        .collect();
    // In the order the project has them, which its ids come from.
    let statuses = ["To Do", "In Progress", "Done", "In Review", "Backlog"];
    let status_id = |name: &str| (10000 + statuses.iter().position(|known| *known == name).unwrap_or(0)).to_string();

    upstream.projects.push(FakeProject {
        key: "WEB".to_string(),
        name: "Sklep internetowy".to_string(),
        description: "Sklep internetowy: koszyk, płatności, konto klienta.".to_string(),
        lead: Some(account(0)),
        types: vec![
            ("Epic".to_string(), false, true),
            ("Story".to_string(), false, false),
            ("Task".to_string(), false, false),
            ("Bug".to_string(), false, false),
            ("Sub-task".to_string(), true, false),
        ],
        statuses: vec![
            ("To Do".to_string(), "new".to_string()),
            ("In Progress".to_string(), "indeterminate".to_string()),
            ("Done".to_string(), "done".to_string()),
            ("In Review".to_string(), "indeterminate".to_string()),
            ("Backlog".to_string(), "new".to_string()),
        ],
        components: ["Koszyk", "Płatności", "Frontend", "Backend"].map(String::from).to_vec(),
        versions: vec![
            FakeVersion {
                name: "1.0".to_string(),
                released: true,
                archived: false,
                start: Some(at(-49, 0)[..10].to_string()),
                release: Some(at(-21, 0)[..10].to_string()),
            },
            FakeVersion {
                name: "1.1".to_string(),
                released: true,
                archived: false,
                start: Some(at(-21, 0)[..10].to_string()),
                release: Some(at(-7, 0)[..10].to_string()),
            },
            FakeVersion {
                name: "1.2".to_string(),
                released: false,
                archived: false,
                start: Some(at(-7, 0)[..10].to_string()),
                release: Some(at(14, 0)[..10].to_string()),
            },
        ],
        boards: vec![FakeBoard {
            id: 7,
            name: "WEB board".to_string(),
            scrum: true,
            columns: vec![vec!["To Do".to_string()], vec!["In Progress".to_string()], vec!["In Review".to_string()], vec!["Done".to_string()]],
        }],
        sprints: sprints.clone(),
    });

    let epics = ["Proces zakupowy", "Płatności", "Konto klienta", "Wydajność i SEO"];
    let work = [
        "Koszyk: dodawanie i usuwanie produktów",
        "Formularz adresu dostawy z walidacją",
        "Cena w koszyku nie uwzględnia rabatu",
        "Konfiguracja CI: testy i lint na każdym PR",
        "Podsumowanie zamówienia",
        "Płatność kartą przez bramkę",
        "Obsługa 3-D Secure",
        "Błąd 500 przy pustym koszyku",
        "Webhook potwierdzenia płatności",
        "Zwroty płatności",
        "Rejestracja i logowanie e-mailem",
        "Reset hasła",
        "Historia zamówień w profilu",
        "Walidacja kodu pocztowego odrzuca poprawne kody",
        "Migracja sesji do Redis",
        "Płatność BLIK",
        "E-mail z potwierdzeniem zamówienia",
        "Testy e2e ścieżki zakupowej",
        "Kody rabatowe",
        "Menu mobilne nie zamyka się po wyborze kategorii",
        "Lista życzeń",
        "Lazy loading obrazów produktów",
        "Porównywarka produktów",
        "Opinie i oceny produktów",
        "Mapa witryny i dane strukturalne",
        "Literówka w stopce",
        "Logowanie przez Google",
        "Faktury PDF do zamówień",
        "Powiadomienia o statusie przesyłki",
        "Filtrowanie listy produktów po cenie",
        "Cache listy kategorii",
        "Zdjęcia produktów w wysokiej rozdzielczości",
        "Dostawa do paczkomatu",
        "Eksport zamówień do CSV",
        "Panel zwrotów dla obsługi",
        "Tryb ciemny",
        "Strona 404 z wyszukiwarką",
        "Limit prób logowania",
        "Raport sprzedaży dziennej",
        "Newsletter: zapis i wypis",
        "Błędne zaokrąglenie VAT przy rabacie",
        "Wyszukiwarka z podpowiedziami",
    ];
    let mut number = 0;
    let mut history_id = 5000;
    let mut comment_id = 9000;
    let next = |counter: &mut i64| {
        *counter += 1;
        *counter
    };

    for (index, name) in epics.iter().enumerate() {
        number += 1;
        let started = index < 3;

        upstream.issues.push(FakeIssue {
            key: format!("WEB-{number}"),
            kind: "Epic".to_string(),
            status: if started { "In Progress" } else { "To Do" }.to_string(),
            priority: Some("Medium".to_string()),
            summary: name.to_string(),
            description: Some(Text::plain(&format!("Epik: {name}.\nZakres uzgodniony na warsztacie z zespołem sprzedaży."))),
            reporter: Some(account(0)),
            created: at(-56, index as i64),
            updated: at(if started { -48 + 14 * index as i64 } else { -56 }, 1),
            history: if started {
                vec![FakeHistory {
                    id: next(&mut history_id),
                    author: account(0),
                    created: at(-48 + 14 * index as i64, 1),
                    items: vec![change("status", Some(&status_id("To Do")), Some("To Do"), Some(&status_id("In Progress")), Some("In Progress"))],
                }]
            } else {
                Vec::new()
            },
            ..Default::default()
        });
    }

    for (index, summary) in work.iter().enumerate() {
        number += 1;

        // Jira's numbers have gaps: issues get deleted and moved.
        if index == 20 {
            number += 3;
        }

        // Where the issue is in its life: the first sprints are done, the running one is in
        // every state, the rest waits in the planned sprint or the backlog.
        let sprint = match index {
            0..=7 => Some(0),
            8..=15 => Some(1),
            16..=23 => Some(2),
            24..=33 => Some(3),
            34..=37 => Some(4),
            _ => None,
        };
        let kind = match index % 7 {
            2 | 6 => "Bug",
            3 => "Task",
            _ => "Story",
        };
        let assignee = account(index);
        let (start, end) = sprint.map_or((0, 0), |sprint| sprint_days[sprint]);
        let steps = match (sprint, index % 5) {
            (Some(0..=2), _) => 3,
            (Some(3), 0 | 1) => 3,
            (Some(3), 2) => 2,
            (Some(3), 3) => 1,
            _ => 0,
        };
        // Two issues of the second sprint were not finished in it and moved to the third.
        let carried = matches!(index, 14 | 15);
        let moves = ["To Do", "In Progress", "In Review", "Done"];
        let offset = 1 + (index as i64 % 4);
        // The running sprint is a week old: its issues move a day apart, the others two.
        let pace = if sprint == Some(3) { 1 } else { 2 };
        let moved_at = |step: usize| at(start + if carried { 14 } else { 0 } + offset + pace * step as i64, (index as i64 * 3) % 7);
        let mut history: Vec<FakeHistory> = Vec::new();
        let created = at(start.min(-7) - 6 - (index as i64 % 5), index as i64 % 6);

        if let Some(sprint) = sprint {
            let target = &sprints[sprint];

            history.push(FakeHistory {
                id: next(&mut history_id),
                author: account(0),
                created: at((start - 1).min(-1), 3),
                items: vec![change("Sprint", None, None, Some(&target.id.to_string()), Some(&target.name))],
            });
        }

        if carried {
            let (from, to) = (&sprints[1], &sprints[2]);

            history.push(FakeHistory {
                id: next(&mut history_id),
                author: account(0),
                // Moved on when the second sprint was completed, as Jira offers to.
                created: at(sprint_days[1].1, 2),
                items: vec![change(
                    "Sprint",
                    Some(&from.id.to_string()),
                    Some(&from.name),
                    Some(&format!("{}, {}", from.id, to.id)),
                    Some(&format!("{}, {}", from.name, to.name)),
                )],
            });
        }

        for step in 0..steps {
            history.push(FakeHistory {
                id: next(&mut history_id),
                author: assignee.clone(),
                created: moved_at(step),
                items: vec![change(
                    "status",
                    Some(&status_id(moves[step])),
                    Some(moves[step]),
                    Some(&status_id(moves[step + 1])),
                    Some(moves[step + 1]),
                )],
            });
        }

        if index % 9 == 4 && sprint.is_some() {
            history.push(FakeHistory {
                id: next(&mut history_id),
                author: account(0),
                created: at(start, 5),
                items: vec![change(if cloud { "Story point estimate" } else { "Story Points" }, None, Some("3"), None, Some("5"))],
            });
        }

        history.sort_by(|left, right| left.created.cmp(&right.created));

        let done = steps == 3;
        let status = if sprint.is_none() { "Backlog" } else { moves[steps] };
        let resolved = done.then(|| moved_at(2));
        let updated = history.last().map_or_else(|| created.clone(), |entry| entry.created.clone());
        let comments: Vec<FakeComment> = (0..(index % 4))
            .map(|turn| {
                let when = at(start.min(-7) + turn as i64 + 1, 2 + turn as i64);
                let text = [
                    "Zrobione na gałęzi, proszę o review.",
                    "Sprawdziłam na stagingu: działa, ale komunikat błędu jest po angielsku.",
                    "Poprawione, komunikaty są już po polsku.",
                ][turn];

                FakeComment {
                    id: next(&mut comment_id),
                    author: account(index + turn + 1),
                    body: Text::plain(text),
                    created: when.clone(),
                    updated: when,
                }
            })
            .collect();
        let description = if index % 6 == 2 {
            Text::new(
                json!({ "type": "doc", "version": 1, "content": [
                    { "type": "heading", "attrs": { "level": 2 }, "content": [{ "type": "text", "text": "Kroki" }] },
                    { "type": "orderedList", "content": [
                        { "type": "listItem", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Dodaj produkt objęty promocją" }] }] },
                        { "type": "listItem", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Otwórz " }, { "type": "text", "text": "koszyk", "marks": [{ "type": "strong" }] }] }] },
                    ] },
                    { "type": "panel", "attrs": { "panelType": "warning" }, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Dotyczy tylko zalogowanych klientów." }] }] },
                    { "type": "codeBlock", "attrs": { "language": "json" }, "content": [{ "type": "text", "text": "{ \"total\": 199.99, \"discount\": 0 }" }] },
                ] }),
                "h2. Kroki\n\n# Dodaj produkt objęty promocją\n# Otwórz *koszyk*\n\n{panel:title=Uwaga}\nDotyczy tylko zalogowanych klientów.\n{panel}\n\n{code:json}\n{ \"total\": 199.99, \"discount\": 0 }\n{code}",
            )
        } else {
            Text::plain(&format!("{summary}.\nKryteria akceptacji ustalone z właścicielem produktu."))
        };

        upstream.issues.push(FakeIssue {
            key: format!("WEB-{number}"),
            kind: kind.to_string(),
            status: status.to_string(),
            priority: Some(["Medium", "High", "Medium", "Low", "Highest", "Medium", "Lowest"][index % 7].to_string()),
            summary: summary.to_string(),
            description: Some(description),
            assignee: sprint.map(|_| assignee.clone()),
            reporter: Some(account(index + 2)),
            labels: match index % 6 {
                0 => vec!["frontend".to_string()],
                2 => vec!["regresja".to_string(), "klient".to_string()],
                _ => Vec::new(),
            },
            components: vec![["Koszyk", "Płatności", "Frontend", "Backend"][index % 4].to_string()],
            versions: match sprint {
                Some(0 | 1) => vec!["1.0".to_string()],
                Some(2) => vec!["1.1".to_string()],
                Some(3) => vec!["1.2".to_string()],
                _ => Vec::new(),
            },
            sprints: match (sprint, carried) {
                (Some(_), true) => vec![sprints[1].id, sprints[2].id],
                (Some(sprint), false) => vec![sprints[sprint].id],
                (None, _) => Vec::new(),
            },
            points: (kind != "Task" || index % 2 == 0).then(|| [1.0, 2.0, 3.0, 5.0, 8.0][index % 5]),
            due: (index % 8 == 5).then(|| at(end, 0)[..10].to_string()),
            estimate: (index % 5 == 0).then_some(4 * 3600),
            parent: Some(format!("WEB-{}", 1 + index % 4)),
            created,
            updated,
            resolved,
            comments,
            worklogs: if done && index % 3 == 0 {
                vec![FakeWorklog {
                    id: 7000 + index as i64,
                    author: assignee.clone(),
                    seconds: 5400 + 1800 * (index as i64 % 3),
                    started: moved_at(1),
                    comment: Some(Text::plain("Implementacja i testy")),
                }]
            } else {
                Vec::new()
            },
            links: Vec::new(),
            attachments: if index % 10 == 2 { vec![("zrzut-ekranu.png".to_string(), 184_320)] } else { Vec::new() },
            history,
        });
    }

    // Links, each listed on both of its issues as Jira does.
    for (kind, source, target) in
        [("Blocks", "WEB-10", "WEB-11"), ("Blocks", "WEB-10", "WEB-13"), ("Duplicate", "WEB-45", "WEB-7"), ("Relates", "WEB-20", "WEB-21")]
    {
        upstream.issue(source).links.push((kind.to_string(), true, target.to_string()));
        upstream.issue(target).links.push((kind.to_string(), false, source.to_string()));
    }

    // Subtasks under stories of the running sprint.
    let parents =
        ["WEB-32", "WEB-32", "WEB-32", "WEB-33", "WEB-33", "WEB-35", "WEB-35", "WEB-36", "WEB-37", "WEB-37", "WEB-38", "WEB-39", "WEB-39", "WEB-40"];
    let parts = [
        "Formularz (frontend)",
        "Endpoint API",
        "Testy jednostkowe",
        "Migracja bazy",
        "Przegląd bezpieczeństwa",
        "Makieta",
        "Implementacja",
        "Tłumaczenia",
        "Obsługa błędów",
        "Dokumentacja",
        "Konfiguracja",
        "Monitoring",
        "Testy ręczne",
        "Wdrożenie na staging",
    ];

    for (index, (parent, part)) in parents.iter().zip(parts).enumerate() {
        number += 1;
        let parent_issue = upstream.issue(parent).clone();
        let assignee = parent_issue.assignee.clone().unwrap_or_else(|| account(index));
        let steps = [3, 1, 0, 3, 2][index % 5];
        let moves = ["To Do", "In Progress", "In Review", "Done"];
        let moved_at = |step: usize| at(-6 + step as i64 + (index as i64 % 3), index as i64 % 5);
        let history: Vec<FakeHistory> = (0..steps)
            .map(|step| FakeHistory {
                id: next(&mut history_id),
                author: assignee.clone(),
                created: moved_at(step),
                items: vec![change(
                    "status",
                    Some(&status_id(moves[step])),
                    Some(moves[step]),
                    Some(&status_id(moves[step + 1])),
                    Some(moves[step + 1]),
                )],
            })
            .collect();

        upstream.issues.push(FakeIssue {
            key: format!("WEB-{number}"),
            kind: "Sub-task".to_string(),
            status: moves[steps].to_string(),
            priority: Some("Medium".to_string()),
            summary: format!("{part}: {}", parent_issue.summary.to_lowercase()),
            assignee: Some(assignee),
            reporter: parent_issue.reporter.clone(),
            sprints: parent_issue.sprints.clone(),
            parent: Some(parent.to_string()),
            created: at(-8, index as i64 % 6),
            updated: history.last().map_or_else(|| at(-8, index as i64 % 6), |entry| entry.created.clone()),
            resolved: (steps == 3).then(|| moved_at(2)),
            history,
            ..Default::default()
        });
    }

    upstream
}
