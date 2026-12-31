use crate::store::ResolvedSearchProvider;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};

mod edit;
mod list;
mod path;
mod read;
mod repo;
mod schema;
mod search;
mod shell;
mod suggest;
mod web;

pub use schema::tool_definitions_with_options;

/// Tools that can modify the repository or run arbitrary commands. The agent loop
/// serializes these and treats each as an ordering barrier between concurrent
/// read-only calls. Unknown tools are conservatively treated as mutating.
pub fn tool_is_mutating(name: &str) -> bool {
    match name {
        "list" | "read" | "grep" | "glob" | "repo_outline" | "review_changes" | "web_search"
        | "web_fetch" => false,
        "edit" | "write" | "shell" => true,
        _ => true,
    }
}

use edit::{tool_edit, tool_write};
use list::tool_list;
use read::tool_read;
use repo::{tool_repo_outline, tool_review_changes};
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
    pub index_cache: &'a Arc<Mutex<analysis_cache::RepoIndexCache>>,
    pub http_client: Option<&'a reqwest::Client>,
    pub search_provider: Option<&'a ResolvedSearchProvider>,
    pub dirty_buffers: Option<&'a Mutex<crate::editor::DirtyBuffers>>,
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
        "list" => wrap(tool_list(ctx.repo, ctx.index_cache, &args).await, false),
        "read" => wrap_with_files(tool_read(ctx.repo, ctx.index_cache, &args).await, false),
        "edit" => {
            let res = wrap_with_files(tool_edit(ctx.repo, ctx.dirty_buffers, &args).await, true);
            record_touched_files(ctx, &res);
            res
        }
        "write" => {
            let res = wrap_with_files(tool_write(ctx.repo, ctx.dirty_buffers, &args).await, true);
            record_touched_files(ctx, &res);
            res
        }
        "grep" => {
            let repo = ctx.repo.to_path_buf();
            let index_cache = Arc::clone(ctx.index_cache);
            let res = tokio::task::spawn_blocking(move || tool_grep(&repo, &index_cache, &args))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("grep task failed: {e}")));
            wrap(res, false)
        }
        "glob" => {
            let repo = ctx.repo.to_path_buf();
            let res = tokio::task::spawn_blocking(move || tool_glob(&repo, &args))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("glob task failed: {e}")));
            wrap(res, false)
        }
        "shell" => wrap(tool_shell(ctx.repo, &args).await, true),
        "repo_outline" => {
            let repo = ctx.repo.to_path_buf();
            let index_cache = Arc::clone(ctx.index_cache);
            let res =
                tokio::task::spawn_blocking(move || tool_repo_outline(&repo, &index_cache, &args))
                    .await
                    .unwrap_or_else(|e| Err(anyhow::anyhow!("repo_outline task failed: {e}")));
            wrap(res, false)
        }
        "review_changes" => {
            let repo = ctx.repo.to_path_buf();
            let index_cache = Arc::clone(ctx.index_cache);
            let res = tokio::task::spawn_blocking(move || {
                tool_review_changes(&repo, &index_cache, &args)
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("review_changes task failed: {e}")));
            wrap(res, false)
        }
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
