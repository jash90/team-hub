//! The `start` field of the query language: `start >= 2026-01-01`, `start < -7d`,
//! `start is empty`. It reads a date the way the core reads one for `due`
//! (`hub_app::services::search::day_value`): a day, an instant, an offset from now (`-7d`, `2w`) or one
//! of `now()`, `startOfDay()`, `startOfWeek()`, `startOfMonth()`; and since a start is a day,
//! an instant counts as its day. Only a start that was set matches, never an estimated one.

use chrono::{DateTime, Utc};
use hub_app::services::search::day_value;
use hub_app::{ApiError, ApiResult, FieldSql};
use hub_core::query::{Clause, ClauseOp};
use rusqlite::types::Value;

const START: &str = "(SELECT span.start_date FROM timeline_span span WHERE span.issue_id = i.id)";

pub fn is_start(field: &str) -> bool {
    matches!(field.to_lowercase().as_str(), "start" | "startdate")
}

fn unsupported(clause: &Clause) -> ApiError {
    ApiError::bad_request(format!("That operator cannot be used with \"{}\"", clause.field))
}

/// SQL for a clause on `start`, as a condition on the issue aliased `i`.
pub fn start_condition(clause: &Clause, now: DateTime<Utc>) -> ApiResult<FieldSql> {
    let sql = match clause.op {
        ClauseOp::IsEmpty => return Ok(FieldSql { sql: format!("{START} IS NULL"), params: Vec::new() }),
        ClauseOp::IsNotEmpty => return Ok(FieldSql { sql: format!("{START} IS NOT NULL"), params: Vec::new() }),
        ClauseOp::Eq => format!("{START} = ?"),
        // An issue without a start does not start that day either, as with the core's `due`.
        ClauseOp::NotEq => format!("coalesce({START} != ?, 1)"),
        ClauseOp::Less => format!("{START} < ?"),
        ClauseOp::LessEq => format!("{START} <= ?"),
        ClauseOp::Greater => format!("{START} > ?"),
        ClauseOp::GreaterEq => format!("{START} >= ?"),
        _ => return Err(unsupported(clause)),
    };

    Ok(FieldSql { sql, params: vec![Value::Text(day_value(clause, now)?.to_string())] })
}

#[cfg(test)]
mod tests {
    use hub_core::query::QueryValue;

    use super::*;

    fn clause(op: ClauseOp, value: QueryValue) -> Clause {
        Clause { field: "start".to_string(), op, values: vec![value], position: 0 }
    }

    fn text(value: &str) -> QueryValue {
        QueryValue::Text(value.to_string())
    }

    #[test]
    fn lists_and_text_matching_do_not_apply_to_a_date() {
        let now = Utc::now();

        for op in [ClauseOp::In, ClauseOp::NotIn, ClauseOp::Like, ClauseOp::NotLike] {
            let refused = start_condition(&clause(op, text("2026-01-05")), now).expect_err("not an operator for dates");
            assert_eq!(refused.message, "That operator cannot be used with \"start\"");
        }

        assert!(is_start("startDate") && is_start("START") && !is_start("started"));
    }
}
