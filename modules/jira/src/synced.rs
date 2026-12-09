//! What an issue was like, here and in Jira, when the two last agreed, field by field. A field
//! that is no longer what it was then was changed since: here, in Jira or in both, and that
//! decides which way it goes.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use hub_app::db::{query_all, query_one};
use hub_app::{ApiResult, Tx};
use hub_core::Id;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::to_adf::markdown_to_adf;

/// The fields kept in step, as the rows here have them (ids are of rows here).
pub type Snapshot = BTreeMap<String, Value>;

/// The columns of `issue` among them, each with its field.
const COLUMNS: [(&str, &str); 13] = [
    ("type", "type_id"),
    ("status", "status_id"),
    ("priority", "priority"),
    ("summary", "summary"),
    ("description", "description"),
    ("assignee", "assignee_id"),
    ("reporter", "reporter_id"),
    ("parent", "parent_id"),
    ("sprint", "sprint_id"),
    ("version", "version_id"),
    ("points", "points"),
    ("due", "due_date"),
    ("estimate", "estimate_minutes"),
];

/// How the list of files Jira has begins, which the import puts under a description.
pub const FILES_HEADING: &str = "## Attachments in Jira";

pub fn snapshot(connection: &Connection, issue_id: Id) -> ApiResult<Snapshot> {
    let columns: Vec<&str> = COLUMNS.iter().map(|(_, column)| *column).collect();
    let values: Vec<Value> = connection.query_row(&format!("SELECT {} FROM issue WHERE id = ?1", columns.join(", ")), [issue_id], |row| {
        (0..COLUMNS.len())
            .map(|index| {
                Ok(match row.get::<_, Sql>(index)? {
                    Sql::Null | Sql::Blob(_) => Value::Null,
                    Sql::Integer(number) => json!(number),
                    Sql::Real(number) => json!(number),
                    Sql::Text(text) => json!(text),
                })
            })
            .collect()
    })?;
    let mut fields: Snapshot = COLUMNS.iter().map(|(field, _)| field.to_string()).zip(values).collect();
    let labels: Vec<String> =
        query_all(connection, "SELECT label FROM issue_label WHERE issue_id = ?1 ORDER BY label COLLATE NOCASE", [issue_id], |row| row.get(0))?;
    let components: Vec<Id> =
        query_all(connection, "SELECT component_id FROM issue_component WHERE issue_id = ?1 ORDER BY component_id", [issue_id], |row| row.get(0))?;

    fields.insert("labels".to_string(), json!(labels));
    fields.insert("components".to_string(), json!(components));

    Ok(fields)
}

/// The state both sides last agreed on. A field missing from one side is taken to be what it is
/// there now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Synced {
    pub local: Snapshot,
    /// Jira's value as the import reads it, which is not always the one here: Jira may spell a
    /// text differently, or know no place for a value.
    pub remote: Snapshot,
}

impl Synced {
    pub fn load(connection: &Connection, issue_id: Id) -> ApiResult<Option<Self>> {
        let text: Option<Option<String>> = query_one(connection, "SELECT synced FROM jira_issue WHERE issue_id = ?1", [issue_id], |row| row.get(0))?;

        Ok(text.flatten().and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn store(&self, tx: &Tx, issue_id: Id) -> ApiResult<()> {
        tx.execute("UPDATE jira_issue SET synced = ?1 WHERE issue_id = ?2", (serde_json::to_string(self)?, issue_id))?;

        Ok(())
    }

    /// Both sides are the same.
    pub fn same(state: Snapshot) -> Self {
        Self { local: state.clone(), remote: state }
    }
}

/// A description without the list of files the import puts under it, and whether it had one.
/// Only the lines the import writes go (`listed_file`): an item a person added to the list is
/// theirs, and stays with the text above it. Text that is not a list item, below the list, keeps
/// it all theirs.
pub fn split_files(description: &str) -> (Cow<'_, str>, bool) {
    let heading = match description.rfind(FILES_HEADING) {
        Some(0) => 0,
        Some(index) if description[..index].ends_with("\n\n") => index,
        _ => return (Cow::Borrowed(description), false),
    };
    let list = description[heading + FILES_HEADING.len()..].trim();

    // Only what the import wrote: somebody may have gone on writing below it.
    if !list.lines().all(|line| line.starts_with("- ")) || !list.lines().any(listed_file) {
        return (Cow::Borrowed(description), false);
    }

    let text = description[..heading].trim_end();
    let theirs: Vec<&str> = list.lines().filter(|line| !listed_file(line)).collect();

    match (text.is_empty(), theirs.is_empty()) {
        (_, true) => (Cow::Borrowed(text), true),
        (true, false) => (Cow::Owned(theirs.join("\n")), true),
        (false, false) => (Cow::Owned(format!("{text}\n\n{}", theirs.join("\n"))), true),
    }
}

/// Whether a line is one the import writes for a file of Jira's: `- [name](link)` with a link to
/// a file of Jira's (`…/attachment/…`, on the site or through Atlassian's gateway), or `- name`,
/// either with the size after it, ` (12 B)`, ` (200 KB)`, ` (26.0 MB)`. The size is left out when
/// Jira gave none; the link when there is none that opens. A line with neither is not told from
/// one a person wrote, and is taken for theirs.
fn listed_file(line: &str) -> bool {
    let Some(item) = line.trim_end().strip_prefix("- ") else { return false };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let size = |text: &str| match text.strip_suffix(" MB") {
        Some(number) => number.split_once('.').is_some_and(|(whole, tenths)| digits(whole) && digits(tenths)),
        None => text.strip_suffix(" KB").or_else(|| text.strip_suffix(" B")).is_some_and(digits),
    };
    let (item, sized) = match item.strip_suffix(')').and_then(|rest| rest.rsplit_once(" (")) {
        Some((rest, text)) if size(text) => (rest, true),
        _ => (item, false),
    };

    match item.strip_prefix('[').and_then(|rest| rest.split_once("](")) {
        Some((name, link)) => {
            !name.contains(['[', ']'])
                && link.strip_suffix(')').is_some_and(|link| link.contains("/attachment/") && !link.contains([' ', ')']) && link.contains("://"))
        }
        None => sized,
    }
}

/// Whether two values of a field are the same to Jira: texts that make the same document are.
pub fn equal(field: &str, left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }

    match (field, left.as_str(), right.as_str()) {
        ("description", Some(left), Some(right)) => same_text(&split_files(left).0, &split_files(right).0),
        _ => false,
    }
}

pub fn same_text(left: &str, right: &str) -> bool {
    left.trim() == right.trim() || markdown_to_adf(left, &|_| None) == markdown_to_adf(right, &|_| None)
}

/// Stands for a value of Jira's nobody has read yet, of an issue just created there.
pub fn initial() -> Value {
    json!({ "initial": true })
}

/// Which way each field went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Merged {
    /// What the issue is to be here.
    pub state: Snapshot,
    pub synced: Synced,
    /// Fields changed here only: Jira does not have them yet.
    pub ahead: Vec<String>,
    /// Fields changed here and in Jira, to different values.
    pub conflicts: Vec<String>,
    /// Fields just sent that Jira has as they were before.
    pub ignored: Vec<String>,
}

/// Fields of one value each, which Jira either takes as it is sent or does not take.
const TAKEN_AS_SENT: [&str; 7] = ["type", "priority", "assignee", "parent", "points", "due", "estimate"];

/// Puts together the issue as it is here and as Jira has it. `agreed` are values that were just
/// sent to Jira: what it has of those fields now is what became of them. With `unknown` nothing
/// says who changed what, and every difference is a conflict.
pub fn merge(base: &Synced, local: &Snapshot, remote: &Snapshot, agreed: &HashMap<String, Value>, unknown: bool) -> Merged {
    let mut merged = Merged::default();

    for (field, theirs) in remote {
        let ours = local.get(field).unwrap_or(&Value::Null);
        let ignored = TAKEN_AS_SENT.contains(&field.as_str())
            && agreed.get(field).is_some_and(|sent| !equal(field, sent, theirs))
            && base.remote.get(field) == Some(theirs)
            && base.local.contains_key(field);

        if ignored {
            merged.ignored.push(field.clone());
        }

        let sent = agreed.get(field).filter(|_| !ignored);
        let base_local = sent.or_else(|| base.local.get(field)).cloned().unwrap_or_else(|| if unknown { Value::Null } else { theirs.clone() });
        let base_remote = match sent {
            Some(_) => theirs.clone(),
            None => base.remote.get(field).cloned().unwrap_or_else(|| theirs.clone()),
        };
        let here = !equal(field, ours, &base_local);
        // What Jira had at first is taken for a change there only where there is none here.
        let base_remote = if here && base_remote == initial() { theirs.clone() } else { base_remote };
        let there = !equal(field, theirs, &base_remote);
        let conflict = !equal(field, ours, theirs) && ((unknown && !base.local.contains_key(field) && sent.is_none()) || (here && there));

        let (state, local_side, remote_side) = if conflict {
            merged.conflicts.push(field.clone());

            if unknown && !base.local.contains_key(field) {
                // Neither value here: both sides go on counting as changed.
                (ours, json!({ "unknown": true }), json!({ "unknown": true }))
            } else {
                (ours, base_local, base_remote)
            }
        } else if here && !there && !equal(field, ours, theirs) {
            merged.ahead.push(field.clone());

            (ours, base_local, theirs.clone())
        } else if there && !here {
            (theirs, theirs.clone(), theirs.clone())
        } else {
            (ours, ours.clone(), theirs.clone())
        };

        merged.state.insert(field.clone(), state.clone());
        merged.synced.local.insert(field.clone(), local_side);
        merged.synced.remote.insert(field.clone(), remote_side);
    }

    merged
}

/// The fields that are here what Jira does not have, and are in no conflict.
pub fn ahead(connection: &Connection, issue_id: Id) -> ApiResult<Vec<String>> {
    let Some(base) = Synced::load(connection, issue_id)? else { return Ok(Vec::new()) };
    let now = snapshot(connection, issue_id)?;
    let conflicts: Vec<String> = query_all(connection, "SELECT field FROM jira_conflict WHERE issue_id = ?1", [issue_id], |row| row.get(0))?;

    Ok(now
        .into_iter()
        .filter(|(field, value)| base.local.get(field).is_some_and(|known| !equal(field, value, known)) && !conflicts.contains(field))
        .map(|(field, _)| field)
        .collect())
}

/// Writes down which fields of an issue are in conflict now, with what each side has.
pub fn note_conflicts(tx: &Tx, issue_id: Id, fields: &[String], local: &Snapshot, remote: &Snapshot) -> ApiResult<()> {
    let known: Vec<String> =
        query_all(tx, "SELECT field FROM jira_conflict WHERE issue_id = ?1 AND field NOT LIKE 'comment:%'", [issue_id], |row| row.get(0))?;

    for field in known.iter().filter(|field| !fields.contains(field)) {
        tx.execute("DELETE FROM jira_conflict WHERE issue_id = ?1 AND field = ?2", (issue_id, field))?;
    }

    for field in fields {
        note_conflict(tx, issue_id, field, local.get(field).unwrap_or(&Value::Null), remote.get(field).unwrap_or(&Value::Null))?;
    }

    Ok(())
}

pub fn note_conflict(tx: &Tx, issue_id: Id, field: &str, local: &Value, remote: &Value) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO jira_conflict (issue_id, field, local, remote, since) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (issue_id, field) DO UPDATE SET local = ?3, remote = ?4",
        (issue_id, field, local.to_string(), remote.to_string(), &tx.now),
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(pairs: &[(&str, Value)]) -> Snapshot {
        pairs.iter().map(|(field, value)| (field.to_string(), value.clone())).collect()
    }

    fn one(base: (&str, &str), local: &str, remote: &str) -> Merged {
        let synced = Synced { local: state(&[("summary", json!(base.0))]), remote: state(&[("summary", json!(base.1))]) };

        merge(&synced, &state(&[("summary", json!(local))]), &state(&[("summary", json!(remote))]), &HashMap::new(), false)
    }

    #[test]
    fn a_field_goes_the_way_of_the_side_that_changed_it() {
        assert_eq!(one(("a", "a"), "a", "b").state["summary"], "b");
        assert_eq!((one(("a", "a"), "b", "a").state["summary"].clone(), one(("a", "a"), "b", "a").ahead.len()), (json!("b"), 1));
        assert!(one(("a", "a"), "a", "a").ahead.is_empty());

        // The same change on both sides is none.
        let both = one(("a", "a"), "b", "b");
        assert!(both.conflicts.is_empty() && both.ahead.is_empty());
        assert_eq!(both.synced.local["summary"], "b");

        // Two different ones are for a person, and stay so until decided.
        let conflict = one(("a", "a"), "b", "c");
        assert_eq!((conflict.conflicts.clone(), conflict.state["summary"].clone()), (vec!["summary".to_string()], json!("b")));
        assert_eq!((conflict.synced.local["summary"].clone(), conflict.synced.remote["summary"].clone()), (json!("a"), json!("a")));
    }

    #[test]
    fn a_value_jira_keeps_otherwise_is_no_change_of_either_side() {
        let merged = one(("ours", "theirs"), "ours", "theirs");

        assert_eq!((merged.state["summary"].clone(), merged.ahead.len(), merged.conflicts.len()), (json!("ours"), 0, 0));
    }

    #[test]
    fn what_jira_did_not_make_stays_to_be_sent() {
        let synced = Synced { local: state(&[("parent", json!(4))]), remote: state(&[("parent", json!(4))]) };
        let sent = HashMap::from([("parent".to_string(), Value::Null)]);
        let after = |theirs: Value| merge(&synced, &state(&[("parent", Value::Null)]), &state(&[("parent", theirs)]), &sent, false);

        assert_eq!((after(json!(4)).ignored, after(json!(4)).ahead), (vec!["parent".to_string()], vec!["parent".to_string()]));
        assert_eq!((after(Value::Null).ignored, after(Value::Null).ahead), (vec![], vec![]));
        assert_eq!(after(json!(5)).ignored, Vec::<String>::new());
    }

    #[test]
    fn what_was_sent_is_agreed_whatever_jira_made_of_it() {
        let base = Synced::same(state(&[("summary", json!("a"))]));
        let sent = HashMap::from([("summary".to_string(), json!("b"))]);
        let merged = merge(&base, &state(&[("summary", json!("b"))]), &state(&[("summary", json!("B."))]), &sent, false);

        assert_eq!((merged.state["summary"].clone(), merged.ahead.len(), merged.conflicts.len()), (json!("b"), 0, 0));

        // Changed here again while it was sent: that is still to go.
        let merged = merge(&base, &state(&[("summary", json!("c"))]), &state(&[("summary", json!("b"))]), &sent, false);
        assert_eq!((merged.state["summary"].clone(), merged.ahead.len()), (json!("c"), 1));
    }

    #[test]
    fn without_a_base_a_difference_is_for_a_person() {
        let (local, remote) = (state(&[("summary", json!("a")), ("priority", json!(3))]), state(&[("summary", json!("b")), ("priority", json!(3))]));
        let merged = merge(&Synced::default(), &local, &remote, &HashMap::new(), true);

        assert_eq!(merged.conflicts, ["summary"]);
        assert_eq!(merged.synced.local["priority"], 3);

        // And stays so the next time, when there is a base of sorts.
        let again = merge(&merged.synced, &local, &remote, &HashMap::new(), false);
        assert_eq!((again.conflicts, again.ahead.len()), (vec!["summary".to_string()], 0));

        // With nothing but Jira's version known to be the stored one, the difference was made here.
        let merged = merge(&Synced::default(), &local, &remote, &HashMap::new(), false);
        assert_eq!((merged.ahead, merged.conflicts.len()), (vec!["summary".to_string()], 0));
    }

    #[test]
    fn descriptions_are_compared_as_documents_and_without_the_list_of_files() {
        let files = format!("Text\n\n{FILES_HEADING}\n\n- [a.png](https://x.example/rest/api/3/attachment/content/1) (12 B)");

        assert_eq!(split_files(&files), (Cow::Borrowed("Text"), true));
        assert!(!split_files(&format!("{files}\n\nMore")).1);
        assert!(equal("description", &json!("Text"), &json!(files)));
        assert!(equal("description", &json!("* one\n* two"), &json!("- one\n- two")));
        assert!(!equal("description", &json!("- one"), &json!("- two")));
        assert!(!equal("summary", &json!("* one"), &json!("- one")));
    }

    #[test]
    fn only_the_lines_the_import_writes_are_the_list_of_files() {
        let list = |lines: &str| format!("Text\n\n{FILES_HEADING}\n\n{lines}");

        // As the import writes them, now and before (the link Jira gave, through the gateway too).
        for line in [
            "- [spec.pdf](https://acme.atlassian.net/rest/api/3/attachment/content/10020) (200 KB)",
            "- [big.zip](https://api.atlassian.com/ex/jira/97223a88/rest/api/3/attachment/content/7) (26.0 MB)",
            "- [huge.bin](https://jira.example.com/secure/attachment/100020/huge.bin)",
            "- [a (1).txt](https://jira.example.com/secure/attachment/1/a%20(1%29.txt) (12 B)",
            "- notes.txt (30 B)",
        ] {
            assert_eq!(split_files(&list(line)), (Cow::Borrowed("Text"), true), "{line}");
        }

        // What a person added to the list is theirs: it stays, with the text.
        let mixed = list("- [spec.pdf](https://acme.atlassian.net/rest/api/3/attachment/content/1) (200 KB)\n- [design doc](https://drive.example.com/d/1)\n- see PR #12");

        assert_eq!(split_files(&mixed), (Cow::Owned("Text\n\n- [design doc](https://drive.example.com/d/1)\n- see PR #12".to_string()), true));
        assert!(equal("description", &json!(mixed), &json!("Text\n\n- [design doc](https://drive.example.com/d/1)\n- see PR #12")));
        assert!(!equal("description", &json!(mixed), &json!("Text")));

        // A list with nothing the import wrote in it is the person's own.
        assert_eq!(split_files(&list("- my own note")), (Cow::Owned(list("- my own note")), false));
    }
}
