use crate::output_artifacts::OutputArtifacts;
use crate::store::ResolvedSearchProvider;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

mod edit;
mod path;
mod read;
mod repo;
mod schema;
mod search;
mod shell;
mod web;

pub use schema::{tool_definitions, tool_definitions_with_options};

/// Tools that can modify the repository or run arbitrary commands. The agent loop
/// serializes these and treats each as an ordering barrier between concurrent
/// read-only calls. Unknown tools are conservatively treated as mutating.
pub fn tool_is_mutating(name: &str) -> bool {
    match name {
        "read" | "grep" | "find_references" | "glob" | "repo_outline" | "review_changes"
        | "web_search" | "web_fetch" => false,
        "edit" | "write" | "shell" => true,
        _ => true,
    }
}

use edit::{tool_edit, tool_write};
use read::tool_read;
use repo::{tool_find_references, tool_repo_outline, tool_review_changes};
use search::{tool_glob, tool_grep};
use shell::tool_shell;
use web::{tool_web_fetch, tool_web_search};

pub struct ToolExecResult {
    pub output: String,
    pub is_error: bool,
    pub may_have_mutated: bool,
    pub touched_files: Vec<String>,
    pub cost_usd: f64,
}

pub struct ToolContext<'a> {
    pub repo: &'a Path,
    pub index_cache: &'a Mutex<analysis_cache::RepoIndexCache>,
    pub output_artifacts: Option<&'a OutputArtifacts>,
    pub http_client: Option<&'a reqwest::Client>,
    pub search_provider: Option<&'a ResolvedSearchProvider>,
}

pub async fn execute_tool(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    execute_tool_with_artifacts(repo, index_cache, None, name, args_json).await
}

pub async fn execute_tool_with_artifacts(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    output_artifacts: Option<&OutputArtifacts>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    execute_tool_with_context(
        &ToolContext {
            repo,
            index_cache,
            output_artifacts,
            http_client: None,
            search_provider: None,
        },
        name,
        args_json,
    )
    .await
}

pub async fn execute_tool_with_context(
    ctx: &ToolContext<'_>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    let args: Value = match serde_json::from_str(args_json) {
        Ok(v) => v,
        Err(e) => {
            return ToolExecResult {
                output: format!("Invalid JSON arguments for `{name}`: {e}"),
                is_error: true,
                may_have_mutated: false,
                touched_files: Vec::new(),
                cost_usd: 0.0,
            };
        }
    };

    match name {
        "read" => wrap_with_files(tool_read(ctx.repo, ctx.index_cache, &args).await, false),
        "edit" => {
            let res = wrap_with_files(tool_edit(ctx.repo, &args).await, true);
            record_touched_files(ctx, &res);
            res
        }
        "write" => {
            let res = wrap_with_files(tool_write(ctx.repo, &args).await, true);
            record_touched_files(ctx, &res);
            res
        }
        "grep" => wrap(tool_grep(ctx.repo, &args), false),
        "find_references" => wrap(
            tool_find_references(ctx.repo, ctx.index_cache, &args),
            false,
        ),
        "glob" => wrap(tool_glob(ctx.repo, &args), false),
        "shell" => wrap(
            tool_shell(ctx.repo, ctx.output_artifacts, &args).await,
            true,
        ),
        "repo_outline" => wrap(tool_repo_outline(ctx.repo, ctx.index_cache, &args), false),
        "review_changes" => wrap(tool_review_changes(ctx.repo, ctx.index_cache, &args), false),
        "web_search" => wrap_with_cost(tool_web_search(ctx, &args).await, false),
        "web_fetch" => wrap(tool_web_fetch(ctx, &args).await, false),
        _ => ToolExecResult {
            output: format!("Unknown tool: {name}"),
            is_error: true,
            may_have_mutated: false,
            touched_files: Vec::new(),
            cost_usd: 0.0,
        },
    }
}

fn wrap(res: Result<String>, may_have_mutated: bool) -> ToolExecResult {
    match res {
        Ok(output) => ToolExecResult {
            output,
            is_error: false,
            may_have_mutated,
            touched_files: Vec::new(),
            cost_usd: 0.0,
        },
        Err(e) => ToolExecResult {
            output: format!("Error: {e:#}"),
            is_error: true,
            may_have_mutated: false,
            touched_files: Vec::new(),
            cost_usd: 0.0,
        },
    }
}

fn wrap_with_cost(res: Result<(String, f64)>, may_have_mutated: bool) -> ToolExecResult {
    match res {
        Ok((output, cost_usd)) => ToolExecResult {
            output,
            is_error: false,
            may_have_mutated,
            touched_files: Vec::new(),
            cost_usd,
        },
        Err(e) => ToolExecResult {
            output: format!("Error: {e:#}"),
            is_error: true,
            may_have_mutated: false,
            touched_files: Vec::new(),
            cost_usd: 0.0,
        },
    }
}

fn wrap_with_files(res: Result<(String, Vec<String>)>, may_have_mutated: bool) -> ToolExecResult {
    match res {
        Ok((output, touched_files)) => ToolExecResult {
            output,
            is_error: false,
            may_have_mutated,
            touched_files,
            cost_usd: 0.0,
        },
        Err(e) => ToolExecResult {
            output: format!("Error: {e:#}"),
            is_error: true,
            may_have_mutated: false,
            touched_files: Vec::new(),
            cost_usd: 0.0,
        },
    }
}

fn record_touched_files(ctx: &ToolContext<'_>, res: &ToolExecResult) {
    if res.is_error || res.touched_files.is_empty() {
        return;
    }
    if let Ok(mut cache) = ctx.index_cache.lock() {
        cache.record_touched_paths(ctx.repo, &res.touched_files);
    }
}
