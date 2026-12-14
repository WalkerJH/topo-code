use crate::output_store::OutputStore;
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
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_symbol",
                "description": "Jump straight to one or more code symbols' full definitions (with callers and callees) without needing file paths or line numbers. Supports `Type::method` and `Type.method` qualified names, with fuzzy fallback. Pass `symbols: [...]` to fetch multiple symbols in one call. Use `read(path)` instead if you need most of a file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string", "description": "Single symbol or qualified name (e.g. `MyStruct::new`, `MyStruct.new`, `ImpactOutline`)." },
                        "symbols": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Batch of symbol names to fetch in a single call."
                        },
                        "path": { "type": "string", "description": "Optional repo-relative file path to disambiguate." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file or directory by path (with optional 1-based `offset`/`limit`). For jumping to a specific code symbol without reading a whole file, prefer `read_symbol`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string", "description": "Optional symbol name (alias for `read_symbol`)." },
                        "path": { "type": "string", "description": "Repo-relative or absolute path." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line number" },
                        "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of lines to return (default 800)" }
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
    ])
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
    let args: Value = match serde_json::from_str(args_json) {
        Ok(v) => v,
        Err(e) => {
            return ToolExecResult {
                output: format!("Invalid JSON arguments for `{name}`: {e}"),
                is_error: true,
                may_have_mutated: false,
            };
        }
    };

    match name {
        "read" | "read_symbol" => wrap(tool_read(repo, index_cache, &args).await, false),
        "edit" => wrap(tool_edit(repo, &args).await, true),
        "write" => wrap(tool_write(repo, &args).await, true),
        "grep" => wrap(tool_grep(repo, &args), false),
        "find_references" => wrap(tool_find_references(repo, index_cache, &args), false),
        "glob" => wrap(tool_glob(repo, &args), false),
        "shell" => wrap(tool_shell(repo, output_store, &args).await, true),
        "repo_outline" => wrap(tool_repo_outline(repo, index_cache, &args), false),
        "search_output" => wrap(tool_search_output(output_store, &args), false),
        _ => ToolExecResult {
            output: format!("Unknown tool: {name}"),
            is_error: true,
            may_have_mutated: false,
        },
    }
}

fn wrap(res: Result<String>, may_have_mutated: bool) -> ToolExecResult {
    match res {
        Ok(output) => ToolExecResult {
            output,
            is_error: false,
            may_have_mutated,
        },
        Err(e) => ToolExecResult {
            output: format!("Error: {e:#}"),
            is_error: true,
            may_have_mutated: false,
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

async fn tool_read(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let raw_path = args.get("path").and_then(|v| v.as_str());
    let symbol = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(sym_arr) = args.get("symbols").and_then(|v| v.as_array()) {
        let mut requested: Vec<&str> = Vec::new();
        for item in sym_arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !requested.contains(&s)
            {
                requested.push(s);
            }
        }
        if let Some(s) = symbol
            && !requested.contains(&s)
        {
            requested.insert(0, s);
        }
        if !requested.is_empty() {
            let mut parts = Vec::with_capacity(requested.len());
            for sym_query in requested {
                match tool_read_symbol(repo, index_cache, sym_query, raw_path).await {
                    Ok(out) => parts.push(out),
                    Err(e) => parts.push(format!("// Error for `{sym_query}`: {e:#}")),
                }
            }
            return Ok(parts.join("\n\n"));
        }
    }

    if let Some(sym_query) = symbol {
        return tool_read_symbol(repo, index_cache, sym_query, raw_path).await;
    }

    let raw = raw_path.ok_or_else(|| {
        anyhow::anyhow!("missing required parameter: `path` (or provide `symbol`)")
    })?;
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

    let content = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let explicit_offset = args.get("offset").is_some();
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).max(1))
        .unwrap_or(1);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).min(2000))
        .unwrap_or(800);

    let start_idx = offset.saturating_sub(1).min(lines.len());
    let end_idx = (start_idx + limit).min(lines.len());
    let mut out = String::new();
    for (idx, line) in lines[start_idx..end_idx].iter().enumerate() {
        use std::fmt::Write;
        let _ = writeln!(out, "{}: {}", start_idx + idx + 1, line);
    }
    if end_idx < lines.len() {
        use std::fmt::Write;
        let _ = writeln!(
            out,
            "... ({} more lines; pass offset={} to continue)",
            lines.len() - end_idx,
            end_idx + 1
        );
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
    let mut out = String::from(
        "\nFile symbols (pass `symbol: \"<name>\"` or `offset`/`limit` to jump directly):\n",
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
        let _ = writeln!(out, "  ... ({} more symbols)", file.symbols.len() - max_items);
    }
    Some(out)
}

async fn tool_read_symbol(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    symbol: &str,
    raw_path: Option<&str>,
) -> Result<String> {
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

        let mut tier0 = Vec::new();
        let mut tier1 = Vec::new();
        let dotted = symbol.replace("::", ".");
        let sym_lower = dotted.to_ascii_lowercase();

        for file in &index.files {
            if let Some(ref ff) = file_filter
                && file.path != *ff
                && !file.path.ends_with(ff)
            {
                continue;
            }
            for s in &file.symbols {
                if s.canonical_id() == symbol
                    || s.qualified_name == symbol
                    || s.qualified_name == dotted
                    || s.name == symbol
                {
                    tier0.push(s.clone());
                } else if s.qualified_name.to_ascii_lowercase() == sym_lower
                    || s.name.to_ascii_lowercase() == sym_lower
                {
                    tier1.push(s.clone());
                }
            }
        }

        let selected = if !tier0.is_empty() { tier0 } else { tier1 };
        if selected.is_empty() {
            let candidates = index.find_symbol(&dotted, None, Some(10));
            if !candidates.contains("No symbols found") {
                return Ok(format!(
                    "No exact symbol `{symbol}` found. Matching symbols (call `read_symbol(symbol=...)` with one of these):\n{candidates}"
                ));
            }
            let scope = file_filter
                .as_deref()
                .map(|f| format!(" in `{f}`"))
                .unwrap_or_default();
            anyhow::bail!("Symbol `{symbol}` not found{scope}. Try `grep` for text search.");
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
            return Ok(msg);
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

    Ok(sections.join("\n"))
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
        } else if prev.ends_with("*/") && (prev.starts_with("/**") || prev.starts_with("/*") || prev.starts_with('*')) {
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
                .ok_or_else(|| anyhow::anyhow!("edits[{idx}] missing required field: old_string"))?;
            let new_s = item
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("edits[{idx}] missing required field: new_string"))?;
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
            .ok_or_else(|| anyhow::anyhow!("missing required parameter: old_string (or provide `edits`)"))?;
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
        result.insert_str(0, &format!(
            "Warning: writing outside repository: {raw}\n",
        ));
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
        result.insert_str(0, &format!(
            "Warning: writing outside repository: {raw}\n",
        ));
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
    for entry in build_filtered_walker(&root, include_ignored).flatten() {
        if hits.len() >= limit {
            break;
        }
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
                let preview: String = line.chars().take(200).collect();
                hits.push(format!("{rel}:{}: {preview}", idx + 1));
                if hits.len() >= limit {
                    break;
                }
            }
        }
    }

    if hits.is_empty() {
        Ok("No matches found.".to_string())
    } else {
        let mut out = hits.join("\n");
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
    for entry in build_filtered_walker(&root, include_ignored).flatten() {
        if matches.len() >= collect_cap {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .unwrap_or(path);
        if matcher.is_match(rel) {
            let depth = rel.components().count();
            matches.push((depth, rel.to_string_lossy().to_string()));
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    matches.truncate(limit);
    let out_paths: Vec<String> = matches.into_iter().map(|(_, p)| p).collect();
    if out_paths.is_empty() {
        Ok("No files matched.".to_string())
    } else {
        Ok(out_paths.join("\n"))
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
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n... (truncated)")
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
