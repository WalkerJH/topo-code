use super::super::path::{reject_agent_hidden, resolve_path};
use super::sections::{
    ReadSection, SectionSelection, format_imports_line, format_reference_summary,
    parse_neighborhood, write_symbol_section,
};
use super::suggest::{ambiguity_message, symbol_miss_message};
use anyhow::{Context, Result};
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

/// Resolve a symbol address (name / qualified / canonical / `path::symbol` /
/// `path:symbol`) and render its requested sections.
pub(super) async fn read_symbol_bytes(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    symbol: &str,
    scope_path: Option<&str>,
    selection: SectionSelection,
    ordered_sections: &[ReadSection],
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<(String, Vec<String>)> {
    if let Some(scope) = scope_path {
        let resolved = resolve_path(repo, scope)?;
        reject_agent_hidden(repo, &resolved)?;
    }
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
        for sym in &selected {
            let raw = index
                .symbol_neighborhood_with_file(&sym.canonical_id(), "both", Some(&sym.file))
                .unwrap_or_default();
            neighborhoods.insert(sym.canonical_id(), parse_neighborhood(&raw));
        }

        let mut imports_by_file: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        if selection.imports {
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
        // unaffected. When `body` is not included, nothing is sliced and they are a silent no-op.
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
                    write_symbol_section(&mut sec, sym, neighborhood, *section);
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
        if let Some(summary) = format_reference_summary(neighborhood, &selection) {
            sec.push_str(&summary);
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
        canonical_candidates.iter().any(|c| s.canonical_id() == *c)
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
            } else if s.qualified_name == query || s.qualified_name == dotted || s.name == query {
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
