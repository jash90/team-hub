//! What the module sends and takes. The types that go out are exported to `web/src/bindings/`.

use hub_core::Id;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// What a field holds; fixed once the field is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum CustomFieldType {
    Text,
    Number,
    Date,
    Select,
}

impl CustomFieldType {
    pub const ALL: [Self; 4] = [Self::Text, Self::Number, Self::Date, Self::Select];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Date => "date",
            Self::Select => "select",
        }
    }
}

impl FromSql for CustomFieldType {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;

        Self::ALL.into_iter().find(|kind| kind.as_str() == text).ok_or(FromSqlError::InvalidType)
    }
}

/// An option of a field, as the project's settings show it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CustomFieldOption {
    pub id: Id,
    pub name: String,
    /// No longer offered; the issues that have it keep it.
    pub archived: bool,
    /// How many issues have it. One that some have can only be archived.
    pub issues: i64,
}

/// A field of a project, as the project's settings show it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CustomField {
    pub id: Id,
    /// Its name in the query language (`cf.<key>`) and where values are sent.
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: CustomFieldType,
    /// Hidden everywhere but in the settings, its values kept.
    pub archived: bool,
    /// Of a select, in the order they are offered; none for the other types.
    pub options: Vec<CustomFieldOption>,
    /// How many issues have a value of it.
    pub issues: i64,
}

/// A field with its value on one issue: `panels.fields` of the issue is a list of these.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CustomFieldValue {
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: CustomFieldType,
    /// A text, a number, a day (YYYY-MM-DD), the name of an option, or null.
    #[ts(type = "string | number | null")]
    pub value: Value,
    /// Of a select, the names on offer. An option archived since it was set is the value, but is not here.
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewField {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: CustomFieldType,
    /// Made from the name when left out.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub options: Vec<OptionInput>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FieldPatch {
    pub name: Option<String>,
    pub archived: Option<bool>,
    /// The whole list, in order: one without an id is new, and one that is left out goes.
    pub options: Option<Vec<OptionInput>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionInput {
    #[serde(default)]
    pub id: Option<Id>,
    pub name: String,
    #[serde(default)]
    pub archived: bool,
}
