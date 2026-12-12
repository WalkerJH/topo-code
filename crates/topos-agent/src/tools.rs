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
                "name": "read",
                "description": "Read a file or directory listing. File lines are 1-based prefixed with `<line>: `. Use offset and limit for large files.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Relative path from repo root (or absolute path inside repo)" },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line number" },
                        "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of lines to return (default 400)" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit",
                "description": "Edit a file by replacing exact text (`old_string` -> `new_string`). By default `old_string` must match uniquely unless `replace_all` is true.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "old_string", "new_string"],
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean", "default": false }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write",
                "description": "Create or overwrite a file with the given content, creating parent directories if needed.",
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
                "description": "Search file contents using regex or literal text matching, respecting .gitignore.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Optional directory or file to search" },
                        "include": { "type": "string", "description": "Optional glob filter (e.g. '*.rs', '*.ts')" },
                        "case_sensitive": { "type": "boolean", "default": true },
                        "literal": { "type": "boolean", "default": false },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find file paths matching a glob pattern (e.g. 'crates/**/*.rs'), respecting .gitignore.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Optional subdirectory" },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Execute a bash command in the repository.",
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
                "name": "symbol_neighborhood",
                "description": "Returns import-scoped callers, type references, and outgoing callees for a symbol in one call, filtering out unrelated same-named symbols and comments. Best before changing a shared or public API.",
                "parameters": {
                    "type": "object",
                    "required": ["symbol"],
                    "properties": {
                        "symbol": { "type": "string", "description": "Canonical id (sym:...), qualified_name, or symbol name" },
                        "file": { "type": "string", "description": "Optional file path (or suffix) to disambiguate common symbol names" },
                        "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "both" }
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
        }
    ])
}

pub async fn execute_tool(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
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
        "read" => wrap(tool_read(repo, &args).await, false),
        "edit" => wrap(tool_edit(repo, &args).await, true),
        "write" => wrap(tool_write(repo, &args).await, true),
        "grep" => wrap(tool_grep(repo, &args), false),
        "glob" => wrap(tool_glob(repo, &args), false),
        "shell" => wrap(tool_shell(repo, &args).await, true),
        "symbol_neighborhood" => wrap(tool_symbol_neighborhood(repo, index_cache, &args), false),
        "repo_outline" => wrap(tool_repo_outline(repo, index_cache, &args), false),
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

fn resolve_repo_path(repo: &Path, raw: &str) -> Result<PathBuf> {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        repo_canon.join(raw)
    };
    let normalized = lexical_normalize(&candidate);
    if !normalized.starts_with(&repo_canon) {
        anyhow::bail!("path escapes repository root: {raw}");
    }
    Ok(normalized)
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

async fn tool_read(repo: &Path, args: &Value) -> Result<String> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;
    let path = resolve_repo_path(repo, raw)?;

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
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).max(1))
        .unwrap_or(1);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).min(2000))
        .unwrap_or(400);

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
    }
    Ok(out)
}

async fn tool_edit(repo: &Path, args: &Value) -> Result<String> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;
    let old_string = args
        .get("old_string")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: old_string"))?;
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

    let path = resolve_repo_path(repo, raw)?;
    let content = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;

    let matches = content.matches(old_string).count();
    if matches == 0 {
        anyhow::bail!("old_string not found in {raw}");
    }
    if matches > 1 && !replace_all {
        anyhow::bail!(
            "old_string matched {matches} times in {raw}; provide more context or set replace_all=true"
        );
    }

    let updated = if replace_all {
        content.replace(old_string, new_string)
    } else {
        content.replacen(old_string, new_string, 1)
    };

    tokio::fs::write(&path, updated)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    Ok(format!(
        "Edited {raw} ({} replacement{}).",
        if replace_all { matches } else { 1 },
        if replace_all && matches > 1 { "s" } else { "" }
    ))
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

    let path = resolve_repo_path(repo, raw)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, content)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(format!("Wrote {} bytes to {raw}.", content.len()))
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
        Some(p) => resolve_repo_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());

    let mut hits = Vec::new();
    for entry in WalkBuilder::new(&root).hidden(false).build().flatten() {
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
        Ok(hits.join("\n"))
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
    let matcher = Glob::new(pattern)
        .context("invalid glob pattern")?
        .compile_matcher();

    let root = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => resolve_repo_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());

    let mut matches = Vec::new();
    for entry in WalkBuilder::new(&root).hidden(false).build().flatten() {
        if matches.len() >= limit {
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
            matches.push(rel.to_string_lossy().to_string());
        }
    }

    matches.sort();
    if matches.is_empty() {
        Ok("No files matched.".to_string())
    } else {
        Ok(matches.join("\n"))
    }
}

async fn tool_shell(repo: &Path, args: &Value) -> Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: command"))?;
    let workdir = match args.get("workdir").and_then(|v| v.as_str()) {
        Some(w) => resolve_repo_path(repo, w)?,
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

fn truncate_output(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n... (truncated)")
}

fn tool_symbol_neighborhood(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let symbol = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: symbol"))?;
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("both");
    let file = args.get("file").and_then(|v| v.as_str());

    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    index.symbol_neighborhood_with_file(symbol, direction, file)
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
