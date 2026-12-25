//! The values of a project's fields on an issue: written with the issue (`Module::write_issue`), and
//! read for its page.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use hub_app::db::query_all;
use hub_app::{ApiError, ApiResult, ModuleChange, Tx};
use hub_core::text::fold;
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::definitions::{fields_of, Field};
use crate::types::{CustomFieldType, CustomFieldValue};

const MAX_TEXT: usize = 255;

/// A value as it is kept: a text or a day, a number, or the id of an option.
#[derive(Debug, Clone, PartialEq)]
enum Kept {
    Text(String),
    Number(f64),
    Choice(Id),
}

impl Kept {
    fn option_name(field: &Field, id: Id) -> String {
        field.options.iter().find(|option| option.id == id).map(|option| option.name.clone()).unwrap_or_default()
    }

    /// As it is sent out: an option by its name.
    fn json(&self, field: &Field) -> Value {
        match self {
            Self::Text(text) => json!(text),
            Self::Number(number) => json!(number),
            Self::Choice(id) => json!(Self::option_name(field, *id)),
        }
    }

    /// As the history of the issue says it.
    fn text(&self, field: &Field) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(number) => number.to_string(),
            Self::Choice(id) => Self::option_name(field, *id),
        }
    }
}

/// What the issue has, by field.
fn kept(connection: &Connection, issue_id: Id) -> ApiResult<HashMap<Id, Kept>> {
    let rows = query_all(connection, "SELECT field_id, text, number, option_id FROM fields_value WHERE issue_id = ?1", [issue_id], |row| {
        let value = match (row.get(2)?, row.get(3)?) {
            (_, Some(option_id)) => Kept::Choice(option_id),
            (Some(number), None) => Kept::Number(number),
            (None, None) => Kept::Text(row.get(1)?),
        };

        Ok((row.get(0)?, value))
    })?;

    Ok(rows.into_iter().collect())
}

/// What `value` sets the field to, or none when it takes the value off. `old` is what the issue has:
/// an option archived since it was set may stay.
fn read(field: &Field, value: &Value, old: Option<&Kept>) -> ApiResult<Option<Kept>> {
    if value.is_null() {
        return Ok(None);
    }

    let name = &field.name;

    match field.kind {
        CustomFieldType::Text => {
            let text = value.as_str().ok_or_else(|| ApiError::bad_request(format!("\"{name}\" takes a text")))?;
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");

            if text.chars().count() > MAX_TEXT {
                return Err(ApiError::bad_request(format!("\"{name}\" is longer than {MAX_TEXT} characters")));
            }

            Ok(Some(text).filter(|text| !text.is_empty()).map(Kept::Text))
        }
        CustomFieldType::Number => {
            let number = value.as_f64().filter(|number| number.is_finite());

            number.map(|number| Some(Kept::Number(number))).ok_or_else(|| ApiError::bad_request(format!("\"{name}\" takes a number")))
        }
        CustomFieldType::Date => {
            let text = value.as_str().ok_or_else(|| ApiError::bad_request(format!("\"{name}\" takes a date (YYYY-MM-DD)")))?;
            // Days are compared as text, which holds for years of four digits.
            let day = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok().filter(|day| (1..=9999).contains(&day.year()));

            day.map(|day| Some(Kept::Text(day.to_string())))
                .ok_or_else(|| ApiError::bad_request(format!("\"{text}\" is not a date (expected YYYY-MM-DD)")))
        }
        CustomFieldType::Select => {
            let text = value.as_str().ok_or_else(|| ApiError::bad_request(format!("\"{name}\" takes the name of an option")))?;
            let wanted = text.trim().to_lowercase();
            let option = field
                .options
                .iter()
                .find(|option| option.name.to_lowercase() == wanted)
                .ok_or_else(|| ApiError::bad_request(format!("\"{name}\" has no option \"{text}\"")))?;
            let choice = Kept::Choice(option.id);

            if option.archived && old != Some(&choice) {
                return Err(ApiError::bad_request(format!("The option \"{}\" of \"{name}\" is archived", option.name)));
            }

            Ok(Some(choice))
        }
    }
}

/// Sets the fields named in `value`, `{ "<key>": value }`, on an issue of the project, and answers what
/// changed. Three queries, and one for each value that is not what it was.
pub fn write(tx: &Tx, project_id: Id, issue_id: Id, value: &Value) -> ApiResult<Vec<ModuleChange>> {
    let given = value.as_object().ok_or_else(|| ApiError::bad_request("The fields of an issue are sent as an object: a value for each key"))?;
    let fields = fields_of(tx, project_id)?;
    let before = kept(tx, issue_id)?;
    let mut changes = Vec::new();

    for (key, value) in given {
        // Also of a field another project has: which ones there are is not for everybody to know.
        let field = fields
            .iter()
            .find(|field| field.key == *key)
            .ok_or_else(|| ApiError::bad_request(format!("The project has no field with the key \"{key}\"")))?;

        if field.archived {
            return Err(ApiError::bad_request(format!("The field \"{}\" is archived", field.name)));
        }

        let old = before.get(&field.id);
        let new = read(field, value, old)?;

        if old == new.as_ref() {
            continue;
        }

        match &new {
            None => tx.execute("DELETE FROM fields_value WHERE issue_id = ?1 AND field_id = ?2", (issue_id, field.id))?,
            Some(new) => {
                let (text, number, option_id) = match new {
                    Kept::Text(text) => (Some(text), None, None),
                    Kept::Number(number) => (None, Some(number), None),
                    Kept::Choice(id) => (None, None, Some(id)),
                };

                tx.execute(
                    "INSERT OR REPLACE INTO fields_value (issue_id, field_id, text, folded, number, option_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    (issue_id, field.id, text, text.map(|text| fold(text)), number, option_id),
                )?
            }
        };

        changes.push(ModuleChange { name: field.name.clone(), old: old.map(|old| old.text(field)), new: new.map(|new| new.text(field)) });
    }

    Ok(changes)
}

/// The fields of the project with their values on one of its issues, archived ones left out. Three
/// queries however many fields and options there are.
pub fn on_issue(connection: &Connection, project_id: Id, issue_id: Id) -> ApiResult<Vec<CustomFieldValue>> {
    let fields = fields_of(connection, project_id)?;

    if fields.iter().all(|field| field.archived) {
        return Ok(Vec::new());
    }

    let kept = kept(connection, issue_id)?;

    Ok(fields
        .into_iter()
        .filter(|field| !field.archived)
        .map(|field| CustomFieldValue {
            value: kept.get(&field.id).map_or(Value::Null, |value| value.json(&field)),
            options: field.offered(),
            key: field.key,
            name: field.name,
            kind: field.kind,
        })
        .collect())
}
