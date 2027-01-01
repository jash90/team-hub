//! Custom fields: a project's administrator defines fields of its issues (a text, a number, a date or
//! one of a list of options), whoever edits an issue fills them in, and the query language finds
//! issues by them as `cf.<key>`.
//!
//! Values are written with the issue, in its transaction (`Module::write_issue`), so the module needs
//! no route of its own for them: the web and the `set_fields` tool go through the same `update_issue`.

mod definitions;
mod query;
mod routes;
mod schema;
pub mod types;
mod values;

use axum::Router;
use hub_app::access::project_access;
use hub_app::services::exports::{OrgTable, ORG_PROJECTS};
use hub_app::services::issues::{issue_access, update_issue};
use hub_app::{ApiError, ApiResult, App, AuthUser, FieldSql, Module, ModuleChange, ModuleMeta, QueryScope, ToolSpec, Tx};
use hub_core::query::{Clause, QueryFieldInfo};
use hub_core::{Id, IssuePatch, IssueRow};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

const ID: &str = "fields";

pub struct FieldsModule;

fn argument<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments[name].as_str().map(str::trim).filter(|text| !text.is_empty())
}

/// The fields an issue of the project can be given, as an agent reads them.
fn get_fields(app: &App, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    let key = argument(arguments, "project").ok_or_else(|| ApiError::bad_request("\"project\" is required"))?;

    app.read(|connection| {
        let access = project_access(connection, user, key)?;
        let fields: Vec<Value> = definitions::fields_of(connection, access.id)?
            .iter()
            .filter(|field| !field.archived)
            .map(|field| {
                let mut brief = json!({ "key": field.key, "name": field.name, "type": field.kind });

                if field.kind == types::CustomFieldType::Select {
                    brief["options"] = json!(field.offered());
                }

                brief
            })
            .collect();

        Ok(json!({ "project": access.key, "fields": fields }))
    })
}

/// Sets fields of an issue as the web does, and answers every field with its value.
fn set_fields(app: &App, user: &AuthUser, arguments: &Value) -> ApiResult<Value> {
    let key = argument(arguments, "key").ok_or_else(|| ApiError::bad_request("\"key\" is required"))?;

    app.write(user.actor(), |tx| {
        let (issue_id, access) = issue_access(tx, user, key)?;
        access.require_edit()?;
        let ext = [(ID.to_string(), arguments["fields"].clone())].into();
        update_issue(tx, issue_id, &IssuePatch { ext: Some(ext), ..Default::default() })?;
        let values: Map<String, Value> = values::on_issue(tx, access.id, issue_id)?.into_iter().map(|field| (field.key, field.value)).collect();

        Ok(json!({ "key": key.to_uppercase(), "fields": values }))
    })
}

impl Module for FieldsModule {
    fn meta(&self) -> ModuleMeta {
        ModuleMeta {
            id: ID,
            name: "Custom fields",
            description: "Fields a project defines for its issues: text, numbers, dates and lists of options, also in searches.",
            version: env!("CARGO_PKG_VERSION"),
            depends_on: &[],
            default_enabled: true,
        }
    }

    fn migrations(&self) -> &'static [&'static str] {
        schema::MIGRATIONS
    }

    fn org_tables(&self) -> Vec<OrgTable> {
        vec![
            OrgTable::of_projects("fields_field"),
            OrgTable::rows(
                "fields_option",
                format!("SELECT * FROM fields_option WHERE field_id IN (SELECT id FROM fields_field WHERE project_id IN ({ORG_PROJECTS}))"),
            ),
            OrgTable::of_issues("fields_value"),
        ]
    }

    fn routes(&self) -> Option<Router<App>> {
        Some(routes::routes())
    }

    fn write_issue(&self, tx: &Tx, project_id: Id, issue_id: Id, value: &Value) -> ApiResult<Vec<ModuleChange>> {
        values::write(tx, project_id, issue_id, value)
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "get_fields",
                description: "The custom fields of a project: the key, name and type (text, number, date or select) of each, and the options of a select. An issue's values are in get_issue under panels.fields; search_issues finds issues by them as cf.<key>, e.g. cf.severity = High.",
                input_schema: json!({ "type": "object", "properties": { "project": { "type": "string", "description": "Project key, e.g. WEB" } }, "required": ["project"], "additionalProperties": false }),
                read_only: true,
            },
            ToolSpec {
                name: "set_fields",
                description: "Set custom fields of an issue; fields you leave out stay as they are. Call get_fields first for the keys and the options.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "key": { "type": "string", "description": "Issue key, e.g. WEB-12" },
                        "fields": {
                            "type": "object",
                            "description": "A value for each field, by the field's key: a text, a number, a date as YYYY-MM-DD, the name of an option, or null to clear it. Example: { \"severity\": \"High\", \"cost\": null }",
                            "additionalProperties": { "type": ["string", "number", "null"] },
                        },
                    },
                    "required": ["key", "fields"],
                    "additionalProperties": false,
                }),
                read_only: false,
            },
        ]
    }

    fn call_tool(&self, app: &App, user: &AuthUser, name: &str, arguments: &Value) -> Option<ApiResult<Value>> {
        match name {
            "get_fields" => Some(get_fields(app, user, arguments)),
            "set_fields" => Some(set_fields(app, user, arguments)),
            _ => None,
        }
    }

    fn search_fields(&self) -> &dyn hub_app::module::SearchFields {
        self
    }

    fn issue_presentation(&self) -> &dyn hub_app::module::IssuePresentation {
        self
    }
}

impl hub_app::module::SearchFields for FieldsModule {
    fn query_fields_for(&self, connection: &Connection, viewer: &AuthUser) -> ApiResult<Vec<QueryFieldInfo>> {
        query::offered(connection, viewer)
    }

    fn compile_field(&self, connection: &Connection, clause: &Clause, scope: &QueryScope) -> Option<ApiResult<FieldSql>> {
        query::key_of(&clause.field).map(|key| query::condition(connection, clause, &key, scope))
    }
}

impl hub_app::module::IssuePresentation for FieldsModule {
    fn issue_panel(&self, _app: &App, connection: &Connection, issue: &IssueRow, _viewer: &AuthUser) -> ApiResult<Option<Value>> {
        let fields = values::on_issue(connection, issue.project_id, issue.id)?;

        Ok(if fields.is_empty() { None } else { Some(serde_json::to_value(fields)?) })
    }
}
