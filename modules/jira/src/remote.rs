//! What Jira has, in one shape whichever way it arrived: REST v3 with ADF (Cloud), REST v2
//! with wiki markup (Server and Data Center), or a CSV export. Parsing only; no network.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Offset, SecondsFormat, Utc};
use serde_json::Value;

/// A description or comment as Jira stored it; converted to Markdown later, in parallel.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Body {
    #[default]
    None,
    Adf(Value),
    Wiki(String),
}

impl Body {
    pub fn of(value: &Value) -> Self {
        match value {
            Value::String(text) if !text.trim().is_empty() => Self::Wiki(text.clone()),
            Value::Object(_) => Self::Adf(value.clone()),
            _ => Self::None,
        }
    }

    pub fn to_markdown(&self) -> String {
        match self {
            Self::None => String::new(),
            Self::Adf(document) => crate::adf::adf_to_markdown(document),
            Self::Wiki(text) => crate::wiki::wiki_to_markdown(text),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteUser {
    /// What identifies the person in Jira: the account id (Cloud) or the user key or name (Server).
    pub account: String,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteType {
    pub name: String,
    pub subtask: bool,
    pub epic: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteStatus {
    pub id: String,
    pub name: String,
    /// Jira's status category key: `new`, `indeterminate` or `done`; empty when unknown.
    pub category: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteVersion {
    pub id: String,
    pub name: String,
    pub description: String,
    pub released: bool,
    pub archived: bool,
    pub start_date: Option<String>,
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteComponent {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteSprint {
    pub id: String,
    pub name: String,
    /// `future`, `active` or `closed`.
    pub state: String,
    pub start: Option<String>,
    pub end: Option<String>,
    pub completed: Option<String>,
    pub goal: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteComment {
    pub id: String,
    pub author: Option<RemoteUser>,
    pub body: Body,
    pub created: String,
    pub updated: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteWorklog {
    pub id: String,
    pub author: Option<RemoteUser>,
    pub seconds: i64,
    pub started: String,
    pub comment: Body,
}

/// What a document says, however it is written: its words and the people in it. Jira adds to a
/// document it is given, and may leave things out.
fn words(node: &Value, into: &mut String) {
    let attribute = |name: &str| node["attrs"][name].as_str().unwrap_or_default();

    match node["type"].as_str().unwrap_or_default() {
        "text" => into.push_str(node["text"].as_str().unwrap_or_default()),
        "mention" => into.push_str(&format!(" @{} ", attribute("id"))),
        "inlineCard" | "blockCard" => into.push_str(&format!(" {} ", attribute("url"))),
        "hardBreak" => into.push(' '),
        _ => {
            for child in node["content"].as_array().into_iter().flatten() {
                words(child, into);
            }

            into.push(' ');
        }
    }
}

fn digest(text: &str) -> String {
    crate::import::body_digest(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// What tells a comment that went out from here when it is met in Jira.
pub fn fingerprint(document: &Value) -> String {
    let mut text = String::new();

    words(document, &mut text);
    digest(&text)
}

/// The same of a work log.
pub fn work_fingerprint(seconds: i64, started: &str, comment: Option<&Value>) -> String {
    let at = moment(started).map(|at| at.timestamp_millis()).unwrap_or_default();

    digest(&format!("{seconds} {at} {}", comment.map(fingerprint).unwrap_or_else(|| fingerprint(&Value::Null))))
}

/// The same of a file.
pub fn file_fingerprint(name: &str, size: i64) -> String {
    digest(&format!("{size} {name}"))
}

impl Body {
    pub fn fingerprint(&self) -> String {
        match self {
            Self::Adf(document) => fingerprint(document),
            _ => fingerprint(&Value::Null),
        }
    }
}

impl RemoteWorklog {
    pub fn fingerprint(&self) -> String {
        let comment = match &self.comment {
            Body::Adf(document) => Some(document),
            _ => None,
        };

        work_fingerprint(self.seconds, &self.started, comment)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteLink {
    pub id: String,
    pub type_name: String,
    /// True when this issue is the one that blocks, duplicates or relates to `other_key`.
    pub outward: bool,
    pub other_key: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteAttachment {
    pub id: String,
    pub filename: String,
    /// Where Jira says its content is (`content`): through the API, which a browser opens only
    /// when the API is the site's own.
    pub url: String,
    pub size: Option<i64>,
    /// As Jira names its kind (`mimeType`); empty when it does not.
    pub mime: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteChange {
    /// The field's name as the changelog has it (`status`, `Sprint`, `assignee`, `Story Points`).
    pub field: String,
    pub field_id: String,
    pub from: Option<String>,
    pub from_text: Option<String>,
    pub to: Option<String>,
    pub to_text: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteHistory {
    /// Jira's id of the changelog entry; they grow, which is what makes a second import cheap.
    pub id: i64,
    pub author: Option<RemoteUser>,
    pub created: String,
    pub items: Vec<RemoteChange>,
}

/// What of an issue Jira would not give. It is stored all the same, as not fully imported,
/// and read again by the next import.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Missing {
    /// Comments or work logs.
    Items,
    /// Changelog entries.
    History,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteIssue {
    pub id: String,
    pub key: String,
    pub number: i64,
    /// The REST address of the issue; empty for a CSV row.
    pub self_url: String,
    pub summary: String,
    pub description: Body,
    pub type_name: String,
    pub status_name: String,
    pub priority: Option<String>,
    pub assignee: Option<RemoteUser>,
    pub reporter: Option<RemoteUser>,
    pub labels: Vec<String>,
    pub components: Vec<String>,
    pub fix_versions: Vec<String>,
    /// Every sprint the issue has been in, in the order Jira lists them.
    pub sprints: Vec<RemoteSprint>,
    pub points: Option<f64>,
    pub due_date: Option<String>,
    pub estimate_seconds: Option<i64>,
    pub parent_key: Option<String>,
    pub created: String,
    pub updated: String,
    /// `updated` exactly as Jira wrote it, in the time zone of the account that asked.
    pub updated_raw: String,
    pub resolved: Option<String>,
    pub comments: Vec<RemoteComment>,
    pub worklogs: Vec<RemoteWorklog>,
    pub links: Vec<RemoteLink>,
    pub attachments: Vec<RemoteAttachment>,
    pub history: Vec<RemoteHistory>,
    /// Whether the search result may hold less than all of the issue's comments, work logs or
    /// changelog entries; the rest is then fetched per issue.
    pub comments_short: bool,
    pub worklogs_short: bool,
    pub history_short: bool,
    /// Set once it is known that Jira gave only part of the issue.
    pub missing: Option<Missing>,
}

/// The ids of the custom fields that matter, which differ from one Jira to the next.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields {
    pub points: Vec<String>,
    pub sprint: Option<String>,
    pub epic_link: Option<String>,
}

impl Fields {
    /// From the answer of `/rest/api/2/field`.
    pub fn discover(fields: &Value) -> Self {
        let mut found = Self::default();

        for field in fields.as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(id) = field["id"].as_str() else { continue };
            let name = field["name"].as_str().unwrap_or("").trim().to_lowercase();
            let custom = field["schema"]["custom"].as_str().unwrap_or("");

            if name == "story points" || name == "story point estimate" {
                // The classic field first: where both exist it is the one boards use.
                if name == "story points" {
                    found.points.insert(0, id.to_string());
                } else {
                    found.points.push(id.to_string());
                }
            } else if custom.ends_with(":gh-sprint") || (name == "sprint" && found.sprint.is_none()) {
                found.sprint = Some(id.to_string());
            } else if custom.ends_with(":gh-epic-link") || (name == "epic link" && found.epic_link.is_none()) {
                found.epic_link = Some(id.to_string());
            }
        }

        found
    }

    pub fn is_points(&self, change: &RemoteChange) -> bool {
        let name = change.field.to_lowercase();

        self.points.contains(&change.field_id) || name == "story points" || name == "story point estimate"
    }
}

/// An instant in UTC. Jira writes `2024-03-12T09:15:30.000+0100`; what has no offset is UTC.
pub fn moment(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();

    DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .map(|instant| instant.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M"]
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
                .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok().and_then(|date| date.and_hms_opt(0, 0, 0)))
                .map(|naive| naive.and_utc())
        })
}

/// An instant in UTC the way team-hub stores them. Jira writes `2024-03-12T09:15:30.000+0100`.
pub fn instant(text: &str) -> Option<String> {
    Some(moment(text)?.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The offset Jira wrote a moment with; none, or none that can be told, is UTC.
pub fn offset(text: &str) -> Option<FixedOffset> {
    let text = text.trim();

    DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .map(|moment| *moment.offset())
        .ok()
        .or_else(|| moment(text).is_some().then(|| Utc.fix()))
}

/// The `YYYY-MM-DD` at the start of a date or instant.
pub fn day(text: &str) -> Option<String> {
    let day = text.trim().get(..10)?;

    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().map(|date| date.format("%Y-%m-%d").to_string())
}

fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn names(value: &Value) -> Vec<String> {
    items(value).iter().filter_map(|entry| text_of(&entry["name"]).or_else(|| text_of(entry))).collect()
}

pub fn user(value: &Value) -> Option<RemoteUser> {
    let account = text_of(&value["accountId"]).or_else(|| text_of(&value["key"])).or_else(|| text_of(&value["name"]))?;
    let name = text_of(&value["displayName"]).or_else(|| text_of(&value["name"])).unwrap_or_else(|| account.clone());

    Some(RemoteUser { account, name, email: text_of(&value["emailAddress"]).filter(|email| email.contains('@')) })
}

pub fn status(value: &Value) -> Option<RemoteStatus> {
    Some(RemoteStatus {
        id: text_of(&value["id"]).unwrap_or_default(),
        name: text_of(&value["name"])?,
        category: text_of(&value["statusCategory"]["key"]).unwrap_or_default(),
    })
}

pub fn version(value: &Value) -> Option<RemoteVersion> {
    Some(RemoteVersion {
        id: text_of(&value["id"]).unwrap_or_default(),
        name: text_of(&value["name"])?,
        description: text_of(&value["description"]).unwrap_or_default(),
        released: value["released"].as_bool().unwrap_or(false),
        archived: value["archived"].as_bool().unwrap_or(false),
        start_date: value["startDate"].as_str().and_then(day),
        release_date: value["releaseDate"].as_str().and_then(day),
    })
}

pub fn issue_type(value: &Value) -> Option<RemoteType> {
    let name = text_of(&value["name"])?;
    let epic = value["hierarchyLevel"].as_i64() == Some(1) || name.eq_ignore_ascii_case("epic");

    Some(RemoteType { subtask: value["subtask"].as_bool().unwrap_or(false), epic, name })
}

/// Jira Server writes a sprint as the `toString` of a Java object:
/// `com.atlassian.greenhopper.service.sprint.Sprint@1f[id=7,rapidViewId=2,state=CLOSED,name=Sprint 3,…]`.
fn sprint_from_text(text: &str) -> Option<RemoteSprint> {
    const KEYS: [&str; 12] = [
        "id",
        "rapidViewId",
        "state",
        "name",
        "goal",
        "startDate",
        "endDate",
        "completeDate",
        "activatedDate",
        "sequence",
        "autoStartStop",
        "synced",
    ];
    let inside = &text[text.find('[')? + 1..text.rfind(']')?];
    let value = |key: &str| -> Option<String> {
        let marker = format!("{key}=");
        let at = if inside.starts_with(&marker) { 0 } else { inside.find(&format!(",{marker}"))? + 1 };
        let start = at + marker.len();
        let rest = &inside[start..];
        let end = KEYS.iter().filter_map(|next| rest.find(&format!(",{next}="))).min().unwrap_or(rest.len());
        let value = rest[..end].trim();

        (!value.is_empty() && value != "<null>").then(|| value.to_string())
    };

    Some(RemoteSprint {
        id: value("id")?,
        name: value("name")?,
        state: value("state").unwrap_or_default().to_lowercase(),
        start: value("startDate").as_deref().and_then(instant),
        end: value("endDate").as_deref().and_then(instant),
        completed: value("completeDate").as_deref().and_then(instant),
        goal: value("goal").unwrap_or_default(),
    })
}

pub fn sprint(value: &Value) -> Option<RemoteSprint> {
    if let Some(text) = value.as_str() {
        return sprint_from_text(text);
    }

    Some(RemoteSprint {
        id: text_of(&value["id"])?,
        name: text_of(&value["name"])?,
        state: text_of(&value["state"]).unwrap_or_default().to_lowercase(),
        start: value["startDate"].as_str().and_then(instant),
        end: value["endDate"].as_str().and_then(instant),
        completed: value["completeDate"].as_str().and_then(instant),
        goal: text_of(&value["goal"]).unwrap_or_default(),
    })
}

pub fn comment(value: &Value) -> Option<RemoteComment> {
    let created = value["created"].as_str().and_then(instant)?;

    Some(RemoteComment {
        id: text_of(&value["id"])?,
        author: user(&value["author"]),
        body: Body::of(&value["body"]),
        updated: value["updated"].as_str().and_then(instant).unwrap_or_else(|| created.clone()),
        created,
    })
}

pub fn worklog(value: &Value) -> Option<RemoteWorklog> {
    Some(RemoteWorklog {
        id: text_of(&value["id"])?,
        author: user(&value["author"]),
        seconds: value["timeSpentSeconds"].as_i64()?,
        started: value["started"].as_str().and_then(instant)?,
        comment: Body::of(&value["comment"]),
    })
}

pub fn history(value: &Value) -> Option<RemoteHistory> {
    Some(RemoteHistory {
        id: text_of(&value["id"]).and_then(|id| id.parse().ok()).unwrap_or(0),
        author: user(&value["author"]),
        created: value["created"].as_str().and_then(instant)?,
        items: items(&value["items"])
            .iter()
            .map(|item| RemoteChange {
                field: text_of(&item["field"]).unwrap_or_default(),
                field_id: text_of(&item["fieldId"]).unwrap_or_default(),
                from: text_of(&item["from"]),
                from_text: text_of(&item["fromString"]),
                to: text_of(&item["to"]),
                to_text: text_of(&item["toString"]),
            })
            .collect(),
    })
}

/// `WEB-123` → 123.
pub fn number_of(key: &str) -> Option<i64> {
    hub_core::keys::parse_issue_key(key).map(|(_, number)| number)
}

/// How many comments or work logs a search result embeds at most; Jira Cloud's page.
const EMBEDDED_ITEMS: usize = 20;
/// How many changelog entries a search result embeds at most.
const EMBEDDED_HISTORY: usize = 100;

/// Whether a list Jira embeds in a search result may hold more than it shows: when it says so,
/// or when its page is full. Atlassian describes its `total` as the number on the page, so that
/// alone proves nothing; a page is full at Jira's own size, or at one at least as big that the
/// list names itself. A `maxResults` that merely equals the count says there is no more: Server
/// and Data Center put the whole changelog into a search result, described that way.
fn short(block: &Value, shown: usize, page: usize) -> bool {
    let count = |name: &str| block[name].as_u64().map(|count| count as usize);
    let more = count("total").is_some_and(|total| total > shown);
    let full = shown >= page || count("maxResults").is_some_and(|max| max >= page && shown >= max);

    more || (shown > 0 && full)
}

/// One issue of a search result. None when it lacks what an issue cannot do without.
pub fn issue(value: &Value, fields: &Fields) -> Option<RemoteIssue> {
    let key = text_of(&value["key"])?;
    let number = number_of(&key)?;
    let data = &value["fields"];
    let created = data["created"].as_str().and_then(instant)?;
    let updated_raw = data["updated"].as_str().unwrap_or("").to_string();
    let points = fields.points.iter().find_map(|id| data[id.as_str()].as_f64());
    let sprints = fields.sprint.as_deref().map(|id| items(&data[id]).iter().filter_map(sprint).collect()).unwrap_or_default();
    let epic_link = fields.epic_link.as_deref().and_then(|id| text_of(&data[id]));
    let links = items(&data["issuelinks"])
        .iter()
        .filter_map(|link| {
            let type_name = text_of(&link["type"]["name"]).unwrap_or_default();
            let id = text_of(&link["id"]).unwrap_or_default();

            match (text_of(&link["outwardIssue"]["key"]), text_of(&link["inwardIssue"]["key"])) {
                (Some(other_key), _) => Some(RemoteLink { id, type_name, outward: true, other_key }),
                (None, Some(other_key)) => Some(RemoteLink { id, type_name, outward: false, other_key }),
                _ => None,
            }
        })
        .collect();
    let attachments = items(&data["attachment"])
        .iter()
        .filter_map(|file| {
            Some(RemoteAttachment {
                id: text_of(&file["id"]).unwrap_or_default(),
                filename: text_of(&file["filename"])?,
                url: text_of(&file["content"]).unwrap_or_default(),
                size: file["size"].as_i64(),
                mime: text_of(&file["mimeType"]).unwrap_or_default(),
            })
        })
        .collect();
    let comments: Vec<RemoteComment> = items(&data["comment"]["comments"]).iter().filter_map(comment).collect();
    let worklogs: Vec<RemoteWorklog> = items(&data["worklog"]["worklogs"]).iter().filter_map(worklog).collect();
    let mut history: Vec<RemoteHistory> = items(&value["changelog"]["histories"]).iter().filter_map(history).collect();
    let comments_short = short(&data["comment"], comments.len(), EMBEDDED_ITEMS);
    let worklogs_short = short(&data["worklog"], worklogs.len(), EMBEDDED_ITEMS);
    let history_short = short(&value["changelog"], history.len(), EMBEDDED_HISTORY);

    // Cloud lists the newest change first; the import reads them oldest first.
    history.sort_by(|left, right| left.created.cmp(&right.created).then(left.id.cmp(&right.id)));

    Some(RemoteIssue {
        id: text_of(&value["id"]).unwrap_or_default(),
        self_url: text_of(&value["self"]).unwrap_or_default(),
        summary: text_of(&data["summary"]).unwrap_or_default(),
        description: Body::of(&data["description"]),
        type_name: text_of(&data["issuetype"]["name"]).unwrap_or_default(),
        status_name: text_of(&data["status"]["name"]).unwrap_or_default(),
        priority: text_of(&data["priority"]["name"]),
        assignee: user(&data["assignee"]),
        reporter: user(&data["reporter"]),
        labels: names(&data["labels"]),
        components: names(&data["components"]),
        fix_versions: names(&data["fixVersions"]),
        sprints,
        points,
        due_date: data["duedate"].as_str().and_then(day),
        estimate_seconds: data["timeoriginalestimate"].as_i64().filter(|seconds| *seconds > 0),
        parent_key: text_of(&data["parent"]["key"]).or(epic_link),
        updated: instant(&updated_raw).unwrap_or_else(|| created.clone()),
        updated_raw,
        resolved: data["resolutiondate"].as_str().and_then(instant),
        comments_short,
        worklogs_short,
        history_short,
        missing: None,
        comments,
        worklogs,
        links,
        attachments,
        history,
        created,
        key,
        number,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn instants_are_stored_in_utc() {
        assert_eq!(instant("2024-03-12T09:15:30.000+0100").as_deref(), Some("2024-03-12T08:15:30.000Z"));
        assert_eq!(instant("2024-03-12T09:15:30.123Z").as_deref(), Some("2024-03-12T09:15:30.123Z"));
        assert_eq!(instant("2024-03-12T09:15:30.000-05:00").as_deref(), Some("2024-03-12T14:15:30.000Z"));
        assert_eq!(instant("2024-03-12 09:15").as_deref(), Some("2024-03-12T09:15:00.000Z"));
        assert_eq!(instant("2024-03-12").as_deref(), Some("2024-03-12T00:00:00.000Z"));
        assert_eq!(instant("yesterday"), None);
        assert_eq!(day("2024-03-12T09:15:30.000+0100").as_deref(), Some("2024-03-12"));
        assert_eq!(day("12/03/2024"), None);
    }

    #[test]
    fn the_custom_fields_are_found_by_what_they_are() {
        let fields = Fields::discover(&json!([
            { "id": "summary", "name": "Summary", "custom": false },
            { "id": "customfield_10016", "name": "Story point estimate", "custom": true, "schema": { "type": "number" } },
            { "id": "customfield_10026", "name": "Story Points", "custom": true, "schema": { "type": "number" } },
            { "id": "customfield_10020", "name": "Sprint", "custom": true, "schema": { "custom": "com.pyxis.greenhopper.jira:gh-sprint" } },
            { "id": "customfield_10014", "name": "Epic Link", "custom": true, "schema": { "custom": "com.pyxis.greenhopper.jira:gh-epic-link" } },
        ]));

        assert_eq!(fields.points, vec!["customfield_10026", "customfield_10016"]);
        assert_eq!(fields.sprint.as_deref(), Some("customfield_10020"));
        assert_eq!(fields.epic_link.as_deref(), Some("customfield_10014"));
        assert_eq!(Fields::discover(&json!({ "not": "a list" })), Fields::default());
    }

    #[test]
    fn an_embedded_list_is_short_only_when_more_is_known_or_its_page_is_full() {
        let block = |total: u64, max: Option<u64>| match max {
            Some(max) => json!({ "total": total, "maxResults": max }),
            None => json!({ "total": total }),
        };

        // Said to be more than are shown.
        assert!(short(&block(25, Some(20)), 20, 20));
        assert!(short(&block(7, None), 0, 20));
        // Jira's own page, full: Atlassian describes `total` as the number on the page, so a full page says nothing about what follows it.
        assert!(short(&block(20, Some(20)), 20, 20));
        assert!(short(&block(100, Some(100)), 100, 100));
        assert!(short(&block(20, None), 20, 20));
        assert!(short(&block(100, None), 100, 100));
        // A list that names a page at least as big, and has filled it.
        assert!(short(&block(50, Some(50)), 50, 20));
        // Short of the page, nothing says there is more. Server and Data Center put the whole changelog into a search result and say so, `maxResults` equalling the count: that is no sign of more, nor is a page smaller than Jira's.
        assert!(!short(&block(5, Some(5)), 5, 100));
        assert!(!short(&block(3, Some(20)), 3, 20));
        assert!(!short(&block(5, Some(20)), 5, 100));
        assert!(!short(&block(19, None), 19, 20));
        assert!(!short(&block(99, None), 99, 100));
        assert!(!short(&block(10, Some(10)), 10, 20));
        // Nothing shown and nothing said: an issue without comments.
        assert!(!short(&json!({}), 0, 20));
        assert!(!short(&block(0, Some(0)), 0, 20));
    }

    #[test]
    fn a_server_sprint_is_read_from_its_text() {
        let text = "com.atlassian.greenhopper.service.sprint.Sprint@1f2e[id=7,rapidViewId=2,state=CLOSED,name=Sprint 3, the long one,goal=Ship, then rest,startDate=2024-03-01T10:00:00.000+01:00,endDate=2024-03-15T10:00:00.000+01:00,completeDate=2024-03-15T12:30:00.000+01:00,activatedDate=<null>,sequence=7]";
        let sprint = sprint(&json!(text)).unwrap();

        assert_eq!((sprint.id.as_str(), sprint.name.as_str(), sprint.state.as_str()), ("7", "Sprint 3, the long one", "closed"));
        assert_eq!(sprint.goal, "Ship, then rest");
        assert_eq!(sprint.start.as_deref(), Some("2024-03-01T09:00:00.000Z"));
        assert_eq!(sprint.completed.as_deref(), Some("2024-03-15T11:30:00.000Z"));
        assert_eq!(super::sprint(&json!("Sprint@1[id=9,state=FUTURE,name=Next,startDate=<null>,endDate=<null>]")).unwrap().start, None);
        assert_eq!(super::sprint(&json!("garbage")), None);
    }
}
