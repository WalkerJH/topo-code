use crate::output_store::OutputStore;
use anyhow::Result;
use serde_json::Value;
use std::fmt::Write;

const SEARCH_OUTPUT_MAX_TOTAL_BYTES: usize = 12_288;

pub(super) fn slice_head_lines(s: &str, max_bytes: usize) -> &str {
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

pub(super) fn slice_tail_lines(s: &str, max_bytes: usize) -> &str {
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

pub(super) fn truncate_output(s: &str, max_chars: usize) -> String {
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n\n[truncated: showing first {max_chars} of {total_chars} chars]")
}

const SEARCH_SNIPPET_CONTEXT_LINES: usize = 6;
const SEARCH_SNIPPET_MAX_BYTES: usize = 1_200;

pub(super) fn tool_search_output(
    output_store: Option<&OutputStore>,
    args: &Value,
) -> Result<String> {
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

    for q in &queries {
        let hits = store.search(q, source_filter, limit)?;
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "## Query: \"{q}\"");

        let mut query_hits = 0usize;
        for hit in hits {
            if !seen.insert((hit.source_id.clone(), hit.chunk_index)) {
                continue;
            }
            query_hits += 1;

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

    Ok(out)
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
