//! The fields of a project and their options: reading them, and what an administrator does to them.
//! The caller has checked that the actor is one.

use std::collections::{HashMap, HashSet};

use hub_app::db::query_all;
use hub_app::services::projects::clean_label;
use hub_app::{ApiError, ApiResult, Tx};
use hub_core::text::slugify;
use hub_core::Id;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::types::{CustomField, CustomFieldOption, CustomFieldType, FieldPatch, NewField, OptionInput};

const MAX_FIELDS: usize = 50;
const MAX_OPTIONS: usize = 100;
const MAX_KEY: usize = 40;

/// An option of a field.
#[derive(Debug, Clone)]
pub struct Choice {
    pub id: Id,
    pub name: String,
    pub archived: bool,
}

/// A field of a project, with its options in order.
#[derive(Debug, Clone)]
pub struct Field {
    pub id: Id,
    pub key: String,
    pub name: String,
    pub kind: CustomFieldType,
    pub position: i64,
    pub archived: bool,
    pub options: Vec<Choice>,
}

impl Field {
    /// The names of the options that are on offer.
    pub fn offered(&self) -> Vec<String> {
        self.options.iter().filter(|option| !option.archived).map(|option| option.name.clone()).collect()
    }
}

/// Every field of the project in order, archived ones too, in two queries however many there are.
pub fn fields_of(connection: &Connection, project_id: Id) -> ApiResult<Vec<Field>> {
    let mut fields = query_all(
        connection,
        "SELECT id, key, name, type, position, archived FROM fields_field WHERE project_id = ?1 ORDER BY position, id",
        [project_id],
        |row| {
            Ok(Field {
                id: row.get(0)?,
                key: row.get(1)?,
                name: row.get(2)?,
                kind: row.get(3)?,
                position: row.get(4)?,
                archived: row.get(5)?,
                options: Vec::new(),
            })
        },
    )?;

    if fields.iter().any(|field| field.kind == CustomFieldType::Select) {
        let mut options: HashMap<Id, Vec<Choice>> = HashMap::new();
        let rows = query_all(
            connection,
            "SELECT o.field_id, o.id, o.name, o.archived FROM fields_option o JOIN fields_field f ON f.id = o.field_id
             WHERE f.project_id = ?1 ORDER BY o.position, o.id",
            [project_id],
            |row| Ok((row.get::<_, Id>(0)?, Choice { id: row.get(1)?, name: row.get(2)?, archived: row.get(3)? })),
        )?;

        for (field_id, option) in rows {
            options.entry(field_id).or_default().push(option);
        }

        for field in &mut fields {
            field.options = options.remove(&field.id).unwrap_or_default();
        }
    }

    Ok(fields)
}

/// The fields of the project as its settings show them, with how many issues have a value.
pub fn listed(connection: &Connection, project_id: Id) -> ApiResult<Vec<CustomField>> {
    let used: HashMap<(Id, Option<Id>), i64> = query_all(
        connection,
        "SELECT v.field_id, v.option_id, count(*) FROM fields_value v JOIN fields_field f ON f.id = v.field_id
         WHERE f.project_id = ?1 GROUP BY v.field_id, v.option_id",
        [project_id],
        |row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)),
    )?
    .into_iter()
    .collect();

    Ok(fields_of(connection, project_id)?
        .into_iter()
        .map(|field| CustomField {
            issues: used.iter().filter(|((of, _), _)| *of == field.id).map(|(_, count)| count).sum(),
            options: field
                .options
                .into_iter()
                .map(|option| CustomFieldOption {
                    issues: used.get(&(field.id, Some(option.id))).copied().unwrap_or(0),
                    id: option.id,
                    name: option.name,
                    archived: option.archived,
                })
                .collect(),
            id: field.id,
            key: field.key,
            name: field.name,
            kind: field.kind,
            archived: field.archived,
        })
        .collect())
}

/// The definitions of a project as its audit log compares them: `<key>.<what>` for each field.
pub fn state(connection: &Connection, project_id: Id) -> ApiResult<Value> {
    let mut state = Map::new();

    for field in fields_of(connection, project_id)? {
        let options = |archived: bool| {
            let names: Vec<&str> = field.options.iter().filter(|option| option.archived == archived).map(|option| option.name.as_str()).collect();

            if names.is_empty() {
                Value::Null
            } else {
                json!(names)
            }
        };

        for (what, value) in [
            ("name", json!(field.name)),
            ("type", json!(field.kind)),
            ("position", json!(field.position)),
            ("archived", json!(field.archived)),
            ("options", options(false)),
            ("archivedOptions", options(true)),
        ] {
            state.insert(format!("{}.{what}", field.key), value);
        }
    }

    Ok(Value::Object(state))
}

fn same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// A name no other field of the project has: the history of an issue tells fields apart by it.
fn free_name<'a>(name: &str, mut others: impl Iterator<Item = &'a Field>) -> ApiResult<String> {
    let name = clean_label(name, "A field")?;

    if others.any(|field| same_name(&field.name, &name)) {
        return Err(ApiError::conflict(format!("There is already a field called \"{name}\"")));
    }

    Ok(name)
}

fn key_taken(fields: &[Field], key: &str) -> bool {
    fields.iter().any(|field| field.key == key)
}

/// A key made from the name of a new field, with a number when another field has it.
fn key_from(name: &str, fields: &[Field]) -> String {
    // A name without a Latin letter or a digit makes no key.
    let made = Some(slugify(name, MAX_KEY)).filter(|key| !key.is_empty()).unwrap_or_else(|| "field".to_string());
    let mut key = made.clone();
    let mut number = 2;

    while key_taken(fields, &key) {
        key = format!("{made}-{number}");
        number += 1;
    }

    key
}

/// The key somebody chose for a new field, when it can be one.
fn chosen_key(key: &str, fields: &[Field]) -> ApiResult<String> {
    if key.is_empty() || slugify(key, MAX_KEY) != key {
        return Err(ApiError::bad_request(format!(
            "A key has lower-case letters and digits, with single dashes between them, up to {MAX_KEY} characters"
        )));
    }

    if key_taken(fields, key) {
        return Err(ApiError::conflict(format!("There is already a field with the key \"{key}\"")));
    }

    Ok(key.to_string())
}

pub fn add(tx: &Tx, project_id: Id, new: &NewField) -> ApiResult<()> {
    let fields = fields_of(tx, project_id)?;

    if fields.len() >= MAX_FIELDS {
        return Err(ApiError::conflict(format!("A project has at most {MAX_FIELDS} fields")));
    }

    let name = free_name(&new.name, fields.iter())?;
    let key = match &new.key {
        Some(key) => chosen_key(key, &fields)?,
        None => key_from(&name, &fields),
    };
    let position = fields.last().map_or(0, |last| last.position + 1);

    tx.execute(
        "INSERT INTO fields_field (project_id, key, name, type, position) VALUES (?1, ?2, ?3, ?4, ?5)",
        (project_id, &key, &name, new.kind.as_str(), position),
    )?;

    if !new.options.is_empty() {
        let field = Field { id: tx.last_insert_rowid(), key, name, kind: new.kind, position, archived: false, options: Vec::new() };
        set_options(tx, &field, &new.options)?;
    }

    Ok(())
}

pub fn update(tx: &Tx, project_id: Id, id: Id, patch: &FieldPatch) -> ApiResult<()> {
    let fields = fields_of(tx, project_id)?;
    let field = fields.iter().find(|field| field.id == id).ok_or_else(|| ApiError::not_found("Field"))?;

    if let Some(name) = &patch.name {
        let name = free_name(name, fields.iter().filter(|other| other.id != id))?;
        tx.execute("UPDATE fields_field SET name = ?1 WHERE id = ?2", (name, id))?;
    }

    if let Some(archived) = patch.archived {
        tx.execute("UPDATE fields_field SET archived = ?1 WHERE id = ?2", (archived, id))?;
    }

    if let Some(options) = &patch.options {
        set_options(tx, field, options)?;
    }

    Ok(())
}

/// Makes `given` the options of the field, in that order. One left out goes, unless an issue has it.
fn set_options(tx: &Tx, field: &Field, given: &[OptionInput]) -> ApiResult<()> {
    if field.kind != CustomFieldType::Select {
        return Err(ApiError::bad_request("Only a field of the type select has options"));
    }

    if given.len() > MAX_OPTIONS {
        return Err(ApiError::bad_request(format!("A field has at most {MAX_OPTIONS} options")));
    }

    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut kept = HashSet::new();

    for option in given {
        let name = clean_label(&option.name, "An option")?;

        if option.id.is_some_and(|id| !field.options.iter().any(|known| known.id == id)) {
            return Err(ApiError::bad_request("That option does not belong to this field"));
        }

        if !seen.insert(name.to_lowercase()) || option.id.is_some_and(|id| !kept.insert(id)) {
            return Err(ApiError::bad_request(format!("The option \"{name}\" is there twice")));
        }

        names.push(name);
    }

    for gone in field.options.iter().filter(|option| !kept.contains(&option.id)) {
        let used: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM fields_value WHERE option_id = ?1)", [gone.id], |row| row.get(0))?;

        if used {
            return Err(ApiError::conflict(format!("Issues have the option \"{}\", so it can only be archived", gone.name)));
        }

        tx.execute("DELETE FROM fields_option WHERE id = ?1", [gone.id])?;
    }

    // Two options may swap names, and no two may have the same one even between two statements.
    tx.execute("UPDATE fields_option SET name = char(31) || id WHERE field_id = ?1", [field.id])?;

    for (position, (option, name)) in given.iter().zip(names).enumerate() {
        match option.id {
            Some(id) => tx.execute(
                "UPDATE fields_option SET name = ?1, position = ?2, archived = ?3 WHERE id = ?4",
                (name, position as i64, option.archived, id),
            )?,
            None => tx.execute(
                "INSERT INTO fields_option (field_id, name, position, archived) VALUES (?1, ?2, ?3, ?4)",
                (field.id, name, position as i64, option.archived),
            )?,
        };
    }

    Ok(())
}

/// Deletes a field with its values. Only an archived one, so that it is always done in two steps.
pub fn delete(tx: &Tx, project_id: Id, id: Id) -> ApiResult<()> {
    let fields = fields_of(tx, project_id)?;
    let field = fields.iter().find(|field| field.id == id).ok_or_else(|| ApiError::not_found("Field"))?;

    if !field.archived {
        return Err(ApiError::conflict("Only an archived field can be deleted"));
    }

    tx.execute("DELETE FROM fields_field WHERE id = ?1", [id])?;

    Ok(())
}

/// Puts the fields of the project, archived ones among them, in the order of `ids`.
pub fn order(tx: &Tx, project_id: Id, ids: &[Id]) -> ApiResult<()> {
    let mut known: Vec<Id> = fields_of(tx, project_id)?.iter().map(|field| field.id).collect();
    let mut given = ids.to_vec();
    known.sort_unstable();
    given.sort_unstable();

    if known != given {
        return Err(ApiError::conflict("The fields of the project have changed since you looked; load the page again"));
    }

    for (position, id) in ids.iter().enumerate() {
        tx.execute("UPDATE fields_field SET position = ?1 WHERE id = ?2", (position as i64, id))?;
    }

    Ok(())
}
