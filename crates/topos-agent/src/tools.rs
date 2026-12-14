use crate::output_store::OutputStore;
use crate::store::ResolvedSearchProvider;
use crate::web_search::{WebSearchRequest, execute_web_fetch, execute_web_search};
use anyhow::{Context, Result};
use globset::Glob;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub struct ToolExecResult {
    pub output: String,
    pub is_error: bool,
    pub may_have_mutated: bool,
    pub touched_files: Vec<String>,
    pub cost_usd: f64,
}

pub fn tool_definitions() -> Value {
    tool_definitions_with_options(false)
}

pub fn tool_definitions_with_options(include_web_tools: bool) -> Value {
    let mut defs = match json!([
        {
            "type": "function",
            "function": {
                "name": "read_definition",
                "description": "Read the full source of one or more top-level code definitions (functions, methods, structs, classes, interfaces, types, enums, module-level constants) along with their callers and callees. Supports qualified names like `Type::method` or `Type.method`, and batching via `names: [...]`. Pass `path` without `name`/`names` to get an outline of a file's top-level definitions and line ranges. Do NOT use for imports, local variables inside a function, usages, CSS/config, or line ranges — use `read(path=...)` for those, or whenever you need most of a file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Top-level definition name or qualified name (e.g. `MyStruct::new`, `MyStruct.new`, `ModelSelect`)." },
                        "names": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Batch of top-level definition names to fetch in a single call."
                        },
                        "path": { "type": "string", "description": "Optional repo-relative file path to disambiguate a definition, or list top-level definitions in that file when `name`/`names` are omitted." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file or directory by path (with optional 1-based `offset`/`limit`). Use this for full files, imports, file headers, CSS/config, local code inside a function, or specific line ranges. Use `read_definition` instead when you only want a specific top-level function, type, or constant definition.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Repo-relative or absolute path." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line number" },
                        "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of lines to return (default 2000, capped at 64 KB)" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit",
                "description": "Edit a file by replacing exact text (`old_string` -> `new_string`), or apply multiple ordered edits to the same file atomically via `edits`. Prefer passing `edits` in one call when making multiple changes to the same file. By default each `old_string` must match uniquely unless `replace_all` is true.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string", "description": "Exact text to replace (for a single edit)" },
                        "new_string": { "type": "string", "description": "Replacement text (for a single edit)" },
                        "replace_all": { "type": "boolean", "default": false },
                        "edits": {
                            "type": "array",
                            "description": "Ordered list of edits to apply atomically to `path` in a single call.",
                            "items": {
                                "type": "object",
                                "required": ["old_string", "new_string"],
                                "properties": {
                                    "old_string": { "type": "string" },
                                    "new_string": { "type": "string" },
                                    "replace_all": { "type": "boolean", "default": false }
                                }
                            }
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write",
                "description": "Create or overwrite a file with the given content, creating parent directories if needed. Relative paths resolve against the repository root; absolute paths work anywhere. A warning is emitted when writing outside the repository.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "content"],
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Search file contents using regex or literal text matching, respecting .gitignore and .topoignore (pass `include_ignored: true` to search ignored/external/generated files). Best for string literals, UI labels, CSS, comments, or config. For code symbol usages/callers, prefer `find_references`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string", "description": "Regex or literal text pattern" },
                        "path": { "type": "string", "description": "Optional directory or file to search" },
                        "include": { "type": "string", "description": "Optional glob filter (e.g. '*.rs', '*.ts')" },
                        "case_sensitive": { "type": "boolean", "default": true },
                        "literal": { "type": "boolean", "default": false },
                        "include_ignored": { "type": "boolean", "default": false, "description": "Search files matched by .gitignore or .topoignore (e.g. node_modules, target, vendor)." },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "find_references",
                "description": "Find import-scoped callers, callees, and type references of a code symbol, filtering out comments, strings, and unrelated same-name symbols. Prefer this over `grep` for symbol usages.",
                "parameters": {
                    "type": "object",
                    "required": ["symbol"],
                    "properties": {
                        "symbol": { "type": "string", "description": "Symbol name or qualified name (e.g. `MyStruct::new` or `MyStruct.new`)" },
                        "path": { "type": "string", "description": "Optional file path to disambiguate if multiple files define this symbol" },
                        "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers", "description": "Which references to return (default: callers)" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find file paths matching a glob pattern (e.g. 'crates/**/*.rs'), respecting .gitignore and .topoignore (pass `include_ignored: true` to include ignored/external/generated files). To inspect a package's files and symbols, prefer `repo_outline(package=...)`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Optional subdirectory" },
                        "include_ignored": { "type": "boolean", "default": false, "description": "Include files matched by .gitignore or .topoignore (e.g. node_modules, target, vendor)." },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Execute a bash command. Defaults to the repository directory; `workdir` accepts any path (repo-relative or absolute).",
                "parameters": {
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "string" },
                        "workdir": { "type": "string" },
                        "timeout_ms": { "type": "integer", "default": 60000 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "repo_outline",
                "description": "Returns a compact structural outline of the repository grouped by package/crate, listing files and key symbols with line ranges. Pass `package` or `max_lines` to drill down.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "package": { "type": "string", "description": "Optional package root filter (e.g. 'crates/topos-core')" },
                        "max_symbols_per_file": { "type": "integer" },
                        "max_lines": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_output",
                "description": "Search externalized tool outputs (such as large `shell` outputs) stored in the session FTS5 index, or read a specific line range by `source` + `offset`/`limit`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "queries": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Search terms or phrases to look up in the indexed output."
                        },
                        "query": {
                            "type": "string",
                            "description": "Single search term or phrase (alternative to `queries`)."
                        },
                        "source": {
                            "type": "string",
                            "description": "Source ID filter (e.g. 's1'). Required when using `offset`/`limit` without queries."
                        },
                        "offset": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based starting line number to read sequentially from `source` (when no queries are given)."
                        },
                        "limit": {
                            "type": "integer",
                            "default": 5,
                            "description": "Max matching chunks per query (default 5, max 20), or max lines when using `offset` (default 80, max 400)."
                        }
                    }
                }
            }
        }
    ]) {
        Value::Array(v) => v,
        _ => unreachable!(),
    };

    if include_web_tools {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web for up-to-date documentation, APIs, error messages, or external references. Returns ranked URLs with verbatim relevant excerpts. Use `include_domains` to scope to official docs (e.g. `['docs.rs']`).",
                "parameters": {
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": { "type": "string", "description": "Focused search query." },
                        "max_results": { "type": "integer", "default": 5, "minimum": 1, "maximum": 10, "description": "Number of results to return (default 5, max 10)." },
                        "include_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of domains to restrict results to (e.g. ['docs.rs', 'github.com'])."
                        },
                        "exclude_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of domains to exclude."
                        },
                        "recency": {
                            "type": "string",
                            "enum": ["day", "week", "month", "year"],
                            "description": "Optional freshness filter."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["fast", "deep"],
                            "default": "fast",
                            "description": "Use 'fast' (default) for concise excerpts or 'deep' for broader coverage."
                        }
                    }
                }
            }
        }));
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_fetch",
                "description": "Fetch a known public HTTP/HTTPS URL and extract its content as clean Markdown. Large pages are automatically indexed into `OutputStore` and return a heading outline + `source_id` for `search_output` (or matching sections directly if `query` is provided).",
                "parameters": {
                    "type": "object",
                    "required": ["url"],
                    "properties": {
                        "url": { "type": "string", "description": "Public http:// or https:// URL to fetch." },
                        "query": { "type": "string", "description": "Optional search term to extract matching sections from a large page directly instead of returning its outline." }
                    }
                }
            }
        }));
    }

    Value::Array(defs)
}

pub struct ToolContext<'a> {
    pub repo: &'a Path,
    pub index_cache: &'a Mutex<topos_core::RepoIndexCache>,
    pub output_store: Option<&'a OutputStore>,
    pub http_client: Option<&'a reqwest::Client>,
    pub search_provider: Option<&'a ResolvedSearchProvider>,
}

pub async fn execute_tool(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    execute_tool_with_store(repo, index_cache, None, name, args_json).await
}

pub async fn execute_tool_with_store(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    output_store: Option<&OutputStore>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    execute_tool_with_context(
        &ToolContext {
            repo,
            index_cache,
            output_store,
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
        "read" => wrap(tool_read(ctx.repo, ctx.index_cache, &args).await, false),
        "read_definition" => wrap_with_files(
            tool_read_definition_args(ctx.repo, ctx.index_cache, &args).await,
            false,
        ),
        "edit" => wrap(tool_edit(ctx.repo, &args).await, true),
        "write" => wrap(tool_write(ctx.repo, &args).await, true),
        "grep" => wrap(tool_grep(ctx.repo, &args), false),
        "find_references" => wrap(
            tool_find_references(ctx.repo, ctx.index_cache, &args),
            false,
        ),
        "glob" => wrap(tool_glob(ctx.repo, &args), false),
        "shell" => wrap(tool_shell(ctx.repo, ctx.output_store, &args).await, true),
        "repo_outline" => wrap(tool_repo_outline(ctx.repo, ctx.index_cache, &args), false),
        "search_output" => wrap(tool_search_output(ctx.output_store, &args), false),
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

async fn tool_web_search(ctx: &ToolContext<'_>, args: &Value) -> Result<(String, f64)> {
    let Some(provider) = ctx.search_provider else {
        anyhow::bail!("No active search provider configured in Settings.");
    };
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing `query`"))?
        .to_string();
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .or(provider.config.max_results)
        .unwrap_or(5);
    let include_domains = args
        .get("include_domains")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let exclude_domains = args
        .get("exclude_domains")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let recency = args
        .get("recency")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let owned_client;
    let client = match ctx.http_client {
        Some(c) => c,
        None => {
            owned_client = reqwest::Client::new();
            &owned_client
        }
    };

    let outcome = execute_web_search(
        client,
        provider,
        ctx.output_store,
        WebSearchRequest {
            query,
            max_results,
            include_domains,
            exclude_domains,
            recency,
            mode,
        },
    )
    .await?;
    Ok((outcome.output, outcome.cost_usd))
}

async fn tool_web_fetch(ctx: &ToolContext<'_>, args: &Value) -> Result<String> {
    if ctx.search_provider.is_none() {
        anyhow::bail!("No active search provider configured in Settings.");
    }
    let url = args
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing `url`"))?;
    let query = args.get("query").and_then(|v| v.as_str());
    let owned_client;
    let client = match ctx.http_client {
        Some(c) => c,
        None => {
            owned_client = reqwest::Client::new();
            &owned_client
        }
    };
    execute_web_fetch(client, url, query, ctx.output_store).await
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

/// Resolve a path string against the repository root. Relative paths
/// are anchored to the repo; absolute paths are used as-is. No boundary
/// check is applied — callers that mutate should check `is_outside_repo`
/// if they want to surface a warning.
fn resolve_path(repo: &Path, raw: &str) -> Result<PathBuf> {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        repo_canon.join(raw)
    };
    Ok(lexical_normalize(&candidate))
}

fn is_outside_repo(repo: &Path, path: &Path) -> bool {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    !path.starts_with(&repo_canon)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

async fn tool_read_definition_args(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    if args.get("offset").is_some() || args.get("limit").is_some() {
        anyhow::bail!(
            "`read_definition` does not accept `offset`/`limit`. Use `read(path=..., offset=..., limit=...)` to read a line range, or omit `offset`/`limit` to read a top-level definition."
        );
    }

    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let single = args
        .get("name")
        .or_else(|| args.get("symbol"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(arr) = args
        .get("names")
        .or_else(|| args.get("symbols"))
        .and_then(|v| v.as_array())
    {
        let mut requested: Vec<&str> = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !requested.contains(&s)
            {
                requested.push(s);
            }
        }
        if let Some(s) = single
            && !requested.contains(&s)
        {
            requested.insert(0, s);
        }
        if !requested.is_empty() {
            let mut parts = Vec::with_capacity(requested.len());
            let mut touched_files = Vec::new();
            for def_query in requested {
                match tool_read_definition(repo, index_cache, def_query, raw_path).await {
                    Ok((out, files)) => {
                        parts.push(out);
                        touched_files.extend(files);
                    }
                    Err(e) => parts.push(format!("// Error for `{def_query}`: {e:#}")),
                }
            }
            return Ok((parts.join("\n\n"), touched_files));
        }
    }

    if let Some(def_query) = single {
        return tool_read_definition(repo, index_cache, def_query, raw_path).await;
    }

    if let Some(p) = raw_path {
        return tool_read_definition_file_outline(repo, index_cache, p).await;
    }

    anyhow::bail!("missing required parameter: `name` (or `names`, or `path` for a file outline)")
}

async fn tool_read(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    if args.get("symbol").is_some()
        || args.get("symbols").is_some()
        || args.get("name").is_some()
        || args.get("names").is_some()
        || args.get("definition").is_some()
    {
        anyhow::bail!(
            "`read` only reads file lines by `path` (with optional `offset`/`limit`). Omit `name`/`symbol` to read file lines, or use `read_definition(name=...)` to jump to a top-level code definition."
        );
    }

    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: `path`"))?;
    let path = resolve_path(repo, raw)?;

    if path.is_dir() {
        let mut entries = Vec::new();
        let mut rd = tokio::fs::read_dir(&path)
            .await
            .with_context(|| format!("failed to read directory {}", path.display()))?;
        while let Some(entry) = rd.next_entry().await? {
            let mut name = entry.file_name().to_string_lossy().to_string();
            if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                name.push('/');
            }
            entries.push(name);
        }
        entries.sort();
        return Ok(entries.join("\n"));
    }

    const READ_DEFAULT_LIMIT: usize = 2000;
    const READ_MAX_LIMIT: usize = 2000;
    const READ_TINY_TAIL_LINES: usize = 100;
    const READ_MAX_BYTES: usize = 64 * 1024;
    const READ_MAX_LINE_CHARS: usize = 2000;

    let content = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let explicit_offset = args.get("offset").is_some();
    let explicit_limit = args.get("limit").is_some();
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).max(1))
        .unwrap_or(1);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, READ_MAX_LIMIT))
        .unwrap_or(READ_DEFAULT_LIMIT);

    let start_idx = offset.saturating_sub(1).min(lines.len());
    let mut target_end_idx = (start_idx + limit).min(lines.len());
    // Avoid truncating just to withhold a tiny tail when no explicit `limit` was requested.
    if !explicit_limit
        && target_end_idx < lines.len()
        && lines.len() - target_end_idx <= READ_TINY_TAIL_LINES
    {
        target_end_idx = lines.len();
    }

    let mut out = String::new();
    let mut actual_end_idx = start_idx;
    let mut hit_byte_cap = false;
    for (idx, line) in lines[start_idx..target_end_idx].iter().enumerate() {
        use std::fmt::Write;
        let line_no = start_idx + idx + 1;
        let mut formatted = String::new();
        if line.chars().count() > READ_MAX_LINE_CHARS {
            let truncated: String = line.chars().take(READ_MAX_LINE_CHARS).collect();
            let _ = writeln!(formatted, "{line_no}: {truncated}... [line truncated]");
        } else {
            let _ = writeln!(formatted, "{line_no}: {line}");
        }
        if idx > 0 && out.len() + formatted.len() > READ_MAX_BYTES {
            hit_byte_cap = true;
            break;
        }
        out.push_str(&formatted);
        actual_end_idx = start_idx + idx + 1;
    }

    if actual_end_idx < lines.len() {
        if !explicit_offset {
            let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
            let rel_path = path
                .strip_prefix(&repo_canon)
                .or_else(|_| path.strip_prefix(repo))
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if let Some(outline) = file_symbol_outline(repo, index_cache, &rel_path) {
                out.push_str(&outline);
            }
        }
        use std::fmt::Write;
        let remaining = lines.len() - actual_end_idx;
        if hit_byte_cap {
            let _ = writeln!(
                out,
                "... (output reached 64 KB cap; {remaining} more lines; pass offset={} to continue)",
                actual_end_idx + 1
            );
        } else {
            let _ = writeln!(
                out,
                "... ({remaining} more lines; pass offset={} to continue)",
                actual_end_idx + 1
            );
        }
    }
    Ok(out)
}

fn file_symbol_outline(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    rel_path: &str,
) -> Option<String> {
    let mut cache = index_cache.lock().ok()?;
    let index = cache.get_or_refresh(repo).ok()?;
    let file = index.files.iter().find(|f| f.path == rel_path)?;
    if file.symbols.is_empty() {
        return None;
    }

    use std::fmt::Write;
    let mut out = format!(
        "\nFile definitions (use `read_definition(name=\"<name>\", path=\"{rel_path}\")` or `read(path=\"{rel_path}\", offset=..., limit=...)` to jump directly):\n"
    );
    let max_items = 40;
    for sym in file.symbols.iter().take(max_items) {
        let kind = sym.subkind.as_deref().unwrap_or_else(|| match sym.kind {
            topos_protocol::NodeKind::Function => "fn",
            topos_protocol::NodeKind::Type => "type",
            topos_protocol::NodeKind::Module => "mod",
            topos_protocol::NodeKind::Variable => "var",
            _ => "sym",
        });
        let _ = writeln!(
            out,
            "  {} {} (L{}-{})",
            kind, sym.qualified_name, sym.span.start_line, sym.span.end_line
        );
    }
    if file.symbols.len() > max_items {
        let _ = writeln!(
            out,
            "  ... ({} more symbols)",
            file.symbols.len() - max_items
        );
    }
    Some(out)
}

async fn tool_read_definition_file_outline(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    raw_path: &str,
) -> Result<(String, Vec<String>)> {
    let resolved = resolve_path(repo, raw_path)?;
    if resolved.is_dir() {
        anyhow::bail!(
            "`{raw_path}` is a directory. Use `read(path=\"{raw_path}\")` to list directory entries or `repo_outline` for a package overview."
        );
    }
    if !resolved.exists() {
        anyhow::bail!("File `{raw_path}` not found.");
    }

    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let rel_path = resolved
        .strip_prefix(&repo_canon)
        .or_else(|_| resolved.strip_prefix(repo))
        .unwrap_or(&resolved)
        .to_string_lossy()
        .replace('\\', "/");

    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    let file = index
        .files
        .iter()
        .find(|f| f.path == rel_path)
        .or_else(|| index.files.iter().find(|f| f.path.ends_with(&rel_path)));

    let Some(file) = file.filter(|f| !f.symbols.is_empty()) else {
        return Ok((
            format!(
                "No indexed definitions in `{rel_path}`. Use `read(path=\"{rel_path}\")` to inspect the file."
            ),
            Vec::new(),
        ));
    };

    use std::fmt::Write;
    let mut out = format!(
        "Definitions in `{}` ({} total):\n",
        file.path,
        file.symbols.len()
    );
    let max_items = 100;
    for sym in file.symbols.iter().take(max_items) {
        let kind = sym.subkind.as_deref().unwrap_or_else(|| match sym.kind {
            topos_protocol::NodeKind::Function => "fn",
            topos_protocol::NodeKind::Type => "type",
            topos_protocol::NodeKind::Module => "mod",
            topos_protocol::NodeKind::Variable => "var",
            _ => "sym",
        });
        let _ = writeln!(
            out,
            "  {} {} (L{}-{})",
            kind, sym.qualified_name, sym.span.start_line, sym.span.end_line
        );
    }
    if file.symbols.len() > max_items {
        let _ = writeln!(
            out,
            "  ... ({} more symbols)",
            file.symbols.len() - max_items
        );
    }
    let _ = write!(
        out,
        "Use `read_definition(name=\"<name>\", path=\"{}\")` to read a definition, or `read(path=\"{}\")` for full file contents.",
        file.path, file.path
    );
    Ok((out, Vec::new()))
}

/// Language-agnostic fallback normalization for definition queries when exact
/// matching finds nothing: strips ` @ file:lines` footer suffixes, takes the
/// last whitespace-separated token (e.g. `Struct IndexedFile` -> `IndexedFile`,
/// `static TS_ADAPTER` -> `TS_ADAPTER`), and trims backticks / trailing `()`.
fn normalize_definition_query(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let before_at = trimmed
        .split_once(" @ ")
        .map(|(head, _)| head.trim())
        .unwrap_or(trimmed);
    let last_tok = before_at.split_whitespace().last().unwrap_or(before_at);
    let cleaned = last_tok.trim_matches('`').trim_end_matches("()").trim();
    if cleaned.is_empty() || cleaned == trimmed {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn match_symbols_in_index(
    index: &topos_core::RepoIndex,
    query: &str,
    file_filter: Option<&str>,
) -> Vec<topos_core::lang::ExtractedSymbol> {
    let mut tier0 = Vec::new();
    let mut tier1 = Vec::new();
    let dotted = query.replace("::", ".");
    let sym_lower = dotted.to_ascii_lowercase();

    for file in &index.files {
        if let Some(ff) = file_filter
            && file.path != ff
            && !file.path.ends_with(ff)
        {
            continue;
        }
        for s in &file.symbols {
            if s.canonical_id() == query
                || s.qualified_name == query
                || s.qualified_name == dotted
                || s.name == query
            {
                tier0.push(s.clone());
            } else if s.qualified_name.to_ascii_lowercase() == sym_lower
                || s.name.to_ascii_lowercase() == sym_lower
            {
                tier1.push(s.clone());
            }
        }
    }

    if !tier0.is_empty() { tier0 } else { tier1 }
}

async fn tool_read_definition(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    symbol: &str,
    raw_path: Option<&str>,
) -> Result<(String, Vec<String>)> {
    let file_filter = match raw_path {
        Some(p) => {
            let resolved = resolve_path(repo, p)?;
            let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
            let rel = resolved
                .strip_prefix(&repo_canon)
                .or_else(|_| resolved.strip_prefix(repo))
                .unwrap_or(&resolved)
                .to_string_lossy()
                .replace('\\', "/");
            Some(rel)
        }
        None => None,
    };

    let (matches, neighborhood_summaries) = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let index = cache.get_or_refresh(repo)?;

        let mut selected = match_symbols_in_index(index, symbol, file_filter.as_deref());
        let normalized = normalize_definition_query(symbol);
        if selected.is_empty()
            && let Some(ref norm) = normalized
        {
            selected = match_symbols_in_index(index, norm, file_filter.as_deref());
        }

        let effective_query = normalized.as_deref().unwrap_or(symbol);
        let dotted = effective_query.replace("::", ".");
        let sym_lower = dotted.to_ascii_lowercase();

        if selected.is_empty() {
            if let Some(ref ff) = file_filter {
                let mut file_fuzzy: Vec<&topos_core::lang::ExtractedSymbol> = Vec::new();
                let mut file_all: Vec<&topos_core::lang::ExtractedSymbol> = Vec::new();
                for file in &index.files {
                    if file.path != *ff && !file.path.ends_with(ff) {
                        continue;
                    }
                    for s in &file.symbols {
                        file_all.push(s);
                        if s.name.to_ascii_lowercase().contains(&sym_lower)
                            || s.qualified_name.to_ascii_lowercase().contains(&sym_lower)
                        {
                            file_fuzzy.push(s);
                        }
                    }
                }
                use std::fmt::Write;
                let mut msg = format!("Definition `{symbol}` not found in `{ff}`.");
                if !file_fuzzy.is_empty() {
                    let _ = writeln!(
                        msg,
                        " Matching definitions in `{ff}` (call `read_definition(name=..., path=\"{ff}\")` with one of these):"
                    );
                    for s in file_fuzzy.iter().take(10) {
                        let _ = writeln!(
                            msg,
                            "- {} ({}:{}-{})",
                            s.qualified_name, s.file, s.span.start_line, s.span.end_line
                        );
                    }
                } else if !file_all.is_empty() {
                    let _ = writeln!(msg, " Available top-level definitions in `{ff}`:");
                    for s in file_all.iter().take(15) {
                        let _ = writeln!(
                            msg,
                            "- {} ({}:{}-{})",
                            s.qualified_name, s.file, s.span.start_line, s.span.end_line
                        );
                    }
                    if file_all.len() > 15 {
                        let _ = writeln!(msg, "... ({} more)", file_all.len() - 15);
                    }
                }
                let _ = write!(
                    msg,
                    "Note: imports, local variables, usages, and non-definition lines are not indexed; use `read(path=\"{ff}\", offset=1, limit=100)` to inspect lines directly, or omit `path` to search the whole repo."
                );
                anyhow::bail!("{msg}");
            }

            let candidates = index.find_symbol(&dotted, None, Some(10));
            if !candidates.contains("No symbols found") {
                return Ok((
                    format!(
                        "No exact definition `{symbol}` found. Matching definitions (call `read_definition(name=...)` with one of these):\n{candidates}"
                    ),
                    Vec::new(),
                ));
            }
            anyhow::bail!(
                "Definition `{symbol}` not found. Try `grep` for text search or `read(path=...)` to inspect a file directly."
            );
        }

        if selected.len() > 3 {
            use std::fmt::Write;
            let mut msg = format!(
                "Multiple symbols match `{symbol}` ({} total). Pass `path` or a qualified name to narrow down:\n",
                selected.len()
            );
            for s in selected.iter().take(15) {
                let _ = writeln!(
                    msg,
                    "- {} ({}:{}-{})",
                    s.qualified_name, s.file, s.span.start_line, s.span.end_line
                );
            }
            if selected.len() > 15 {
                let _ = writeln!(msg, "... ({} more)", selected.len() - 15);
            }
            return Ok((msg, Vec::new()));
        }

        let summaries: Vec<Option<String>> = selected
            .iter()
            .map(|s| {
                index
                    .symbol_neighborhood_with_file(&s.canonical_id(), "both", Some(&s.file))
                    .ok()
                    .map(|raw| format_compact_neighborhood_footer(&raw, &s.name))
            })
            .collect();

        (selected, summaries)
    };

    let mut sections = Vec::with_capacity(matches.len());
    for (sym, footer) in matches.iter().zip(neighborhood_summaries.iter()) {
        let abs_path = repo.join(&sym.file);
        let content = tokio::fs::read_to_string(&abs_path)
            .await
            .with_context(|| format!("failed to read {}", sym.file))?;
        let lines: Vec<&str> = content.lines().collect();
        if lines.is_empty() {
            continue;
        }

        let raw_start = sym.span.start_line.max(1).min(lines.len());
        let start_line = expand_leading_docs_and_attrs(&lines, raw_start);
        let end_line = sym.span.end_line.max(start_line).min(lines.len());

        use std::fmt::Write;
        let mut sec = String::new();
        let _ = writeln!(
            sec,
            "// {}:{}-{} ({})",
            sym.file, start_line, end_line, sym.qualified_name
        );
        for line_no in start_line..=end_line {
            let _ = writeln!(sec, "{}: {}", line_no, lines[line_no - 1]);
        }
        if let Some(f) = footer
            && !f.is_empty()
        {
            sec.push_str(f);
        }
        sections.push(sec);
    }

    let touched_files: Vec<String> = matches.into_iter().map(|s| s.file).collect();
    Ok((sections.join("\n"), touched_files))
}

fn expand_leading_docs_and_attrs(lines: &[&str], start_line: usize) -> usize {
    let mut cur = start_line;
    let mut in_block_comment = false;
    while cur > 1 {
        let prev = lines[cur - 2].trim();
        if in_block_comment {
            cur -= 1;
            if prev.starts_with("/*") {
                in_block_comment = false;
            }
            continue;
        }
        if prev.starts_with("///")
            || prev.starts_with("//!")
            || prev.starts_with("#[")
            || prev.starts_with("@")
        {
            cur -= 1;
        } else if prev.ends_with("*/")
            && (prev.starts_with("/**") || prev.starts_with("/*") || prev.starts_with('*'))
        {
            cur -= 1;
            if !prev.starts_with("/*") {
                in_block_comment = true;
            }
        } else {
            break;
        }
    }
    cur
}

fn format_compact_neighborhood_footer(raw: &str, sym_name: &str) -> String {
    let mut callers_header = None;
    let mut callees_header = None;
    let mut callers = Vec::new();
    let mut callees = Vec::new();

    enum Section {
        None,
        Callers,
        Callees,
    }
    let mut sec = Section::None;

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("## Callers / Referencers ") {
            callers_header = Some(rest.trim_matches(|c| c == '(' || c == ')').to_string());
            sec = Section::Callers;
            continue;
        }
        if let Some(rest) = line.strip_prefix("## Callees / Referenced Types ") {
            callees_header = Some(rest.trim_matches(|c| c == '(' || c == ')').to_string());
            sec = Section::Callees;
            continue;
        }
        if let Some(item) = line.strip_prefix("- [")
            && let Some((_, rest)) = item.split_once("] ")
        {
            let compact = rest.replace("  ", " @ ");
            match sec {
                Section::Callers => callers.push(compact),
                Section::Callees => callees.push(compact),
                Section::None => {}
            }
        }
    }

    let caller_count: usize = callers_header.and_then(|s| s.parse().ok()).unwrap_or(0);
    let callee_count: usize = callees_header.and_then(|s| s.parse().ok()).unwrap_or(0);
    if caller_count == 0 && callee_count == 0 {
        return String::new();
    }

    use std::fmt::Write;
    let mut out = String::new();
    let callers_preview = if callers.is_empty() {
        "none".to_string()
    } else {
        let shown: Vec<&str> = callers.iter().take(3).map(String::as_str).collect();
        if callers.len() > 3 {
            format!("{}, +{} more", shown.join(", "), callers.len() - 3)
        } else {
            shown.join(", ")
        }
    };
    let callees_preview = if callees.is_empty() {
        "none".to_string()
    } else {
        let shown: Vec<&str> = callees.iter().take(4).map(String::as_str).collect();
        if callees.len() > 4 {
            format!("{}, +{} more", shown.join(", "), callees.len() - 4)
        } else {
            shown.join(", ")
        }
    };

    let _ = writeln!(
        out,
        "// Topos: Callers ({caller_count}): {callers_preview} | Callees ({callee_count}): {callees_preview}"
    );
    if caller_count > 0 {
        let _ = writeln!(
            out,
            "// Tip: use `find_references({{ symbol: \"{sym_name}\" }})` for full caller spans."
        );
    }
    out
}

async fn tool_edit(repo: &Path, args: &Value) -> Result<String> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;

    let mut hunks: Vec<(&str, &str, bool)> = Vec::new();
    if let Some(edits_arr) = args.get("edits").and_then(|v| v.as_array()) {
        if edits_arr.is_empty() {
            anyhow::bail!("`edits` array must not be empty");
        }
        for (idx, item) in edits_arr.iter().enumerate() {
            let old_s = item
                .get("old_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("edits[{idx}] missing required field: old_string")
                })?;
            let new_s = item
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("edits[{idx}] missing required field: new_string")
                })?;
            let rep_all = item
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if old_s == new_s {
                anyhow::bail!("edits[{idx}]: old_string and new_string must differ");
            }
            hunks.push((old_s, new_s, rep_all));
        }
    } else {
        let old_string = args
            .get("old_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow::anyhow!("missing required parameter: old_string (or provide `edits`)")
            })?;
        let new_string = args
            .get("new_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("missing required parameter: new_string"))?;
        let replace_all = args
            .get("replace_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if old_string == new_string {
            anyhow::bail!("old_string and new_string must differ");
        }
        hunks.push((old_string, new_string, replace_all));
    }

    let path = resolve_path(repo, raw)?;
    let mut updated = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;

    let multi = hunks.len() > 1;
    let mut total_replacements = 0usize;
    for (idx, (old_string, new_string, replace_all)) in hunks.iter().enumerate() {
        let matches = updated.matches(old_string).count();
        let prefix = if multi {
            format!("edits[{idx}]: ")
        } else {
            String::new()
        };
        if matches == 0 {
            anyhow::bail!("{prefix}old_string not found in {raw} (no changes written)");
        }
        if matches > 1 && !*replace_all {
            anyhow::bail!(
                "{prefix}old_string matched {matches} times in {raw}; provide more context or set replace_all=true (no changes written)"
            );
        }
        if *replace_all {
            updated = updated.replace(old_string, new_string);
            total_replacements += matches;
        } else {
            updated = updated.replacen(old_string, new_string, 1);
            total_replacements += 1;
        }
    }

    tokio::fs::write(&path, updated)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    let mut result = if multi {
        format!(
            "Edited {raw} ({} edits, {total_replacements} replacement{}).",
            hunks.len(),
            if total_replacements == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "Edited {raw} ({total_replacements} replacement{}).",
            if total_replacements == 1 { "" } else { "s" }
        )
    };
    if is_outside_repo(repo, &path) {
        result.insert_str(0, &format!("Warning: writing outside repository: {raw}\n",));
    }
    Ok(result)
}

async fn tool_write(repo: &Path, args: &Value) -> Result<String> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;
    let content = args
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: content"))?;

    let path = resolve_path(repo, raw)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, content)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    let mut result = format!("Wrote {} bytes to {raw}.", content.len());
    if is_outside_repo(repo, &path) {
        result.insert_str(0, &format!("Warning: writing outside repository: {raw}\n",));
    }
    Ok(result)
}

fn tool_find_references(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let symbol = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: symbol"))?;
    let file_filter = args.get("path").and_then(|v| v.as_str());
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("callers");
    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    let mut out = index.symbol_neighborhood_with_file(symbol, direction, file_filter)?;
    out.push_str("\n(Import-scoped across all indexed source & test files in the repository.)");
    Ok(out)
}

fn build_filtered_walker(root: &Path, include_ignored: bool) -> ignore::Walk {
    let root_owned = root.to_path_buf();
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false);
    if include_ignored {
        builder
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .ignore(false)
            .parents(false);
    } else {
        builder.add_custom_ignore_filename(".topoignore");
    }
    builder
        .filter_entry(move |entry| {
            if entry.path() == root_owned {
                return true;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                && entry.file_name().to_string_lossy() == ".git"
            {
                return false;
            }
            true
        })
        .build()
}

fn tool_grep(repo: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;

    let literal = args
        .get("literal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(100);
    let include = args
        .get("include")
        .and_then(|v| v.as_str())
        .map(|s| Glob::new(s).map(|g| g.compile_matcher()))
        .transpose()?;

    let regex_pat = if literal {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    let re = RegexBuilder::new(&regex_pat)
        .case_insensitive(!case_sensitive)
        .build()
        .context("invalid regex pattern")?;

    let root = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => resolve_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());

    let mut hits = Vec::new();
    let mut truncated = false;
    'walk: for entry in build_filtered_walker(&root, include_ignored).flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(ref matcher) = include {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !matcher.is_match(file_name) && !matcher.is_match(path) {
                continue;
            }
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let rel = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .unwrap_or(path)
            .to_string_lossy();
        for (idx, line) in text.lines().enumerate() {
            if re.is_match(line) {
                if hits.len() >= limit {
                    truncated = true;
                    break 'walk;
                }
                let preview: String = line.chars().take(200).collect();
                hits.push(format!("{rel}:{}: {preview}", idx + 1));
            }
        }
    }

    if hits.is_empty() {
        Ok("No matches found.".to_string())
    } else {
        let mut out = hits.join("\n");
        if truncated {
            out.push_str(&format!(
                "\n\n[truncated: showing first {limit} matches (limit reached); narrow with `path=` or `include=` or raise `limit`]"
            ));
        }
        if hits.len() >= 50 {
            out.push_str("\n\nTip: Many text matches found. If searching for a code symbol, use `find_references` to get import-scoped callers/references without noise.");
        }
        Ok(out)
    }
}

fn tool_glob(repo: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(100);
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let matcher = Glob::new(pattern)
        .context("invalid glob pattern")?
        .compile_matcher();

    let root = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => resolve_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());

    let collect_cap = limit.max(1000);
    let mut matches: Vec<(usize, String)> = Vec::new();
    let mut hit_collect_cap = false;
    for entry in build_filtered_walker(&root, include_ignored).flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .unwrap_or(path);
        if matcher.is_match(rel) {
            if matches.len() >= collect_cap {
                hit_collect_cap = true;
                break;
            }
            let depth = rel.components().count();
            matches.push((depth, rel.to_string_lossy().to_string()));
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let total_found = matches.len();
    matches.truncate(limit);
    let out_paths: Vec<String> = matches.into_iter().map(|(_, p)| p).collect();
    if out_paths.is_empty() {
        Ok("No files matched.".to_string())
    } else {
        let mut out = out_paths.join("\n");
        if total_found > limit || hit_collect_cap {
            let plus = if hit_collect_cap { "+" } else { "" };
            out.push_str(&format!(
                "\n\n[truncated: showing {} of {total_found}{plus} matched files; narrow with `path=` or `pattern=` or raise `limit`]",
                out_paths.len()
            ));
        }
        Ok(out)
    }
}

const SHELL_EXTERNALIZE_THRESHOLD_BYTES: usize = 16_384;
const SHELL_PREVIEW_HEAD_BYTES: usize = 2_048;
const SHELL_PREVIEW_TAIL_BYTES: usize = 2_048;
const SEARCH_OUTPUT_MAX_TOTAL_BYTES: usize = 12_288;

async fn tool_shell(
    repo: &Path,
    output_store: Option<&OutputStore>,
    args: &Value,
) -> Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: command"))?;
    let workdir = match args.get("workdir").and_then(|v| v.as_str()) {
        Some(w) => resolve_path(repo, w)?,
        None => repo.to_path_buf(),
    };
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(60_000)
        .min(300_000);

    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-c").arg(command).current_dir(&workdir);
    cmd.kill_on_drop(true);

    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("command timed out after {timeout_ms}ms"))??;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let code = out.status.code().unwrap_or(-1);

    let mut body = String::new();
    if !stdout.is_empty() {
        body.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&stderr);
    }

    if body.len() <= SHELL_EXTERNALIZE_THRESHOLD_BYTES {
        let mut res = format!("exit_code: {code}\n");
        res.push_str(&body);
        return Ok(res);
    }

    if let Some(store) = output_store {
        let label = format!("shell: {}", inline_preview(command, 80));
        let indexed = store.index_output(&label, &body)?;
        let head = slice_head_lines(&body, SHELL_PREVIEW_HEAD_BYTES);
        let tail = slice_tail_lines(&body, SHELL_PREVIEW_TAIL_BYTES);

        let mut res = format!("exit_code: {code}\n");
        res.push_str(&head);
        if !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str(&format!(
            "\n... ({} bytes, {} lines, {} chunks externalized as `{}`; use `search_output` with `source: \"{}\"` and `queries: [...]` to inspect specific parts) ...\n\n",
            indexed.raw_bytes, indexed.total_lines, indexed.chunk_count, indexed.source_id, indexed.source_id
        ));
        res.push_str(&tail);
        return Ok(res);
    }

    // Fallback when no OutputStore is attached
    let mut res = format!("exit_code: {code}\n");
    if !stdout.is_empty() {
        res.push_str(&truncate_output(&stdout, 12_000));
    }
    if !stderr.is_empty() {
        if !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str("[stderr]\n");
        res.push_str(&truncate_output(&stderr, 6_000));
    }
    Ok(res)
}

fn inline_preview(s: &str, max_chars: usize) -> String {
    let single_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut out: String = single_line.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

fn slice_head_lines(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(nl) = s[..end].rfind('\n') {
        &s[..=nl]
    } else {
        &s[..end]
    }
}

fn slice_tail_lines(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    if let Some(nl) = s[start..].find('\n') {
        &s[start + nl + 1..]
    } else {
        &s[start..]
    }
}

fn truncate_output(s: &str, max_chars: usize) -> String {
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n\n[truncated: showing first {max_chars} of {total_chars} chars]")
}

const SEARCH_SNIPPET_CONTEXT_LINES: usize = 6;
const SEARCH_SNIPPET_MAX_BYTES: usize = 1_200;

fn tool_search_output(output_store: Option<&OutputStore>, args: &Value) -> Result<String> {
    let store = output_store
        .ok_or_else(|| anyhow::anyhow!("output store is not enabled for this session"))?;

    let mut queries: Vec<String> = Vec::new();
    if let Some(arr) = args.get("queries").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                queries.push(s.to_string());
            }
        }
    }
    if let Some(single) = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        queries.push(single.to_string());
    }

    let source_filter = args
        .get("source")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Sequential line-range mode when no queries are provided
    if queries.is_empty() {
        let src = source_filter.ok_or_else(|| {
            anyhow::anyhow!("missing required parameter: `queries` (or `source` with `offset`)")
        })?;
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).max(1))
            .unwrap_or(1);
        let line_limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).clamp(1, 400))
            .unwrap_or(80);

        return match store.read_lines(src, offset, line_limit)? {
            Some((mut formatted, total_lines, last_line)) => {
                if last_line < total_lines {
                    use std::fmt::Write;
                    let _ = writeln!(
                        formatted,
                        "... ({} more lines; pass offset={} to continue)",
                        total_lines - last_line,
                        last_line + 1
                    );
                }
                Ok(formatted)
            }
            None => anyhow::bail!("unknown source ID: `{src}`"),
        };
    }

    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, 20))
        .unwrap_or(5);

    let mut out = String::new();
    let mut seen: std::collections::HashSet<(String, usize)> = std::collections::HashSet::new();
    let mut any_hit = false;

    for q in &queries {
        let hits = store.search(q, source_filter, limit)?;
        if !out.is_empty() {
            out.push('\n');
        }
        use std::fmt::Write;
        let _ = writeln!(out, "## Query: \"{q}\"");

        let mut query_hits = 0usize;
        for hit in hits {
            if !seen.insert((hit.source_id.clone(), hit.chunk_index)) {
                continue;
            }
            query_hits += 1;
            any_hit = true;

            let header = format!(
                "--- {} #{} (from L{}, {}) ---\n",
                hit.source_id, hit.chunk_index, hit.start_line, hit.label
            );
            if out.len() + header.len() >= SEARCH_OUTPUT_MAX_TOTAL_BYTES {
                let _ = writeln!(out, "... (search output budget reached; refine query)");
                break;
            }
            out.push_str(&header);

            let snippet = extract_snippet_window(
                &hit.content,
                hit.start_line,
                q,
                SEARCH_SNIPPET_CONTEXT_LINES,
                SEARCH_SNIPPET_MAX_BYTES,
            );
            let remaining = SEARCH_OUTPUT_MAX_TOTAL_BYTES - out.len();
            if snippet.len() <= remaining {
                out.push_str(&snippet);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            } else {
                let clipped = slice_head_lines(&snippet, remaining.saturating_sub(32));
                out.push_str(clipped);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                let _ = writeln!(out, "... (snippet clipped)");
                break;
            }
        }
        if query_hits == 0 {
            let _ = writeln!(out, "(no new matches)");
        }
    }

    if !any_hit && out.trim().is_empty() {
        Ok("No matches found.".to_string())
    } else {
        Ok(out)
    }
}

fn extract_snippet_window(
    content: &str,
    start_line: usize,
    query: &str,
    context_lines: usize,
    max_bytes: usize,
) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }

    let q_lower = query.to_ascii_lowercase();
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut windows: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let line_lower = line.to_ascii_lowercase();
        let matched = line_lower.contains(&q_lower)
            || (!terms.is_empty() && terms.iter().any(|t| line_lower.contains(t.as_str())));
        if matched {
            let w_start = idx.saturating_sub(context_lines);
            let w_end = (idx + context_lines + 1).min(lines.len());
            if let Some(last) = windows.last_mut()
                && w_start <= last.1
            {
                last.1 = last.1.max(w_end);
            } else {
                windows.push((w_start, w_end));
            }
        }
    }

    if windows.is_empty() {
        // Fallback: first lines of the chunk if FTS5 matched via stemming
        windows.push((0, (context_lines * 2 + 1).min(lines.len())));
    }

    let mut out = String::new();
    for (w_idx, (w_start, w_end)) in windows.iter().enumerate() {
        if w_idx > 0 {
            out.push_str("...\n");
        }
        for (idx, line) in lines[*w_start..*w_end].iter().enumerate() {
            let line_no = start_line + w_start + idx;
            let formatted = format!("L{line_no}: {line}\n");
            if out.len() + formatted.len() > max_bytes {
                out.push_str("... (window clipped)\n");
                return out;
            }
            out.push_str(&formatted);
        }
    }
    out
}

fn tool_repo_outline(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let max_syms = args
        .get("max_symbols_per_file")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let max_lines = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let package = args.get("package").and_then(|v| v.as_str());

    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    Ok(index.repo_outline_with_options(max_syms, max_lines, package))
}
