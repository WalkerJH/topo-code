use super::path::{reject_agent_hidden, repo_relative_path, resolve_path};
use super::suggest::{PathMissCaller, path_miss_message};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use analysis_cache::lsp::{LspDiagnostic, LspManager};

const READ_DEFAULT_LIMIT: usize = 2000;
const READ_MAX_LIMIT: usize = 2000;
const READ_TINY_TAIL_LINES: usize = 100;
const READ_MAX_BYTES: usize = 64 * 1024;
const READ_MAX_LINE_CHARS: usize = 2000;

/// File reader with `path`, `offset`, and `limit`.
pub(super) async fn tool_read(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    lsp: Option<&Arc<LspManager>>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(path_str) = raw_path else {
        anyhow::bail!("{}", missing_path_error(args));
    };

    let resolved = resolve_path(repo, path_str)?;
    reject_agent_hidden(repo, &resolved)?;
    if !resolved.exists() {
        return Ok((
            path_miss_message(repo, index_cache, path_str, PathMissCaller::Read),
            Vec::new(),
        ));
    }
    read_path_target(repo, index_cache, lsp, &resolved, path_str, args).await
}

/// Render a file's indexed top-level definitions as a jump-outline (used when a whole-file
/// read is truncated).
fn file_symbol_outline(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    rel_path: &str,
) -> Option<String> {
    let mut cache = index_cache.lock().ok()?;
    let index = cache.get_or_refresh(repo).ok()?;
    let file = index.files.iter().find(|f| f.path == rel_path)?;
    if file.symbols.is_empty() {
        return None;
    }

    let rel_path_json =
        serde_json::to_string(rel_path).unwrap_or_else(|_| format!("\"{rel_path}\""));
    let mut out = format!(
        "\nFile definitions (call `read` with `{{\"path\":{rel_path_json},\"offset\":<line>}}` to jump to a definition):\n"
    );
    let max_items = 40;
    for sym in file.symbols.iter().take(max_items) {
        let kind = sym.subkind.as_deref().unwrap_or_else(|| match sym.kind {
            change_model::NodeKind::Function => "fn",
            change_model::NodeKind::Type => "type",
            change_model::NodeKind::Module => "mod",
            change_model::NodeKind::Variable => "var",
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

/// Read a whole file (with optional 1-based `offset`/`limit`), appending a file-symbol
/// outline when truncated and a continuation `offset` hint last.
async fn read_path_target(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    lsp: Option<&Arc<LspManager>>,
    path: &Path,
    raw_display: &str,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let rel = repo_relative_path(repo, path);
    let display = if rel.is_empty() { "." } else { rel.as_str() };

    if path.is_dir() {
        anyhow::bail!(
            "`read` only reads files; `{display}` is a directory. Use `list` to list its entries."
        );
    }

    let bytes = tokio::fs::read(path)
        .await
        .with_context(|| format!("failed to read `{display}`"))?;
    let file_bytes = bytes.len() as u64;
    let content = match std::str::from_utf8(&bytes) {
        Ok(text) if !text.contains('\0') => text,
        _ => {
            return Ok((
                format!(
                    "File `{display}` is binary or not valid UTF-8 ({file_bytes} bytes); `read` only displays text files. Use `shell` if you need to inspect it."
                ),
                Vec::new(),
            ));
        }
    };
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Ok((format!("File `{display}` is empty (0 bytes)."), Vec::new()));
    }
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
    if start_idx >= lines.len() {
        return Ok((
            format!(
                "Offset {offset} is past end of file `{display}` ({} lines; last line is {}). Use `offset` 1-{} or omit it to start from line 1.",
                lines.len(),
                lines.len(),
                lines.len()
            ),
            Vec::new(),
        ));
    }
    let mut target_end_idx = (start_idx + limit).min(lines.len());
    if !explicit_limit
        && target_end_idx < lines.len()
        && lines.len() - target_end_idx <= READ_TINY_TAIL_LINES
    {
        target_end_idx = lines.len();
    }

    let error_diagnostics: Vec<LspDiagnostic> = lsp
        .map(|manager| manager.error_diagnostics_for_file(repo, &rel))
        .unwrap_or_default();
    let mut diagnostics_by_line: BTreeMap<usize, Vec<&LspDiagnostic>> = BTreeMap::new();
    for diag in &error_diagnostics {
        let line = diag.range.start_line as usize + 1;
        diagnostics_by_line.entry(line).or_default().push(diag);
    }

    let mut body_out = String::new();
    let mut actual_end_idx = start_idx;
    let mut hit_byte_cap = false;
    for (idx, line) in lines[start_idx..target_end_idx].iter().enumerate() {
        let line_no = start_idx + idx + 1;
        let mut formatted = String::new();
        if line.chars().count() > READ_MAX_LINE_CHARS {
            let truncated: String = line.chars().take(READ_MAX_LINE_CHARS).collect();
            let _ = write!(formatted, "{line_no}: {truncated}... [line truncated]");
        } else {
            let _ = write!(formatted, "{line_no}: {line}");
        }
        if let Some(diags) = diagnostics_by_line.get(&line_no) {
            for diag in diags {
                let _ = write!(formatted, "  ^ error: {}", terse_diagnostic(&diag.message));
            }
        }
        formatted.push('\n');
        if idx > 0 && body_out.len() + formatted.len() > READ_MAX_BYTES {
            hit_byte_cap = true;
            break;
        }
        body_out.push_str(&formatted);
        actual_end_idx = start_idx + idx + 1;
    }

    let huge_file = file_bytes > code_analysis::MAX_INDEX_FILE_BYTES;
    let mut out = body_out;
    if huge_file && !explicit_offset && !explicit_limit {
        let raw_display_json =
            serde_json::to_string(raw_display).unwrap_or_else(|_| format!("\"{raw_display}\""));
        let _ = writeln!(
            out,
            "// Note: `{raw_display}` is {file_bytes} bytes (above the {} byte index limit); showing lines {}-{}. Use `grep` or call `read` with `{{\"path\":{raw_display_json},\"offset\":<line>,\"limit\":<lines>}}` to target a region.",
            code_analysis::MAX_INDEX_FILE_BYTES,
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
        out.push_str(&read_continuation_footer(
            raw_display,
            remaining,
            actual_end_idx + 1,
            explicit_limit.then_some(limit),
            hit_byte_cap,
        ));
    }

    if !error_diagnostics.is_empty() {
        let visible_start = start_idx + 1;
        let visible_end = actual_end_idx;
        let outside: Vec<&LspDiagnostic> = error_diagnostics
            .iter()
            .filter(|diag| {
                let line = diag.range.start_line as usize + 1;
                line < visible_start || line > visible_end
            })
            .collect();
        if !outside.is_empty() {
            let lines: BTreeSet<usize> = outside
                .iter()
                .map(|diag| diag.range.start_line as usize + 1)
                .collect();
            let line_list = lines
                .iter()
                .map(|line| format!("L{line}"))
                .collect::<Vec<_>>()
                .join(", ");
            let noun = if outside.len() == 1 { "error" } else { "errors" };
            let _ = writeln!(
                out,
                "[{} more {noun} in file: {line_list}]",
                outside.len()
            );
        }
    }
    Ok((out, Vec::new()))
}

fn terse_diagnostic(message: &str) -> String {
    const MAX_CHARS: usize = 180;
    let mut compact = String::new();
    for (idx, part) in message.split_whitespace().enumerate() {
        if idx > 0 {
            compact.push(' ');
        }
        compact.push_str(part);
    }
    if compact.chars().count() > MAX_CHARS {
        let mut truncated: String = compact.chars().take(MAX_CHARS.saturating_sub(3)).collect();
        truncated.push_str("...");
        truncated
    } else {
        compact
    }
}

/// Build a continuation footer that re-states the address so agents can paginate cleanly.
fn read_continuation_footer(
    display_path: &str,
    remaining: usize,
    next_offset: usize,
    explicit_limit: Option<usize>,
    hit_byte_cap: bool,
) -> String {
    let shown_path = serde_json::to_string(display_path)
        .unwrap_or_else(|_| format!("\"{}\"", display_path.replace('"', "\\\"")));
    let cap = if hit_byte_cap {
        "output reached 64 KB cap; "
    } else {
        ""
    };
    let limit_part = explicit_limit
        .map(|limit| format!(",\"limit\":{limit}"))
        .unwrap_or_default();
    format!(
        "... ({cap}{remaining} more lines; continue with `read` using `{{\"path\":{shown_path},\"offset\":{next_offset}{limit_part}}}`)\n"
    )
}

fn missing_path_error(args: &Value) -> String {
    let mut preserved = serde_json::Map::new();
    if let Some(obj) = args.as_object() {
        for (key, value) in obj {
            if key == "path" || value.is_null() {
                continue;
            }
            preserved.insert(key.clone(), value.clone());
        }
    }

    let mut msg = String::from(
        "missing required parameter: `read` requires `path` (pass a JSON object such as `{\"path\":\"src/lib.rs\"}` or `{\"path\":\"src/lib.rs\",\"offset\":40,\"limit\":40}`).",
    );
    if !preserved.is_empty() {
        let mut example = serde_json::Map::new();
        example.insert(
            "path".to_string(),
            Value::String("<repo-relative file path>".to_string()),
        );
        for (key, value) in &preserved {
            example.insert(key.clone(), value.clone());
        }
        let example_json = serde_json::to_string(&Value::Object(example))
            .unwrap_or_else(|_| "{\"path\":\"<file>\"}".to_string());
        msg.push_str(&format!(" Re-issue `read` with `{example_json}`."));
    }
    msg
}
