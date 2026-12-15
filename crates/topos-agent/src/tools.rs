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
                "name": "read",
                "description": "Read source from a repo by semantic or physical address, with composable facets. Address forms (tolerant parser): a symbol name (`NodeDelta`, `ToposStore.output_store`, `Type::method`, `Type.method`); a canonical id (`sym:path:name`); a file with optional line range (`src/lib.rs`, `src/lib.rs:40-60`, `src/lib.rs:40`); or a file-scoped symbol (`src/lib.rs::make_widget`). Facets include `signature`, `body` (default true), `imports`, `callers`, `callees`, `type_refs`, and `neighborhood` (`callers` + `callees`); requested sections are emitted in argument order. For path/range reads, `body` and `imports` apply to the file/window, while `signature` and graph facets resolve to indexed symbols whose spans overlap the selected file/range/window; use `body:false` for a structural-only view. When a symbol is ambiguous or unresolved, or a path is missing, the tool returns candidate ids/paths as evidence rather than guessing. For whole files, `offset`/`limit` select a 1-based line range (and narrow the symbol-overlap window for facets); only the file head is shown by default and a continuation `offset` is provided when truncated. Files above 1 MiB are truncated with a grep/range nudge.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Repo-relative or absolute path, optionally with a `:line`/`:start-end` range or `::symbol` scope (address string)." },
                        "symbol": { "type": "string", "description": "Symbol name, qualified name, canonical id (`sym:path:name`), or file-scoped `path::symbol`." },
                        "name": { "type": "string", "description": "Alias for `symbol`." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line; for whole files selects a line from the file head (and narrows the facet symbol window), for symbol reads it offsets into the symbol body (relative to its start)." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Max lines; for whole files caps lines read from the offset (and narrows the facet symbol window), for symbol reads caps the body lines shown (default 2000, capped at 64 KB)." },
                        "signature": { "type": "boolean", "description": "Include signature text (for path/range reads, for each overlapping indexed symbol)." },
                        "body": { "type": "boolean", "description": "Include source body (default true; for path/range reads, the selected file/window; set false for signature/imports/graph-only structural reads)." },
                        "imports": { "type": "boolean", "description": "Include the file's import list." },
                        "callers": { "type": "boolean", "description": "Include callers/referencers (for path/range reads, for each overlapping indexed symbol)." },
                        "callees": { "type": "boolean", "description": "Include callees/referenced types (for path/range reads, for each overlapping indexed symbol)." },
                        "type_refs": { "type": "boolean", "description": "Include type references / calls + type refs edges (for path/range reads, for each overlapping indexed symbol)." },
                        "neighborhood": { "type": "boolean", "description": "Convenience: equivalent to `callers` + `callees`; for path/range reads, applied to each overlapping indexed symbol." }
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
                "name": "review_changes",
                "description": "Inspect uncommitted changes (or a git ref range) with Topos as a compact System Graph Delta: changed symbols and edit ops grouped into impact-ordered clusters, public boundary changes, added/removed calls and imports, unchanged-caller warnings, and unmapped files. Use this before writing a commit message for multiple changes landing in one commit or whenever a structural summary of what changed is useful; prefer it over raw `git diff`/`git status` for summary context. Skip it for trivial single-change commits where you already know the change, and don't use it for unrelated git operations like push. If only some working-tree changes are staged, scope the commit message to the staged set (check with git).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "base": { "type": "string", "description": "Base git ref to compare from (default: HEAD)." },
                        "head": { "type": "string", "description": "Optional head git ref (branch, commit, etc.). Omit to inspect the working tree (staged + unstaged + untracked)." },
                        "node": { "type": "string", "description": "Optional node handle from the manifest (e.g. 'n1') to inspect that node's detailed structural or text diff." }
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
        "read" => wrap_with_files(tool_read(ctx.repo, ctx.index_cache, &args).await, false),
        "edit" => wrap_with_files(tool_edit(ctx.repo, &args).await, true),
        "write" => wrap_with_files(tool_write(ctx.repo, &args).await, true),
        "grep" => wrap(tool_grep(ctx.repo, &args), false),
        "find_references" => wrap(
            tool_find_references(ctx.repo, ctx.index_cache, &args),
            false,
        ),
        "glob" => wrap(tool_glob(ctx.repo, &args), false),
        "shell" => wrap(tool_shell(ctx.repo, ctx.output_store, &args).await, true),
        "repo_outline" => wrap(tool_repo_outline(ctx.repo, ctx.index_cache, &args), false),
        "review_changes" => wrap(tool_review_changes(ctx.repo, ctx.index_cache, &args), false),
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

use std::fmt::Write;

const READ_DEFAULT_LIMIT: usize = 2000;
const READ_MAX_LIMIT: usize = 2000;
const READ_TINY_TAIL_LINES: usize = 100;
const READ_MAX_BYTES: usize = 64 * 1024;
const READ_MAX_LINE_CHARS: usize = 2000;
const READ_MAX_FACET_SYMBOLS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadSection {
    Signature,
    Body,
    Imports,
    Callers,
    Callees,
    TypeRefs,
}

#[derive(Clone, Copy, Default)]
struct ReadFacets {
    signature: bool,
    body: bool,
    imports: bool,
    callers: bool,
    callees: bool,
    type_refs: bool,
}

impl ReadFacets {
    fn wants_graph(&self) -> bool {
        self.callers || self.callees || self.type_refs
    }

    fn wants_symbol_sections(&self) -> bool {
        self.signature || self.callers || self.callees || self.type_refs
    }

    /// A path read needs the structured renderer when it asks for anything beyond plain file source.
    fn wants_file_facets(&self) -> bool {
        self.imports || self.wants_symbol_sections() || !self.body
    }
}

fn push_section(out: &mut Vec<ReadSection>, section: ReadSection) {
    if !out.contains(&section) {
        out.push(section);
    }
}

/// Preserve the order in which facet toggles appeared in the tool arguments.
fn ordered_read_sections(args: &Value, facets: &ReadFacets) -> Vec<ReadSection> {
    let mut out = Vec::new();
    let mut body_mentioned = false;
    if let Some(obj) = args.as_object() {
        for (key, value) in obj {
            let on = value.as_bool().unwrap_or(false);
            match key.as_str() {
                "signature" if on => push_section(&mut out, ReadSection::Signature),
                "body" => {
                    body_mentioned = true;
                    if value.as_bool().unwrap_or(true) {
                        push_section(&mut out, ReadSection::Body);
                    }
                }
                "imports" if on => push_section(&mut out, ReadSection::Imports),
                "callers" if on => push_section(&mut out, ReadSection::Callers),
                "callees" if on => push_section(&mut out, ReadSection::Callees),
                "type_refs" if on => push_section(&mut out, ReadSection::TypeRefs),
                "neighborhood" if on => {
                    push_section(&mut out, ReadSection::Callers);
                    push_section(&mut out, ReadSection::Callees);
                }
                _ => {}
            }
        }
    }
    if !body_mentioned && facets.body {
        // `body` defaults on as the primary lens; explicit facet flags keep their argument order.
        out.insert(0, ReadSection::Body);
    }
    out
}

/// Unified `read` tool: a Model-C address (symbol / canonical id / `path::symbol` /
/// `path:line` / `path:start-end` / whole file) plus composable facets.
async fn tool_read(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let facet = |k: &str| args.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    let want_signature = facet("signature");
    let want_body = args
        .get("body")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let want_imports = facet("imports");
    let want_callers = facet("callers") || facet("neighborhood");
    let want_callees = facet("callees") || facet("neighborhood");
    let want_typerefs = facet("type_refs");
    let facets = ReadFacets {
        signature: want_signature,
        body: want_body,
        imports: want_imports,
        callers: want_callers,
        callees: want_callees,
        type_refs: want_typerefs,
    };
    let ordered_sections = ordered_read_sections(args, &facets);

    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_symbol = args
        .get("symbol")
        .or_else(|| args.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // `offset`/`limit` select a 1-based line window. For symbol reads they slice the symbol
    // body (relative to its start); for file reads they select lines from the file head.
    let offset = args.get("offset").and_then(|v| v.as_u64()).map(|v| (v as usize).max(1));
    let limit = args.get("limit").and_then(|v| v.as_u64()).map(|v| v as usize);

    // Semantic address (explicit symbol), optionally scoped by a `path` literal.
    if let Some(sym) = raw_symbol {
        return read_symbol_bytes(
            repo,
            index_cache,
            sym,
            raw_path,
            facets,
            &ordered_sections,
            offset,
            limit,
        )
        .await;
    }

    let Some(path_str) = raw_path else {
        anyhow::bail!(
            "missing required parameter: provide `path` (optionally with `:line`, `:start-end`, or `::symbol`) or `symbol`/`name`."
        );
    };

    // `path::symbol` — file-scoped semantic address.
    if let Some((file_part, sym_part)) = path_str.split_once("::") {
        return read_symbol_bytes(
            repo,
            index_cache,
            sym_part,
            Some(file_part),
            facets,
            &ordered_sections,
            offset,
            limit,
        )
        .await;
    }

    // `path:line` or `path:start-end` — coordinate address.
    if let Some((file_part, range_part)) = split_file_range(path_str) {
        let range_resolved = resolve_path(repo, file_part)?;
        if !range_resolved.exists() {
            return Ok((path_miss_message(repo, index_cache, file_part), Vec::new()));
        }
        let (start, end) = parse_range(range_part, args.get("offset"), args.get("limit"))?;
        return read_file_lines(
            repo,
            index_cache,
            file_part,
            &range_resolved,
            start,
            end,
            &facets,
            &ordered_sections,
        )
        .map(|out| (out, Vec::new()));
    }

    // `path:symbol` sugar (only when the prefix is an existing file).
    if let Some((file_part, sym_part)) = split_path_symbol_sugar(path_str) {
        let file_resolved = resolve_path(repo, file_part)?;
        if file_resolved.is_file() {
            return read_symbol_bytes(
                repo,
                index_cache,
                sym_part,
                Some(file_part),
                facets,
                &ordered_sections,
                offset,
                limit,
            )
            .await;
        }
    }

    // Whole file / directory.
    let resolved = resolve_path(repo, path_str)?;
    if !resolved.exists() {
        return Ok((path_miss_message(repo, index_cache, path_str), Vec::new()));
    }
    read_path_target(
        repo,
        index_cache,
        &resolved,
        path_str,
        args,
        &facets,
        &ordered_sections,
    )
    .await
}

/// Split a trailing `:line` or `:start-end` suffix from a physical path.
fn split_file_range(s: &str) -> Option<(&str, &str)> {
    let idx = s.rfind(':')?;
    let range = &s[idx + 1..];
    if range.is_empty() || range.bytes().any(|b| !(b.is_ascii_digit() || b == b'-')) {
        return None;
    }
    Some((&s[..idx], range))
}

fn parse_range(
    range_str: &str,
    offset: Option<&Value>,
    limit: Option<&Value>,
) -> Result<(usize, usize)> {
    let explicit_offset = offset
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).max(1));
    let explicit_limit = limit.and_then(|v| v.as_u64()).map(|v| v as usize);
    let (range_start, range_end) = if let Some((a_str, b_str)) = range_str.split_once('-') {
        let (Ok(a), Ok(b)) = (
            a_str.trim().parse::<usize>(),
            b_str.trim().parse::<usize>(),
        ) else {
            anyhow::bail!("invalid range `{range_str}` (expected `start-end` of lines)");
        };
        (a.max(1), b.max(1))
    } else {
        let line = range_str
            .trim()
            .parse::<usize>()
            .map_err(|_| anyhow::anyhow!("invalid line range `{range_str}`"))?;
        (line.max(1), line.max(1))
    };
    let start = explicit_offset.unwrap_or(range_start);
    let end = explicit_limit
        .map(|l| start.saturating_add(l.saturating_sub(1)))
        .unwrap_or(range_end.max(start));
    Ok((start, end.max(start)))
}

/// Resolve a symbol address (name / qualified / canonical / `path::symbol` /
/// `path:symbol`) and render its requested facets.
async fn read_symbol_bytes(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    symbol: &str,
    scope_path: Option<&str>,
    facets: ReadFacets,
    ordered_sections: &[ReadSection],
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<(String, Vec<String>)> {
    let explicit_scope = resolve_scope(repo, scope_path)?;

    let (selected, neighborhoods, imports_by_file) = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let index = cache.get_or_refresh(repo)?;

        let mut scope = explicit_scope;
        let mut selected = resolve_index_symbols(&index, symbol, scope.as_deref());

        // Support embedded `path::symbol` / `path:symbol` only when the full query does not
        // resolve on its own (so `Type::method` stays a qualified symbol address).
        if selected.is_empty()
            && scope_path.is_none()
            && let Some((file_part, sym_part)) = split_embedded_symbol_scope(repo, &index, symbol)
            && let Some(rel) = resolve_scope(repo, Some(&file_part))?
        {
            let scoped = resolve_index_symbols(&index, &sym_part, Some(&rel));
            if !scoped.is_empty() {
                selected = scoped;
                scope = Some(rel);
            }
        }

        if selected.is_empty() {
            return Ok((
                symbol_miss_message(&index, symbol, scope.as_deref()),
                Vec::new(),
            ));
        }

        if selected.len() > 3 {
            return Ok((ambiguity_message(symbol, &selected), Vec::new()));
        }

        let mut neighborhoods = std::collections::HashMap::new();
        if facets.wants_graph() {
            for sym in &selected {
                let raw = index
                    .symbol_neighborhood_with_file(
                        &sym.canonical_id(),
                        "both",
                        Some(&sym.file),
                    )
                    .unwrap_or_default();
                neighborhoods.insert(sym.canonical_id(), parse_neighborhood(&raw));
            }
        }

        let mut imports_by_file: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        if facets.imports {
            for sym in &selected {
                if imports_by_file.contains_key(&sym.file) {
                    continue;
                }
                let imports: Vec<&str> = index
                    .files
                    .iter()
                    .find(|f| f.path == sym.file)
                    .map(|f| {
                        f.imports
                            .iter()
                            .map(|i| i.source.trim())
                            .filter(|s| !s.is_empty())
                            .take(25)
                            .collect()
                    })
                    .unwrap_or_default();
                imports_by_file.insert(sym.file.clone(), imports.join(", "));
            }
        }

        (selected, neighborhoods, imports_by_file)
    };

    let mut sections = Vec::with_capacity(selected.len());
    let mut touched_files = Vec::new();
    for sym in &selected {
        let abs_path = repo.join(&sym.file);
        let content = tokio::fs::read_to_string(&abs_path)
            .await
            .with_context(|| format!("failed to read {}", sym.file))?;
        let lines: Vec<&str> = content.lines().collect();
        if !touched_files.contains(&sym.file) {
            touched_files.push(sym.file.clone());
        }
        if lines.is_empty() {
            continue;
        }

        let raw_start = sym.span.start_line.max(1).min(lines.len());
        let start_line = expand_leading_docs_and_attrs(&lines, raw_start);
        let end_line = sym.span.end_line.max(start_line).min(lines.len());

        // `offset`/`limit` (when provided) window the body lines relative to its start.
        // They only trim the Body section: signature, imports, and graph sections are
        // unaffected. With `body:false`, nothing is sliced and they are a silent no-op.
        let body_start = offset
            .map(|o| start_line.saturating_add(o.saturating_sub(1)))
            .unwrap_or(start_line)
            .min(end_line);
        let body_end = match limit {
            Some(l) => body_start.saturating_add(l.saturating_sub(1)).min(end_line),
            None => end_line,
        };

        let mut sec = String::new();
        let _ = writeln!(
            sec,
            "// {}:{}-{} ({})  id={}",
            sym.file,
            start_line,
            end_line,
            sym.qualified_name,
            sym.canonical_id()
        );

        let neighborhood = neighborhoods.get(&sym.canonical_id());
        for section in ordered_sections {
            match section {
                ReadSection::Signature
                | ReadSection::Callers
                | ReadSection::Callees
                | ReadSection::TypeRefs => {
                    write_symbol_facet_section(&mut sec, sym, neighborhood, *section);
                }
                ReadSection::Body => {
                    let _ = writeln!(sec, "// Body:");
                    for line_no in body_start..=body_end {
                        let _ = writeln!(sec, "{line_no}: {}", lines[line_no - 1]);
                    }
                }
                ReadSection::Imports => {
                    let imports = imports_by_file
                        .get(&sym.file)
                        .map(String::as_str)
                        .unwrap_or("");
                    sec.push_str(&format_imports_line(imports));
                }
            }
        }
        sections.push(sec.trim_end().to_string());
    }

    Ok((sections.join("\n"), touched_files))
}

/// Recognize `path:symbol` sugar (repo-relative paths contain `/`).
fn split_path_symbol_sugar(s: &str) -> Option<(&str, &str)> {
    if !s.contains('/') {
        return None;
    }
    let idx = s.rfind(':')?;
    let (file, sym) = (&s[..idx], &s[idx + 1..]);
    if file.is_empty() || sym.is_empty() {
        return None;
    }
    Some((file, sym))
}

fn split_embedded_symbol_scope(
    repo: &Path,
    index: &topos_core::RepoIndex,
    symbol: &str,
) -> Option<(String, String)> {
    if symbol.starts_with("sym:") {
        return None;
    }
    if let Some((file, sym)) = symbol.split_once("::")
        && !file.is_empty()
        && !sym.is_empty()
        && symbol_prefix_is_file(repo, index, file)
    {
        return Some((file.to_string(), sym.to_string()));
    }
    if let Some((file, sym)) = split_path_symbol_sugar(symbol)
        && symbol_prefix_is_file(repo, index, file)
    {
        return Some((file.to_string(), sym.to_string()));
    }
    None
}

fn symbol_prefix_is_file(repo: &Path, index: &topos_core::RepoIndex, prefix: &str) -> bool {
    if prefix.contains('/') {
        return true;
    }
    if index
        .files
        .iter()
        .any(|f| f.path == prefix || f.path.ends_with(prefix))
    {
        return true;
    }
    resolve_path(repo, prefix)
        .map(|p| p.is_file())
        .unwrap_or(false)
}

fn resolve_index_symbols(
    index: &topos_core::RepoIndex,
    query: &str,
    scope: Option<&str>,
) -> Vec<topos_core::lang::ExtractedSymbol> {
    let mut selected = match_symbols_in_index(index, query, scope);
    if selected.is_empty()
        && let Some(norm) = normalize_definition_query(query)
    {
        selected = match_symbols_in_index(index, &norm, scope);
    }
    selected.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.span.start_line.cmp(&b.span.start_line))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });
    selected
}

fn ambiguity_message(symbol: &str, selected: &[topos_core::lang::ExtractedSymbol]) -> String {
    let mut msg = format!(
        "Multiple symbols match `{symbol}` ({} total). Specify a canonical id (`id=sym:<file>:<symbol>`) or `path::symbol` to disambiguate:\n",
        selected.len()
    );
    for s in selected.iter().take(15) {
        let _ = writeln!(
            msg,
            "  - {} ({}:{}-{})  id={}",
            s.qualified_name,
            s.file,
            s.span.start_line,
            s.span.end_line,
            s.canonical_id()
        );
    }
    if selected.len() > 15 {
        let _ = writeln!(msg, "  ... ({} more)", selected.len() - 15);
    }
    msg
}

fn symbol_miss_message(
    index: &topos_core::RepoIndex,
    symbol: &str,
    scope: Option<&str>,
) -> String {
    let mut out = format!("Symbol `{symbol}` not found in the repo index.\n");
    if let Some(ff) = scope {
        let mut all: Vec<&topos_core::lang::ExtractedSymbol> = Vec::new();
        let mut ranked: Vec<(f32, &topos_core::lang::ExtractedSymbol)> = Vec::new();
        for file in &index.files {
            if file.path != ff && !file.path.ends_with(ff) {
                continue;
            }
            for s in &file.symbols {
                all.push(s);
                let score = symbol_match_score(symbol, s);
                if score >= 0.35 {
                    ranked.push((score, s));
                }
            }
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.file.cmp(&b.1.file))
                .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
        });
        let candidates: Vec<&topos_core::lang::ExtractedSymbol> = if !ranked.is_empty() {
            let _ = writeln!(out, " Matching definitions in `{ff}` (disambiguate or refine):");
            ranked.into_iter().take(10).map(|(_, s)| s).collect()
        } else if !all.is_empty() {
            let _ = writeln!(out, " Available definitions in `{ff}`:");
            all.sort_by(|a, b| {
                a.span
                    .start_line
                    .cmp(&b.span.start_line)
                    .then_with(|| a.qualified_name.cmp(&b.qualified_name))
            });
            all.into_iter().take(15).collect()
        } else {
            let _ = writeln!(out, " No indexed definitions in `{ff}`.");
            Vec::new()
        };
        for s in candidates {
            let _ = writeln!(
                out,
                "  - {} ({}:{}-{})  id={}",
                s.qualified_name,
                s.file,
                s.span.start_line,
                s.span.end_line,
                s.canonical_id()
            );
        }
    } else {
        let mut ranked: Vec<(f32, &topos_core::lang::ExtractedSymbol)> = index
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter_map(|s| {
                let score = symbol_match_score(symbol, s);
                (score >= 0.35).then_some((score, s))
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.file.cmp(&b.1.file))
                .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
        });
        if ranked.is_empty() {
            let _ = writeln!(out, " No similar definitions found.");
        } else {
            let _ = writeln!(out, " Did you mean:");
            for (_, s) in ranked.into_iter().take(8) {
                let _ = writeln!(
                    out,
                    "  - {} ({}:{}-{})  id={}",
                    s.qualified_name,
                    s.file,
                    s.span.start_line,
                    s.span.end_line,
                    s.canonical_id()
                );
            }
        }
    }
    let _ = write!(
        out,
        "Use `read(symbol=\"sym:<file>:<symbol>\")`, `read(path=\"<file>\")`, or `grep` for text search."
    );
    out
}

fn symbol_match_score(query: &str, sym: &topos_core::lang::ExtractedSymbol) -> f32 {
    let q = query.to_ascii_lowercase();
    if q.is_empty() {
        return 0.0;
    }
    let name = sym.name.to_ascii_lowercase();
    let qname = sym.qualified_name.to_ascii_lowercase();
    let file = sym.file.to_ascii_lowercase();
    let mut score = string_similarity(&q, &name)
        .max(string_similarity(&q, &qname))
        .max(string_similarity(&q, &file));
    // Compare against the path-stripped file name too.
    if let Some(base) = file.rsplit('/').next() {
        score = score.max(string_similarity(&q, base));
    }
    if name.contains(&q) || qname.contains(&q) {
        score = score.max(0.8);
    }
    score
}

fn path_miss_message(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    raw_path: &str,
) -> String {
    let mut candidates: Vec<(f32, String)> = Vec::new();
    if let Ok(mut cache) = index_cache.lock()
        && let Ok(index) = cache.get_or_refresh(repo)
    {
        for file in &index.files {
            let score = path_match_score(raw_path, &file.path);
            if score >= 0.35 {
                candidates.push((score, file.path.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    let mut out = format!("Path `{raw_path}` not found.\n");
    if candidates.is_empty() {
        let _ = writeln!(out, "Use `glob` or `grep` to locate files in the repo.");
    } else {
        let _ = writeln!(out, "Did you mean:");
        for (_, path) in candidates.into_iter().take(5) {
            let _ = writeln!(out, "  - read(path=\"{path}\")");
        }
    }
    out
}

fn path_match_score(query: &str, candidate: &str) -> f32 {
    let q = query
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase();
    let c = candidate.to_ascii_lowercase();
    let q_base = q.rsplit('/').next().unwrap_or(&q);
    let c_base = c.rsplit('/').next().unwrap_or(&c);
    let mut score = string_similarity(&q, &c).max(string_similarity(q_base, c_base));
    if c.contains(&q) || q.contains(&c) {
        score = score.max(0.8);
    }
    score
}

fn string_similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let max_len = a_chars.len().max(b_chars.len());
    if max_len == 0 {
        return 1.0;
    }
    let dist = levenshtein_chars(&a_chars, &b_chars);
    1.0 - (dist as f32 / max_len as f32)
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn resolve_scope(repo: &Path, scope: Option<&str>) -> Result<Option<String>> {
    let Some(s) = scope else { return Ok(None) };
    let resolved = resolve_path(repo, s)?;
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let rel = resolved
        .strip_prefix(&repo_canon)
        .or_else(|_| resolved.strip_prefix(repo))
        .unwrap_or(&resolved)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(Some(rel))
}

/// Read an explicit `start..=end` line range from a file with line numbers.
fn read_file_lines(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    display_path: &str,
    path: &Path,
    start: usize,
    end: usize,
    facets: &ReadFacets,
    ordered_sections: &[ReadSection],
) -> Result<String> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = start.max(1);
    if start > total {
        anyhow::bail!(
            "range `{start}..={end}` is beyond end of file `{display_path}` (file has {total} lines); the last line is {total}"
        );
    }
    if total == 0 {
        if facets.wants_file_facets() {
            let rel_path = repo_relative_path(repo, path);
            let data = collect_file_facets(repo, index_cache, &rel_path, start, start, facets)?;
            return Ok(render_structured_path_read(
                display_path,
                start,
                start,
                Some(""),
                &data,
                ordered_sections,
            ));
        }
        return Ok(format!(
            "// {display_path}:{start}-{start} (0 lines; file has {total} lines)"
        ));
    }
    let end = end.max(start).min(total);
    if !facets.wants_file_facets() {
        let mut out = String::new();
        for line_no in start..=end {
            let _ = writeln!(out, "{line_no}: {}", lines[line_no - 1]);
        }
        let _ = write!(
            out,
            "// {}:{}-{} ({} lines)",
            display_path,
            start,
            end,
            end.saturating_sub(start) + 1
        );
        return Ok(out);
    }

    let rel_path = repo_relative_path(repo, path);
    let data = collect_file_facets(repo, index_cache, &rel_path, start, end, facets)?;
    let mut body_lines = String::new();
    for line_no in start..=end {
        let _ = writeln!(body_lines, "{line_no}: {}", lines[line_no - 1]);
    }
    let mut out = render_structured_path_read(
        display_path,
        start,
        end,
        Some(&body_lines),
        &data,
        ordered_sections,
    );
    let _ = writeln!(
        out,
        "// {}:{}-{} ({} lines)",
        display_path,
        start,
        end,
        end.saturating_sub(start) + 1
    );
    Ok(out)
}

fn repo_relative_path(repo: &Path, path: &Path) -> String {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let file_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    file_canon
        .strip_prefix(&repo_canon)
        .or_else(|_| path.strip_prefix(&repo_canon))
        .or_else(|_| file_canon.strip_prefix(repo))
        .or_else(|_| path.strip_prefix(repo))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

struct FileFacetSymbol {
    sym: topos_core::lang::ExtractedSymbol,
    neighborhood: Option<NeighborhoodData>,
}

struct FileFacetData {
    imports: String,
    symbols: Vec<FileFacetSymbol>,
    total_symbols: usize,
}

fn symbol_overlaps_window(
    sym: &topos_core::lang::ExtractedSymbol,
    start_line: usize,
    end_line: usize,
) -> bool {
    let sym_start = sym.span.start_line.max(1);
    let sym_end = sym.span.end_line.max(sym_start);
    start_line <= sym_end && end_line >= sym_start
}

fn collect_file_facets(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    facets: &ReadFacets,
) -> Result<FileFacetData> {
    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    let file = index.files.iter().find(|f| f.path == rel_path);
    let imports = file
        .map(|f| {
            f.imports
                .iter()
                .map(|i| i.source.trim())
                .filter(|s| !s.is_empty())
                .take(25)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let mut selected: Vec<topos_core::lang::ExtractedSymbol> = file
        .map(|f| {
            f.symbols
                .iter()
                .filter(|s| symbol_overlaps_window(s, start_line, end_line))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    selected.sort_by(|a, b| {
        a.span
            .start_line
            .cmp(&b.span.start_line)
            .then_with(|| a.span.end_line.cmp(&b.span.end_line))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });
    let total_symbols = selected.len();
    selected.truncate(READ_MAX_FACET_SYMBOLS);

    let mut symbols = Vec::with_capacity(selected.len());
    for sym in selected {
        let neighborhood = if facets.wants_graph() {
            let raw = index
                .symbol_neighborhood_with_file(&sym.canonical_id(), "both", Some(&sym.file))
                .unwrap_or_default();
            Some(parse_neighborhood(&raw))
        } else {
            None
        };
        symbols.push(FileFacetSymbol { sym, neighborhood });
    }

    Ok(FileFacetData {
        imports,
        symbols,
        total_symbols,
    })
}

fn render_structured_path_read(
    display_path: &str,
    start_line: usize,
    end_line: usize,
    body_lines: Option<&str>,
    data: &FileFacetData,
    ordered_sections: &[ReadSection],
) -> String {
    let symbol_sections: Vec<ReadSection> = ordered_sections
        .iter()
        .copied()
        .filter(|s| {
            matches!(
                s,
                ReadSection::Signature
                    | ReadSection::Callers
                    | ReadSection::Callees
                    | ReadSection::TypeRefs
            )
        })
        .collect();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// {}:{}-{} (file read; {} indexed symbol{} in scope)",
        display_path,
        start_line.max(1),
        end_line.max(start_line.max(1)),
        data.total_symbols,
        if data.total_symbols == 1 { "" } else { "s" }
    );

    let mut symbols_emitted = false;
    for section in ordered_sections {
        match section {
            ReadSection::Body => {
                let _ = writeln!(out, "// Body:");
                if let Some(body) = body_lines {
                    out.push_str(body);
                    if !body.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            ReadSection::Imports => {
                out.push_str(&format_imports_line(&data.imports));
            }
            ReadSection::Signature
            | ReadSection::Callers
            | ReadSection::Callees
            | ReadSection::TypeRefs => {
                if symbols_emitted {
                    continue;
                }
                symbols_emitted = true;
                render_file_symbol_blocks(&mut out, &data.symbols, data.total_symbols, &symbol_sections);
            }
        }
    }
    if !symbols_emitted && !symbol_sections.is_empty() {
        render_file_symbol_blocks(&mut out, &data.symbols, data.total_symbols, &symbol_sections);
    }
    if out.lines().count() <= 1 {
        let _ = writeln!(
            out,
            "// Body omitted; no other facets requested. Add `signature`, `imports`, `callers`, `callees`, `type_refs`, or `neighborhood`, or set `body=true`."
        );
    }
    out
}

fn render_file_symbol_blocks(
    out: &mut String,
    symbols: &[FileFacetSymbol],
    total_symbols: usize,
    sections: &[ReadSection],
) {
    if symbols.is_empty() {
        let _ = writeln!(out, "// Topos: symbols in scope (0): none");
        return;
    }
    let mut emitted = 0usize;
    let mut truncated_by_bytes = false;
    for entry in symbols {
        let mut block = String::new();
        let start = entry.sym.span.start_line.max(1);
        let end = entry.sym.span.end_line.max(start);
        let _ = writeln!(
            block,
            "// {}:{}-{} ({})  id={}",
            entry.sym.file,
            start,
            end,
            entry.sym.qualified_name,
            entry.sym.canonical_id()
        );
        for section in sections {
            write_symbol_facet_section(&mut block, &entry.sym, entry.neighborhood.as_ref(), *section);
        }
        let block = block.trim_end();
        if emitted > 0 && out.len() + block.len() + 1 > READ_MAX_BYTES {
            truncated_by_bytes = true;
            break;
        }
        out.push_str(block);
        out.push('\n');
        emitted += 1;
    }
    let remaining = total_symbols.saturating_sub(emitted);
    if remaining > 0 {
        let reason = if truncated_by_bytes {
            " (64 KB cap)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "// ... ({remaining} more symbol{} in scope{reason}; narrow with `path:start-end` or `read(symbol=...)`)",
            if remaining == 1 { "" } else { "s" }
        );
    }
}

/// Language-agnostic fallback normalization for symbol queries when exact matching
/// finds nothing: strips ` @ file:lines` footer suffixes, takes the last
/// whitespace-separated token (e.g. `Struct IndexedFile` -> `IndexedFile`), and trims
/// backticks / trailing `()`.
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

/// Build the canonical-ID candidate form(s) for a query (`sym:{file}:{qualified_name}`).
fn canonical_candidate_queries(query: &str) -> Vec<String> {
    if query.starts_with("sym:") {
        vec![query.to_string()]
    } else if query.contains('/') && query.contains(':') {
        vec![format!("sym:{query}")]
    } else {
        Vec::new()
    }
}

fn match_symbols_in_index(
    index: &topos_core::RepoIndex,
    query: &str,
    file_filter: Option<&str>,
) -> Vec<topos_core::lang::ExtractedSymbol> {
    let dotted = query.replace("::", ".");
    let sym_lower = dotted.to_ascii_lowercase();
    let canonical_candidates = canonical_candidate_queries(query);
    let is_canonical = |s: &topos_core::lang::ExtractedSymbol| {
        canonical_candidates
            .iter()
            .any(|c| s.canonical_id() == *c)
    };

    let mut canonical = Vec::new();
    let mut tier0 = Vec::new();
    let mut tier1 = Vec::new();

    for file in &index.files {
        if let Some(ff) = file_filter
            && file.path != ff
            && !file.path.ends_with(ff)
        {
            continue;
        }
        for s in &file.symbols {
            if is_canonical(s) {
                canonical.push(s.clone());
            } else if s.qualified_name == query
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

    if !canonical.is_empty() {
        canonical
    } else if !tier0.is_empty() {
        tier0
    } else {
        tier1
    }
}

/// Expand a symbol's definition span up to include leading doc-comments, `#[...]` attrs,
/// and `@...` decorators so the rendered body carries its doc context.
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

#[derive(Clone)]
struct NeighborEntry {
    edge_kind: String,
    display: String,
}

#[derive(Default)]
struct NeighborhoodData {
    callers: Vec<NeighborEntry>,
    callees: Vec<NeighborEntry>,
}

fn parse_neighborhood(raw: &str) -> NeighborhoodData {
    enum Section {
        None,
        Callers,
        Callees,
    }
    let mut sec = Section::None;
    let mut out = NeighborhoodData::default();
    for line in raw.lines() {
        if line.starts_with("## Callers / Referencers ") {
            sec = Section::Callers;
            continue;
        }
        if line.starts_with("## Callees / Referenced Types ") {
            sec = Section::Callees;
            continue;
        }
        if let Some(item) = line.strip_prefix("- [")
            && let Some((edge, rest)) = item.split_once("] ")
        {
            let display = rest.trim().replace("  ", " @ ");
            let entry = NeighborEntry {
                edge_kind: edge.to_string(),
                display,
            };
            match sec {
                Section::Callers => out.callers.push(entry),
                Section::Callees => out.callees.push(entry),
                Section::None => {}
            }
        }
    }
    out
}

fn write_symbol_facet_section(
    out: &mut String,
    sym: &topos_core::lang::ExtractedSymbol,
    neighborhood: Option<&NeighborhoodData>,
    section: ReadSection,
) {
    match section {
        ReadSection::Signature => {
            let sig = sym.signature_text.trim();
            if sig.is_empty() {
                let _ = writeln!(out, "// Signature: (unavailable)");
            } else {
                let mut sig_lines = sig.lines();
                if let Some(first) = sig_lines.next() {
                    let _ = writeln!(out, "// Signature: {first}");
                }
                for line in sig_lines {
                    let _ = writeln!(out, "//   {line}");
                }
            }
        }
        ReadSection::Callers => {
            let callers = neighborhood.map(|n| n.callers.as_slice()).unwrap_or(&[]);
            out.push_str(&format_neighbor_section("Callers", callers));
            if !callers.is_empty() {
                let _ = writeln!(
                    out,
                    "// Tip: use `find_references({{ symbol: \"{}\" }})` for full caller spans.",
                    sym.name
                );
            }
        }
        ReadSection::Callees => {
            let callees = neighborhood.map(|n| n.callees.as_slice()).unwrap_or(&[]);
            out.push_str(&format_neighbor_section("Callees", callees));
        }
        ReadSection::TypeRefs => {
            let mut refs: Vec<NeighborEntry> = Vec::new();
            if let Some(n) = neighborhood {
                refs.extend(
                    n.callers
                        .iter()
                        .filter(|e| e.edge_kind == "refs_type")
                        .cloned(),
                );
                refs.extend(
                    n.callees
                        .iter()
                        .filter(|e| e.edge_kind == "refs_type")
                        .cloned(),
                );
            }
            out.push_str(&format_neighbor_section("Type refs", &refs));
        }
        ReadSection::Body | ReadSection::Imports => {}
    }
}

fn format_imports_line(imports: &str) -> String {
    if imports.is_empty() {
        "// Imports: none\n".to_string()
    } else {
        format!("// Imports: {imports}\n")
    }
}

fn format_neighbor_section(label: &str, entries: &[NeighborEntry]) -> String {
    let mut out = String::new();
    if entries.is_empty() {
        let _ = writeln!(out, "// Topos: {label} (0): none");
        return out;
    }
    let max_shown = 5;
    let shown: Vec<&str> = entries
        .iter()
        .take(max_shown)
        .map(|e| e.display.as_str())
        .collect();
    let mut line = format!(
        "// Topos: {label} ({}): {}",
        entries.len(),
        shown.join(", ")
    );
    if entries.len() > max_shown {
        line.push_str(&format!(", +{} more", entries.len() - max_shown));
    }
    let _ = writeln!(out, "{line}");
    out
}

/// Render a file's indexed top-level definitions as a jump-outline (used when a whole-file
/// read is truncated).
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

    let mut out = format!(
        "\nFile definitions (use `read(symbol=\"<name>\", path=\"{rel_path}\")` or `read(path=\"{rel_path}\", offset=..., limit=...)` to jump directly):\n"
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

/// Read a whole file (with optional 1-based `offset`/`limit`) or a directory listing,
/// appending a file-symbol outline when truncated and a continuation `offset` hint last.
async fn read_path_target(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    path: &Path,
    raw_display: &str,
    args: &Value,
    facets: &ReadFacets,
    ordered_sections: &[ReadSection],
) -> Result<(String, Vec<String>)> {
    if path.is_dir() {
        if facets.wants_file_facets() {
            anyhow::bail!(
                "facets (`signature`, `imports`, `callers`, `callees`, `type_refs`, `neighborhood`, or `body:false`) cannot be applied to a directory; provide a file path or symbol."
            );
        }
        let mut entries = Vec::new();
        let mut rd = tokio::fs::read_dir(path)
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
        return Ok((entries.join("\n"), Vec::new()));
    }

    let file_bytes = tokio::fs::metadata(path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let content = tokio::fs::read_to_string(path)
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
    if !explicit_limit
        && target_end_idx < lines.len()
        && lines.len() - target_end_idx <= READ_TINY_TAIL_LINES
    {
        target_end_idx = lines.len();
    }

    let mut body_out = String::new();
    let mut actual_end_idx = start_idx;
    let mut hit_byte_cap = false;
    for (idx, line) in lines[start_idx..target_end_idx].iter().enumerate() {
        let line_no = start_idx + idx + 1;
        let mut formatted = String::new();
        if line.chars().count() > READ_MAX_LINE_CHARS {
            let truncated: String = line.chars().take(READ_MAX_LINE_CHARS).collect();
            let _ = writeln!(formatted, "{line_no}: {truncated}... [line truncated]");
        } else {
            let _ = writeln!(formatted, "{line_no}: {line}");
        }
        if idx > 0 && body_out.len() + formatted.len() > READ_MAX_BYTES {
            hit_byte_cap = true;
            break;
        }
        body_out.push_str(&formatted);
        actual_end_idx = start_idx + idx + 1;
    }

    let huge_file = file_bytes > topos_core::MAX_INDEX_FILE_BYTES;
    if !facets.wants_file_facets() {
        let mut out = body_out;
        if huge_file && !explicit_offset && !explicit_limit {
            let _ = writeln!(
                out,
                "// Note: `{raw_display}` is {file_bytes} bytes (above the {} byte index limit); showing lines {}-{}. Use `grep` or `read(path=\"{raw_display}:start-end\")` to target a region.",
                topos_core::MAX_INDEX_FILE_BYTES,
                start_idx + 1,
                actual_end_idx
            );
        }

        if actual_end_idx < lines.len() {
            if !explicit_offset {
                let rel_path = repo_relative_path(repo, path);
                if let Some(outline) = file_symbol_outline(repo, index_cache, &rel_path) {
                    out.push_str(&outline);
                }
            }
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
        return Ok((out, Vec::new()));
    }

    let rel_path = repo_relative_path(repo, path);
    let facet_start = start_idx + 1;
    let facet_end = if !explicit_offset && !explicit_limit {
        lines.len().max(facet_start)
    } else {
        target_end_idx.max(facet_start)
    };
    let data = collect_file_facets(
        repo,
        index_cache,
        &rel_path,
        facet_start,
        facet_end,
        facets,
    )?;
    let body_opt = facets.body.then_some(body_out.as_str());
    let mut out = render_structured_path_read(
        raw_display,
        facet_start,
        facet_end,
        body_opt,
        &data,
        ordered_sections,
    );
    if facets.body {
        if huge_file && !explicit_offset && !explicit_limit {
            let _ = writeln!(
                out,
                "// Note: `{raw_display}` is {file_bytes} bytes (above the {} byte index limit); showing lines {}-{}. Use `grep` or `read(path=\"{raw_display}:start-end\")` to target a region.",
                topos_core::MAX_INDEX_FILE_BYTES,
                facet_start,
                actual_end_idx
            );
        }
        if actual_end_idx < lines.len() {
            if !explicit_offset && data.symbols.is_empty() {
                if let Some(outline) = file_symbol_outline(repo, index_cache, &rel_path) {
                    out.push_str(&outline);
                }
            }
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
    }
    Ok((out, Vec::new()))
}

// --- end read tool ---

async fn tool_edit(repo: &Path, args: &Value) -> Result<(String, Vec<String>)> {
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
    let touched = if is_outside_repo(repo, &path) {
        Vec::new()
    } else {
        vec![repo_relative_path(repo, &path)]
    };
    Ok((result, touched))
}

async fn tool_write(repo: &Path, args: &Value) -> Result<(String, Vec<String>)> {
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
    let touched = if is_outside_repo(repo, &path) {
        Vec::new()
    } else {
        vec![repo_relative_path(repo, &path)]
    };
    Ok((result, touched))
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

fn validate_git_ref_arg(name: &str, raw: &str) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        anyhow::bail!("`{name}` cannot be empty");
    }
    if value.starts_with('-') || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        anyhow::bail!("invalid `{name}` git ref: `{value}`");
    }
    Ok(value.to_string())
}

fn tool_review_changes(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let base = match args.get("base").and_then(|v| v.as_str()) {
        Some(raw) => validate_git_ref_arg("base", raw)?,
        None => "HEAD".to_string(),
    };
    let head = match args.get("head").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => Some(validate_git_ref_arg("head", raw)?),
        _ => None,
    };
    let node_target = args
        .get("node")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let delta = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let mut delta = cache.compute_delta_unriched_cached(repo, &base, head.as_deref())?;
        let index = cache.get_or_refresh(repo)?;
        if delta.nodes.iter().any(|n| n.role == topos_protocol::NodeRole::Changed) {
            index.enrich_cached_delta(&mut delta);
        }
        delta
    };

    if let Some(target) = node_target {
        let node = topos_core::find_node(&delta, target)
            .ok_or_else(|| anyhow::anyhow!("node '{target}' not found in delta"))?;
        return Ok(topos_protocol::manifest::format_node_diff(node, None));
    }

    Ok(delta.to_manifest())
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
