//! Every tool an agent can call: the tracker's own, then those of each enabled module.

use hub_app::services::org_deletion;
use hub_app::{ApiError, ApiResult, App, AuthUser, ToolSpec};
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

use crate::{builtin, runner_tools};

pub const OWN_MODULE: &str = "agents";

/// A tool as the web interface lists it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentToolInfo {
    pub name: String,
    pub description: String,
    /// True when calling the tool changes nothing.
    pub read_only: bool,
    /// JSON Schema of the tool's arguments.
    pub input_schema: Value,
    /// The id of the module the tool comes from; "agents" for the tracker's own.
    pub module: String,
}

/// The tools with the module each comes from. A module's tool that has the name of one
/// already listed is left out: the tracker's own tools win, then the module loaded first.
fn tools(app: &App) -> Vec<(ToolSpec, &'static str)> {
    let mut tools: Vec<(ToolSpec, &'static str)> = builtin::specs().into_iter().chain(runner_tools::specs()).map(|spec| (spec, OWN_MODULE)).collect();

    for module in app.enabled_modules() {
        for spec in module.tools() {
            if tools.iter().all(|(listed, _)| listed.name != spec.name) {
                tools.push((spec, module.meta().id));
            }
        }
    }

    tools
}

pub fn infos(app: &App) -> Vec<AgentToolInfo> {
    tools(app)
        .into_iter()
        .map(|(spec, module)| AgentToolInfo {
            name: spec.name.to_string(),
            description: spec.description.to_string(),
            read_only: spec.read_only,
            input_schema: spec.input_schema,
            module: module.to_string(),
        })
        .collect()
}

/// The tools as MCP's `tools/list` describes them.
pub fn listing(app: &App, user: &AuthUser) -> Vec<Value> {
    tools(app)
        .into_iter()
        .filter(|(spec, _)| spec.read_only || user.runner.is_none())
        .map(|(spec, _)| {
            json!({
                "name": spec.name,
                "description": spec.description,
                "inputSchema": spec.input_schema,
                "annotations": { "readOnlyHint": spec.read_only },
            })
        })
        .collect()
}

/// Runs a tool as `user`; none when nothing has a tool of that name.
pub fn call(app: &App, user: &AuthUser, name: &str, arguments: &Value) -> Option<ApiResult<Value>> {
    // In an organization that is to be deleted (TEAM-63) or suspended (TEAM-178) only what reads goes on.
    let writes = tools(app).iter().any(|(spec, _)| spec.name == name && !spec.read_only);

    if writes {
        // What a runner with a credential of its own does, it does through its run or job, in nobody's name.
        if user.runner.is_some() {
            return Some(Err(ApiError::forbidden("A runner's credential only reads here")));
        }

        if let Err(error) = app.read(|connection| org_deletion::refuse_if_frozen(connection, user.org)) {
            return Some(Err(error));
        }
    }

    // Not the tools of a module the instance's administrator switched off for the organization.
    let modules = match app.read(|connection| app.modules_on_in(connection, user.org)) {
        Ok(modules) => modules,
        Err(error) => return Some(Err(error)),
    };

    // The tools are for a run's agent; a credential for test jobs alone has none.
    if let Err(error) = user.require_agent_runs() {
        return Some(Err(error));
    }

    builtin::call(app, user, name, arguments)
        .or_else(|| runner_tools::call(app, user, name, arguments))
        .or_else(|| modules.into_iter().find_map(|module| module.call_tool(app, &user.through(module.meta().id), name, arguments)))
}
