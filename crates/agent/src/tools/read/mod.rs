use super::path::{reject_agent_hidden, repo_relative_path, resolve_path};
use anyhow::{Context, Result};
use serde_json::Value;
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;
use code_analysis::FileClassifier;

mod suggest;

use suggest::path_miss_message;

const READ_DEFAULT_LIMIT: usize = 2000;
const READ_MAX_LIMIT: usize = 2000;
const READ_TINY_TAIL_LINES: usize = 100;
const READ_MAX_BYTES: usize = 64 * 1024;
const READ_MAX_LINE_CHARS: usize = 2000;

/// File/directory reader: `path` (optionally `:line` / `:start-end`),
/// `offset`, and `limit`.
pub(super) async fn tool_read(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).max(1));
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);

    let Some(path_str) = raw_path else {
        anyhow::bail!("{}", missing_path_error(args));
    };

    // `path:line` or `path:start-end` — coordinate address.
    if let Some((file_part, range_part)) = split_file_range(path_str) {
        let range_resolved = resolve_path(repo, file_part)?;
        reject_agent_hidden(repo, &range_resolved)?;
        if !range_resolved.exists() {
            return Ok((path_miss_message(repo, index_cache, file_part), Vec::new()));
        }
        let (start, end) = parse_range(range_part, offset, limit)?;
        return read_file_lines(repo, file_part, &range_resolved, start, end)
            .map(|out| (out, Vec::new()));
    }

    // Whole file / directory.
    let resolved = resolve_path(repo, path_str)?;
    reject_agent_hidden(repo, &resolved)?;
    if !resolved.exists() {
        return Ok((path_miss_message(repo, index_cache, path_str), Vec::new()));
    }
    read_path_target(repo, index_cache, &resolved, path_str, args).await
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
    explicit_offset: Option<usize>,
    explicit_limit: Option<usize>,
) -> Result<(usize, usize)> {
    let (range_start, range_end) = if let Some((a_str, b_str)) = range_str.split_once('-') {
        let (Ok(a), Ok(b)) = (a_str.trim().parse::<usize>(), b_str.trim().parse::<usize>()) else {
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

/// Read an explicit `start..=end` line range from a file with line numbers.
fn read_file_lines(
    repo: &Path,
    display_path: &str,
    path: &Path,
    start: usize,
    end: usize,
) -> Result<String> {
    reject_agent_hidden(repo, path)?;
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
    let end = end.max(start).min(total);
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
    Ok(out)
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

    let mut out = format!(
        "\nFile definitions (use `read(path=\"{rel_path}\", offset=<line>)` to jump to a definition):\n"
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

/// Read a whole file (with optional 1-based `offset`/`limit`) or a directory listing,
/// appending a file-symbol outline when truncated and a continuation `offset` hint last.
async fn read_path_target(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    path: &Path,
    raw_display: &str,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    if path.is_dir() {
        reject_agent_hidden(repo, path)?;
        let classifier = FileClassifier::new(repo);
        let mut entries = Vec::new();
        let mut rd = tokio::fs::read_dir(path)
            .await
            .with_context(|| format!("failed to read directory {}", path.display()))?;
        while let Some(entry) = rd.next_entry().await? {
            let rel = repo_relative_path(repo, &entry.path());
            if classifier.is_agent_hidden(&rel) {
                continue;
            }
            let mut name = entry.file_name().to_string_lossy().to_string();
            if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                name.push('/');
            }
            entries.push(name);
        }
        entries.sort();
        return Ok((entries.join("\n"), Vec::new()));
    }

    reject_agent_hidden(repo, path)?;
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

    let huge_file = file_bytes > code_analysis::MAX_INDEX_FILE_BYTES;
    let mut out = body_out;
    if huge_file && !explicit_offset && !explicit_limit {
        let _ = writeln!(
            out,
            "// Note: `{raw_display}` is {file_bytes} bytes (above the {} byte index limit); showing lines {}-{}. Use `grep` or `read(path=\"{raw_display}:start-end\")` to target a region.",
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
            hit_byte_cap,
        ));
    }
    Ok((out, Vec::new()))
}

/// Build a continuation footer that re-states the address so agents can paginate cleanly.
fn read_continuation_footer(
    display_path: &str,
    remaining: usize,
    next_offset: usize,
    hit_byte_cap: bool,
) -> String {
    let shown_path = serde_json::to_string(display_path)
        .unwrap_or_else(|_| format!("\"{}\"", display_path.replace('"', "\\\"")));
    let cap = if hit_byte_cap {
        "output reached 64 KB cap; "
    } else {
        ""
    };
    format!(
        "... ({cap}{remaining} more lines; pass offset={next_offset} to continue with `read(path={shown_path}, offset={next_offset})`)\n"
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
        "missing required parameter: `read` requires `path` (e.g. `read(path=\"src/lib.rs\")` or `read(path=\"src/lib.rs:40-80\")`).",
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
        msg.push_str(&format!(
            " Re-issue with `path`, e.g. `read({example_json})`."
        ));
    }
    msg
}
