//! A project's fields in the query language: `cf.severity = High`, `cf.cost > 100`,
//! `cf.client ~ acme`, `cf.launch < 2w`, `cf.severity is empty`.
//!
//! A key belongs to a project, so one key may name a field in several projects, of different types
//! even: each is asked by its own type, and the clause is refused only when none of them takes it.
//! Only fields of projects the person sees are looked at, so that a query says nothing of the
//! others: a key only they have is as unknown as one nobody has. `!=` and `is empty` match only in
//! projects that have the field.

use chrono::{DateTime, Utc};
use hub_app::access::visible_projects;
use hub_app::db::query_all;
use hub_app::services::search::day_value;
use hub_app::{ApiError, ApiResult, AuthUser, FieldSql, QueryScope};
use hub_core::query::{Clause, ClauseOp, QueryFieldInfo, QueryValue};
use hub_core::text::fold;
use hub_core::Id;
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};

use crate::types::CustomFieldType;

const PREFIX: &str = "cf.";

/// The key in `cf.<key>`, whatever its case; none for a field that is not this module's.
pub fn key_of(field: &str) -> Option<String> {
    field.to_lowercase().strip_prefix(PREFIX).map(String::from)
}

/// The fields `viewer`, already acting through the module, can ask about: each key once.
pub fn offered(connection: &Connection, viewer: &AuthUser) -> ApiResult<Vec<QueryFieldInfo>> {
    let (visible, params) = visible_projects(viewer, "project_id");
    let mut fields: Vec<(String, CustomFieldType)> = query_all(
        connection,
        &format!("SELECT DISTINCT key, type FROM fields_field WHERE archived = 0 AND {visible} ORDER BY key, type"),
        params_from_iter(params),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    fields.dedup_by(|one, other| one.0 == other.0);

    Ok(fields
        .into_iter()
        .map(|(key, kind)| {
            let asked = match kind {
                CustomFieldType::Text => "~ word",
                CustomFieldType::Number => "> 0",
                CustomFieldType::Date => ">= -7d",
                CustomFieldType::Select => "is not empty",
            };

            QueryFieldInfo::new(&format!("{PREFIX}{key}"), &[], kind.as_str(), &format!("{PREFIX}{key} {asked}"))
        })
        .collect())
}

fn id_list(ids: &[Id]) -> String {
    ids.iter().map(Id::to_string).collect::<Vec<_>>().join(", ")
}

fn unsupported(clause: &Clause) -> ApiError {
    ApiError::bad_request(format!("That operator cannot be used with \"{}\"", clause.field))
}

/// The clause's values as texts: digits without quotes are a number to the parser.
fn texts(clause: &Clause) -> ApiResult<Vec<String>> {
    clause
        .values
        .iter()
        .map(|value| match value {
            QueryValue::Text(text) => Ok(text.clone()),
            QueryValue::Number(number) => Ok(number.to_string()),
            QueryValue::Func(_) => Err(ApiError::bad_request(format!("A function cannot be used with \"{}\"", clause.field))),
        })
        .collect()
}

/// The clause's values as numbers: one below zero is a text to the parser.
fn numbers(clause: &Clause) -> ApiResult<Vec<Value>> {
    clause
        .values
        .iter()
        .map(|value| {
            let number = match value {
                QueryValue::Number(number) => Some(*number),
                QueryValue::Text(text) => text.trim().parse().ok(),
                QueryValue::Func(_) => None,
            };

            number
                .filter(|number: &f64| number.is_finite())
                .map(Value::Real)
                .ok_or_else(|| ApiError::bad_request(format!("\"{}\" is compared with a number", clause.field)))
        })
        .collect()
}

/// Which values `v` of the fields `ids`, all of the type `kind`, the clause names, `!=` read as `=`.
fn matching(connection: &Connection, clause: &Clause, kind: CustomFieldType, ids: &[Id], now: DateTime<Utc>) -> ApiResult<FieldSql> {
    let list = |column: &str, params: Vec<Value>| FieldSql { sql: format!("{column} IN ({})", vec!["?"; params.len()].join(", ")), params };
    let equality = matches!(clause.op, ClauseOp::Eq | ClauseOp::NotEq | ClauseOp::In | ClauseOp::NotIn);
    let order = clause.op.is_comparison().then(|| clause.op.sql());

    match (kind, order) {
        (CustomFieldType::Text, _) if equality => Ok(list("v.folded", texts(clause)?.iter().map(|text| Value::Text(fold(text))).collect())),
        (CustomFieldType::Text, _) if matches!(clause.op, ClauseOp::Like | ClauseOp::NotLike) => {
            Ok(FieldSql { sql: "instr(v.folded, ?) > 0".to_string(), params: vec![Value::Text(fold(&texts(clause)?.join(" ")))] })
        }
        (CustomFieldType::Number, _) if equality => Ok(list("v.number", numbers(clause)?)),
        (CustomFieldType::Number, Some(order)) => Ok(FieldSql { sql: format!("v.number {order} ?"), params: numbers(clause)? }),
        (CustomFieldType::Date, order) if order.is_some() || matches!(clause.op, ClauseOp::Eq | ClauseOp::NotEq) => {
            Ok(FieldSql { sql: format!("v.text {} ?", order.unwrap_or("=")), params: vec![Value::Text(day_value(clause, now)?.to_string())] })
        }
        (CustomFieldType::Select, _) if equality => {
            // Archived ones too: the issues that have them are still found.
            let options: Vec<(Id, String)> =
                query_all(connection, &format!("SELECT id, name FROM fields_option WHERE field_id IN ({})", id_list(ids)), [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            let mut chosen = Vec::new();

            for text in texts(clause)? {
                let wanted = text.to_lowercase();
                let known = chosen.len();
                chosen.extend(options.iter().filter(|(_, name)| name.to_lowercase() == wanted).map(|(id, _)| Value::Integer(*id)));

                if chosen.len() == known {
                    return Err(ApiError::bad_request(format!("There is no option called \"{text}\"")));
                }
            }

            Ok(list("v.option_id", chosen))
        }
        _ => Err(unsupported(clause)),
    }
}

/// The clause, for the projects where the field is of the type `kind`: `fields` are their ids with
/// their projects'.
fn of_type(connection: &Connection, clause: &Clause, kind: CustomFieldType, fields: &[(Id, Id)], now: DateTime<Utc>) -> ApiResult<FieldSql> {
    let ids: Vec<Id> = fields.iter().map(|(id, _)| *id).collect();
    let projects: Vec<Id> = fields.iter().map(|(_, project_id)| *project_id).collect();
    let valued = format!("SELECT 1 FROM fields_value v WHERE v.issue_id = i.id AND v.field_id IN ({})", id_list(&ids));

    let (without, found, params) = match clause.op {
        ClauseOp::IsEmpty => (true, valued, Vec::new()),
        ClauseOp::IsNotEmpty => (false, valued, Vec::new()),
        op => {
            let matching = matching(connection, clause, kind, &ids, now)?;

            (op.is_negative(), format!("{valued} AND {}", matching.sql), matching.params)
        }
    };

    Ok(FieldSql {
        sql: if without { format!("(i.project_id IN ({}) AND NOT EXISTS ({found}))", id_list(&projects)) } else { format!("EXISTS ({found})") },
        params,
    })
}

/// SQL for a clause on `cf.<key>`, as a condition on the issue aliased `i`.
pub fn condition(connection: &Connection, clause: &Clause, key: &str, scope: &QueryScope) -> ApiResult<FieldSql> {
    let (visible, params) = visible_projects(&scope.user.through(crate::ID), "project_id");
    let fields: Vec<(CustomFieldType, (Id, Id))> = query_all(
        connection,
        &format!("SELECT type, id, project_id FROM fields_field WHERE key = ? AND archived = 0 AND {visible}"),
        params_from_iter(std::iter::once(Value::Text(key.to_string())).chain(params)),
        |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))),
    )?;

    if fields.is_empty() {
        return Err(ApiError::bad_request(format!("Unknown field \"{}\"", clause.field)));
    }

    let mut conditions = Vec::new();
    let mut params = Vec::new();
    let mut refused = None;

    for kind in CustomFieldType::ALL {
        let of_kind: Vec<(Id, Id)> = fields.iter().filter(|(of, _)| *of == kind).map(|(_, field)| *field).collect();

        if of_kind.is_empty() {
            continue;
        }

        match of_type(connection, clause, kind, &of_kind, scope.now) {
            Ok(condition) => {
                conditions.push(condition.sql);
                params.extend(condition.params);
            }
            Err(error) => refused = refused.or(Some(error)),
        }
    }

    match refused {
        Some(error) if conditions.is_empty() => Err(error),
        _ => Ok(FieldSql { sql: conditions.join(" OR "), params }),
    }
}
