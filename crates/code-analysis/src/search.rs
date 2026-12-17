use crate::explore::{kind_label, vis_label};
use crate::index::{IndexedFile, RepoIndex};
use crate::lang::{
    ExtractedCall, ExtractedSymbol, ExtractedTypeRef, call_matches_symbol,
    type_ref_matches_symbol,
};
use code_model::{NodeKind, Visibility};
use std::collections::HashSet;
use std::fmt::Write as _;

/// One line-level search hit as read from disk by the caller. Byte offsets are relative to the
/// file contents and cover the entire line (including its newline when present), matching
/// tree-sitter's byte offsets.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    pub line_byte_start: usize,
    pub line_byte_end: usize,
    pub line_text: String,
    /// File-relative `[start_byte, end_byte)` byte spans of regex matches on this hit.
    /// Empty falls back to line-level enrichment and prefix previewing.
    pub match_ranges: Vec<(usize, usize)>,
}

/// Owned snapshot of the symbol metadata needed to render a search report after the index lock
/// has been released.
#[derive(Debug, Clone)]
pub struct SearchSymbol {
    pub id: String,
    pub file: String,
    pub kind: NodeKind,
    pub subkind: Option<String>,
    pub qualified_name: String,
    pub visibility: Visibility,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
}

impl SearchSymbol {
    fn from_extracted(sym: &ExtractedSymbol) -> Self {
        let signature = sym
            .signature_text
            .trim()
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        Self {
            id: sym.canonical_id(),
            file: sym.file.clone(),
            kind: sym.kind,
            subkind: sym.subkind.clone(),
            qualified_name: sym.qualified_name.clone(),
            visibility: sym.visibility,
            start_line: sym.span.start_line,
            end_line: sym.span.end_line,
            signature,
        }
    }
}

/// Optional symbol information attached to one search hit when the index can resolve it.
/// Hits without enrichment are rendered as plain `path:line: text` grep lines.
#[derive(Debug, Clone)]
pub enum SearchEnrichment {
    Def {
        symbol: SearchSymbol,
    },
    Ref {
        target: SearchSymbol,
        enclosing: Option<SearchSymbol>,
    },
}

#[derive(Debug, Clone)]
pub struct AnnotatedSearchHit {
    pub hit: SearchHit,
    pub enrichment: Option<SearchEnrichment>,
}

/// Search hits with optional symbol enrichment. Implements [`SearchReport::render`].
#[derive(Debug, Clone, Default)]
pub struct SearchReport {
    pub hits: Vec<AnnotatedSearchHit>,
}

impl RepoIndex {
    /// Enriches search hits against this index when a hit line starts a definition or contains a
    /// resolved reference. Other hits are left unenriched.
    pub fn annotate_search_hits(&self, hits: &[SearchHit]) -> SearchReport {
        self.annotate_with_stale(hits, &HashSet::new())
    }

    /// Same as [`Self::annotate_search_hits`], but leaves the given repo-relative paths
    /// unenriched. Used when a hit file is known stale but refreshing it would exceed the
    /// per-search parse budget.
    pub fn annotate_search_hits_with_stale(
        &self,
        hits: &[SearchHit],
        stale_paths: &HashSet<String>,
    ) -> SearchReport {
        let stale: HashSet<&str> = stale_paths.iter().map(String::as_str).collect();
        self.annotate_with_stale(hits, &stale)
    }

    fn annotate_with_stale(&self, hits: &[SearchHit], stale: &HashSet<&str>) -> SearchReport {
        let mut annotations = Vec::with_capacity(hits.len());
        for hit in hits {
            let enrichment = if stale.contains(hit.path.as_str()) {
                None
            } else {
                self.enrich_search_hit(hit)
            };
            annotations.push(AnnotatedSearchHit {
                hit: hit.clone(),
                enrichment,
            });
        }
        SearchReport { hits: annotations }
    }

    fn indexed_file_by_path(&self, path: &str) -> Option<&IndexedFile> {
        self.files
            .binary_search_by(|file| file.path.as_str().cmp(path))
            .ok()
            .and_then(|idx| self.files.get(idx))
    }

    fn enrich_search_hit(&self, hit: &SearchHit) -> Option<SearchEnrichment> {
        let file = self.indexed_file_by_path(&hit.path)?;

        if let Some(sym) = file.symbols.iter().find(|sym| {
            sym.span.start_byte >= hit.line_byte_start
                && sym.span.start_byte < hit.line_byte_end
                && matches_any_range(hit, declaration_header_span(sym, hit))
        }) {
            return Some(SearchEnrichment::Def {
                symbol: SearchSymbol::from_extracted(sym),
            });
        }

        let mut best: Option<(usize, SearchSymbol, Option<SearchSymbol>)> = None;
        for call in &file.calls {
            if call.byte_offset < hit.line_byte_start || call.byte_offset >= hit.line_byte_end {
                continue;
            }
            let call_span = (call.byte_offset, call.byte_offset + call.callee.len());
            if !matches_any_range(hit, call_span) {
                continue;
            }
            let Some(target) = self.resolve_call(file, call) else {
                continue;
            };
            if best.as_ref().is_none_or(|(offset, _, _)| call.byte_offset < *offset) {
                let enclosing = local_enclosing_symbol(&file.symbols, call.byte_offset)
                    .map(SearchSymbol::from_extracted);
                best = Some((call.byte_offset, target, enclosing));
            }
        }
        for tref in &file.type_refs {
            if tref.byte_offset < hit.line_byte_start || tref.byte_offset >= hit.line_byte_end {
                continue;
            }
            let tref_span = (tref.byte_offset, tref.byte_offset + tref.type_name.len());
            if !matches_any_range(hit, tref_span) {
                continue;
            }
            let Some(target) = self.resolve_type_ref(file, tref) else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(offset, _, _)| tref.byte_offset < *offset)
            {
                let enclosing = local_enclosing_symbol(&file.symbols, tref.byte_offset)
                    .map(SearchSymbol::from_extracted);
                best = Some((tref.byte_offset, target, enclosing));
            }
        }

        best.map(|(_, target, enclosing)| SearchEnrichment::Ref { target, enclosing })
    }

    fn resolve_call(&self, file: &IndexedFile, call: &ExtractedCall) -> Option<SearchSymbol> {
        let candidates = self.lookup().symbols_named(&call.callee);
        if candidates.is_empty() {
            return None;
        }
        let unique_name = candidates.len() == 1;
        let imports: Vec<&str> = file.imports.iter().map(|imp| imp.source.as_str()).collect();
        let enclosing_owner = local_enclosing_symbol(&file.symbols, call.byte_offset)
            .and_then(|sym| sym.owner_name.as_deref());

        for &(file_idx, sym_idx) in candidates {
            let Some(target_file) = self.files.get(file_idx) else {
                continue;
            };
            if !file.lang.is_compatible_with(target_file.lang) {
                continue;
            }
            let Some(sym) = target_file.symbols.get(sym_idx) else {
                continue;
            };
            if call_matches_symbol(
                &file.path,
                &target_file.path,
                &sym.name,
                sym.owner_name.as_deref(),
                enclosing_owner,
                call,
                &imports,
                &self.package_roots,
                file.lang,
                unique_name,
            ) {
                return Some(SearchSymbol::from_extracted(sym));
            }
        }
        None
    }

    fn resolve_type_ref(
        &self,
        file: &IndexedFile,
        tref: &ExtractedTypeRef,
    ) -> Option<SearchSymbol> {
        let candidates = self.lookup().symbols_named(&tref.type_name);
        if candidates.is_empty() {
            return None;
        }
        let imports: Vec<&str> = file.imports.iter().map(|imp| imp.source.as_str()).collect();

        for &(file_idx, sym_idx) in candidates {
            let Some(target_file) = self.files.get(file_idx) else {
                continue;
            };
            if !file.lang.is_compatible_with(target_file.lang) {
                continue;
            }
            let Some(sym) = target_file.symbols.get(sym_idx) else {
                continue;
            };
            if type_ref_matches_symbol(
                &file.path,
                &target_file.path,
                &sym.name,
                &imports,
                &self.package_roots,
                file.lang,
            ) {
                return Some(SearchSymbol::from_extracted(sym));
            }
        }
        None
    }
}

fn local_enclosing_symbol<'a>(
    symbols: &'a [ExtractedSymbol],
    byte_offset: usize,
) -> Option<&'a ExtractedSymbol> {
    // `symbols` is sorted by `(span.start_byte, Reverse(span.end_byte))`.
    let cutoff = symbols.partition_point(|sym| sym.span.start_byte <= byte_offset);
    symbols[..cutoff]
        .iter()
        .filter(|sym| byte_offset < sym.span.end_byte)
        .min_by_key(|sym| sym.span.end_byte - sym.span.start_byte)
}

impl SearchReport {
    /// Builds a report with no symbol enrichment, used when the index cannot be consulted.
    pub fn unannotated(hits: &[SearchHit]) -> Self {
        SearchReport {
            hits: hits
                .iter()
                .cloned()
                .map(|hit| AnnotatedSearchHit {
                    hit,
                    enrichment: None,
                })
                .collect(),
        }
    }

    /// Renders one uniform `path:line: text` line per hit. Enriched hits carry a compact inline
    /// annotation; unenriched hits are left as plain grep lines.
    pub fn render(&self, pattern: &str) -> String {
        if self.hits.is_empty() {
            return String::new();
        }

        let total = self.hits.len();
        let files: HashSet<&str> = self.hits.iter().map(|h| h.hit.path.as_str()).collect();
        let mut defs = 0usize;
        let mut refs = 0usize;
        let mut ref_targets: HashSet<&str> = HashSet::new();
        for annotated in &self.hits {
            match &annotated.enrichment {
                Some(SearchEnrichment::Def { .. }) => defs += 1,
                Some(SearchEnrichment::Ref { target, .. }) => {
                    refs += 1;
                    ref_targets.insert(target.id.as_str());
                }
                None => {}
            }
        }

        let mut parts = Vec::new();
        if defs > 0 {
            parts.push(format!("{defs} {}", if defs == 1 { "def" } else { "defs" }));
        }
        if refs > 0 {
            parts.push(format!(
                "{refs} {} → {} {}",
                if refs == 1 { "ref" } else { "refs" },
                ref_targets.len(),
                if ref_targets.len() == 1 { "symbol" } else { "symbols" }
            ));
        }

        let mut header = format!(
            "grep \"{pattern}\" — {total} {} in {} {}",
            if total == 1 { "match" } else { "matches" },
            files.len(),
            if files.len() == 1 { "file" } else { "files" },
        );
        if !parts.is_empty() {
            let _ = write!(header, " ({})", parts.join(", "));
        }

        let mut lines: Vec<String> = Vec::with_capacity(self.hits.len());
        for annotated in &self.hits {
            let hit = &annotated.hit;
            let mut line = format!("{}:{}: {}", hit.path, hit.line, preview(hit));
            match &annotated.enrichment {
                Some(SearchEnrichment::Def { symbol }) => {
                    let _ = write!(
                        line,
                        "  [def {} {} · {}-{} · {} · id={}]",
                        kind_label(symbol.kind, symbol.subkind.as_deref()),
                        symbol.qualified_name,
                        symbol.start_line,
                        symbol.end_line,
                        vis_label(symbol.visibility),
                        symbol.id
                    );
                }
                Some(SearchEnrichment::Ref { target, enclosing }) => {
                    let _ = write!(
                        line,
                        "  [ref → {} {} ({})",
                        kind_label(target.kind, target.subkind.as_deref()),
                        target.qualified_name,
                        target.file
                    );
                    if let Some(enclosing) = enclosing {
                        let _ = write!(
                            line,
                            " · in {} {}",
                            kind_label(enclosing.kind, enclosing.subkind.as_deref()),
                            enclosing.qualified_name
                        );
                    }
                    line.push(']');
                }
                None => {}
            }
            lines.push(line);
        }

        format!("{header}\n\n{}", lines.join("\n"))
    }
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn matches_any_range(hit: &SearchHit, span: (usize, usize)) -> bool {
    if hit.match_ranges.is_empty() {
        return true;
    }
    hit.match_ranges.iter().any(|&range| spans_overlap(range, span))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn skip_rust_pub_restriction(slice: &str) -> usize {
    let trimmed = slice.trim_start();
    let ws = slice.len() - trimmed.len();
    let Some(rest) = trimmed.strip_prefix("pub(") else {
        return 0;
    };
    let mut depth = 1usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return ws + "pub(".len() + idx + 1;
                }
            }
            _ => {}
        }
    }
    0
}

fn find_ident_in_slice(haystack: &str, ident: &str) -> Option<usize> {
    if ident.is_empty() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = haystack[from..].find(ident) {
        let start = from + rel;
        let end = start + ident.len();
        let before_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if before_ok && after_ok {
            return Some(start);
        }
        from = start + 1;
        while from < haystack.len() && !haystack.is_char_boundary(from) {
            from += 1;
        }
    }
    None
}

fn declaration_header_span(sym: &ExtractedSymbol, hit: &SearchHit) -> (usize, usize) {
    let decl_start = sym.span.start_byte.max(hit.line_byte_start);
    let fallback_end = sym
        .body_span
        .as_ref()
        .map(|b| b.start_byte)
        .filter(|&end| end > decl_start)
        .unwrap_or(hit.line_byte_end)
        .min(hit.line_byte_end);

    if sym.name.is_empty() {
        return (decl_start, fallback_end);
    }

    let rel_start = decl_start
        .saturating_sub(hit.line_byte_start)
        .min(hit.line_text.len());
    let rel_limit = fallback_end
        .saturating_sub(hit.line_byte_start)
        .min(hit.line_text.len());
    if rel_start >= rel_limit {
        return (decl_start, fallback_end);
    }
    let slice = &hit.line_text[rel_start..rel_limit];
    let search_offset = skip_rust_pub_restriction(slice).min(slice.len());
    if let Some(pos) = find_ident_in_slice(&slice[search_offset..], &sym.name) {
        let name_end = hit.line_byte_start + rel_start + search_offset + pos + sym.name.len();
        return (decl_start, name_end.min(fallback_end));
    }

    (decl_start, fallback_end)
}

fn preview(hit: &SearchHit) -> String {
    const MAX_PREVIEW_CHARS: usize = 200;
    const ELLIPSIS: &str = "...";

    let total_chars = hit.line_text.chars().count();
    if total_chars <= MAX_PREVIEW_CHARS {
        return hit.line_text.clone();
    }

    let chars: Vec<(usize, char)> = hit.line_text.char_indices().collect();
    let match_char_range = hit.match_ranges.first().map(|&(m_start, m_end)| {
        let rel_start = m_start
            .saturating_sub(hit.line_byte_start)
            .min(hit.line_text.len());
        let rel_end = m_end
            .saturating_sub(hit.line_byte_start)
            .min(hit.line_text.len());
        let c_start = chars.partition_point(|&(b, _)| b < rel_start);
        let c_end = chars.partition_point(|&(b, _)| b < rel_end).max(c_start);
        (c_start, c_end)
    });

    if let Some((m_start, m_end)) = match_char_range
        && m_start > 0
        && (m_end > MAX_PREVIEW_CHARS - ELLIPSIS.len()
            || m_start >= MAX_PREVIEW_CHARS - 20)
    {
        let mut start = m_start.saturating_sub(60);
        if start <= ELLIPSIS.len() {
            start = 0;
        }
        let max_tail_start = total_chars.saturating_sub(MAX_PREVIEW_CHARS - ELLIPSIS.len());
        if start > max_tail_start {
            start = max_tail_start;
        }
        let has_prefix = start > 0;
        let prefix_len = if has_prefix { ELLIPSIS.len() } else { 0 };
        let end_without_suffix = (start + MAX_PREVIEW_CHARS - prefix_len).min(total_chars);
        let has_suffix = end_without_suffix < total_chars;
        let end = if has_suffix {
            (start + MAX_PREVIEW_CHARS - prefix_len - ELLIPSIS.len()).min(total_chars)
        } else {
            end_without_suffix
        };
        let end = end.max(start);

        let mut out = String::new();
        if has_prefix {
            out.push_str(ELLIPSIS);
        }
        for &(_, ch) in &chars[start..end] {
            out.push(ch);
        }
        if has_suffix {
            out.push_str(ELLIPSIS);
        }
        return out;
    }

    let mut out: String = chars
        .iter()
        .take(MAX_PREVIEW_CHARS - ELLIPSIS.len())
        .map(|&(_, ch)| ch)
        .collect();
    out.push_str(ELLIPSIS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::parse_indexed_file_from_source;
    use crate::lang::{LanguageId, ParseOptions};
    use std::sync::OnceLock;

    fn make_index(srcs: &[(&str, LanguageId, &str)]) -> RepoIndex {
        let mut files: Vec<IndexedFile> = srcs
            .iter()
            .map(|(path, lang, source)| {
                parse_indexed_file_from_source(
                    path,
                    *lang,
                    source,
                    ParseOptions {
                        compute_diff_fingerprints: false,
                    },
                )
                .expect("source indexes cleanly")
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        RepoIndex {
            files,
            package_roots: Vec::new(),
            lookup: OnceLock::new(),
        }
    }

    fn lines_matching(
        path: &str,
        source: &str,
        needle: &str,
    ) -> Vec<SearchHit> {
        let mut hits = Vec::new();
        let mut offset = 0usize;
        for (idx, chunk) in source.split_inclusive('\n').enumerate() {
            let start = offset;
            offset += chunk.len();
            let line = chunk.strip_suffix('\n').unwrap_or(chunk);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some(pos) = line.find(needle) {
                hits.push(SearchHit {
                    path: path.to_string(),
                    line: idx + 1,
                    line_byte_start: start,
                    line_byte_end: offset,
                    line_text: line.to_string(),
                    match_ranges: vec![(start + pos, start + pos + needle.len())],
                });
            }
        }
        hits
    }

    fn target_of(enrichment: &Option<SearchEnrichment>) -> &SearchSymbol {
        match enrichment {
            Some(SearchEnrichment::Ref { target, .. }) => target,
            other => panic!("expected ref, got {other:?}"),
        }
    }

    #[test]
    fn annotates_def_ref_and_leaves_other_hits_plain() {
        let api = "export function compute(limit: number): number {\n  return limit + 1;\n}\n";
        let caller = "import { compute } from './api';\nexport function run() {\n  // compute needs sorted input\n  return compute(1);\n}\n";
        let docs = "# docs\ncompute is a no-op when idle\n";
        let index = make_index(&[
            ("src/api.ts", LanguageId::TypeScript, api),
            ("src/caller.ts", LanguageId::TypeScript, caller),
        ]);

        let mut hits = lines_matching("src/api.ts", api, "compute");
        hits.extend(lines_matching("src/caller.ts", caller, "compute"));
        hits.extend(lines_matching("docs/design.md", docs, "compute"));
        let report = index.annotate_search_hits(&hits);
        assert_eq!(report.hits.len(), 5);
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::Def { .. })
        ));
        assert!(report.hits[1].enrichment.is_none());
        assert!(report.hits[2].enrichment.is_none());
        assert!(matches!(
            report.hits[3].enrichment,
            Some(SearchEnrichment::Ref { .. })
        ));
        assert!(report.hits[4].enrichment.is_none());

        let ref_target = target_of(&report.hits[3].enrichment);
        assert_eq!(ref_target.file, "src/api.ts");
        assert_eq!(ref_target.qualified_name, "compute");
        let rendered = report.render("compute");
        assert!(rendered.starts_with(
            "grep \"compute\" — 5 matches in 3 files (1 def, 1 ref → 1 symbol)\n\n"
        ));
        assert!(rendered.contains(
            "src/api.ts:1: export function compute(limit: number): number {  [def fn compute · 1-3 · pub · id=sym:src/api.ts:compute]"
        ));
        assert!(rendered.contains("src/caller.ts:1: import { compute } from './api';\n"));
        assert!(rendered.contains("src/caller.ts:3:   // compute needs sorted input\n"));
        assert!(rendered.contains(
            "src/caller.ts:4:   return compute(1);  [ref → fn compute (src/api.ts) · in fn run]"
        ));
        assert!(rendered.contains("docs/design.md:2: compute is a no-op when idle"));
        assert!(!rendered.contains("unindexed"));
        assert!(!rendered.contains("text ("));
    }

    #[test]
    fn import_scoping_links_only_imported_same_named_symbol() {
        let a = "export function helper() { return 1; }\n";
        let b = "export function helper() { return 2; }\n";
        let imported = "import { helper } from './a';\nexport function run() {\n  return helper();\n}\n";
        let unrelated = "export function other() {\n  return helper();\n}\n";
        let index = make_index(&[
            ("src/a.ts", LanguageId::TypeScript, a),
            ("src/b.ts", LanguageId::TypeScript, b),
            ("src/imported.ts", LanguageId::TypeScript, imported),
            ("src/unrelated.ts", LanguageId::TypeScript, unrelated),
        ]);

        let hits = lines_matching("src/imported.ts", imported, "helper();");
        let report = index.annotate_search_hits(&hits);
        let target = target_of(&report.hits[0].enrichment);
        assert_eq!(target.file, "src/a.ts");

        let hits = lines_matching("src/unrelated.ts", unrelated, "helper();");
        let report = index.annotate_search_hits(&hits);
        assert!(report.hits[0].enrichment.is_none());
    }

    #[test]
    fn resolves_qualified_constructor_calls_to_matching_owner() {
        let session = "pub struct AgentSession {}\nimpl AgentSession {\n    pub fn new() -> Self { Self {} }\n}\n";
        let cache = "pub struct Cache {}\nimpl Cache {\n    pub fn new() -> Self { Self {} }\n}\n";
        let caller = "use crate::session::AgentSession;\nuse crate::cache::Cache;\nfn make() {\n    let _a = AgentSession::new();\n    let _b = Cache::new();\n}\n";
        let index = make_index(&[
            ("src/session.rs", LanguageId::Rust, session),
            ("src/cache.rs", LanguageId::Rust, cache),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let hits = lines_matching("src/caller.rs", caller, "::new()");
        let report = index.annotate_search_hits(&hits);
        assert_eq!(report.hits.len(), 2);
        assert_eq!(target_of(&report.hits[0].enrichment).file, "src/session.rs");
        assert_eq!(target_of(&report.hits[1].enrichment).file, "src/cache.rs");
        let rendered = report.render("::new");
        assert!(rendered.starts_with(
            "grep \"::new\" — 2 matches in 1 file (2 refs → 2 symbols)\n\n"
        ));
        assert!(rendered.contains(
            "src/caller.rs:4:     let _a = AgentSession::new();  [ref → method AgentSession.new (src/session.rs) · in fn make]"
        ));
        assert!(rendered.contains(
            "src/caller.rs:5:     let _b = Cache::new();  [ref → method Cache.new (src/cache.rs) · in fn make]"
        ));
    }

    #[test]
    fn byte_spans_handle_crlf_and_multibyte_lines() {
        let api = "export function greet(name: string): string {\r\n  return `héllo ${name}`;\r\n}\r\n";
        let caller = "import { greet } from './api';\r\nexport function run() {\r\n  // café 日本語\r\n  return greet('x');\r\n}\r\n";
        let index = make_index(&[
            ("src/api.ts", LanguageId::TypeScript, api),
            ("src/caller.ts", LanguageId::TypeScript, caller),
        ]);

        let hits = lines_matching("src/caller.ts", caller, "café");
        let report = index.annotate_search_hits(&hits);
        assert!(report.hits[0].enrichment.is_none());

        let hits = lines_matching("src/caller.ts", caller, "greet('x')");
        let report = index.annotate_search_hits(&hits);
        let target = target_of(&report.hits[0].enrichment);
        assert_eq!(target.file, "src/api.ts");
        let enclosing = match &report.hits[0].enrichment {
            Some(SearchEnrichment::Ref { enclosing, .. }) => {
                enclosing.as_ref().expect("enclosing")
            }
            _ => unreachable!(),
        };
        assert_eq!(enclosing.qualified_name, "run");
        assert!(report.render("greet").contains(
            "src/caller.ts:4:   return greet('x');  [ref → fn greet (src/api.ts) · in fn run]"
        ));
    }

    #[test]
    fn multiline_call_marks_only_the_callee_line_as_ref() {
        let api = "export function compute(x: number): number { return x; }\n";
        let caller = "import { compute } from './api';\nexport function outer() {\n  const value = compute(\n    1,\n  );\n  return value;\n}\n";
        let index = make_index(&[
            ("src/api.ts", LanguageId::TypeScript, api),
            ("src/caller.ts", LanguageId::TypeScript, caller),
        ]);

        let hits = lines_matching("src/caller.ts", caller, "compute(");
        let report = index.annotate_search_hits(&hits);
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::Ref { .. })
        ));
        assert_eq!(target_of(&report.hits[0].enrichment).file, "src/api.ts");

        let hits = lines_matching("src/caller.ts", caller, "1,");
        let report = index.annotate_search_hits(&hits);
        assert!(report.hits[0].enrichment.is_none());
    }

    #[test]
    fn enriches_only_symbol_overlapping_match_range() {
        let defs = "export interface OutType { x: number }\nexport function wrap(v: number, flag: boolean): number { return flag ? v : 0; }\nexport function inner(): number { return 1; }\n";
        let caller = "import { OutType, wrap, inner } from './defs';\nexport function run(): OutType {\n  const val = wrap(inner(), false);\n  return { x: val };\n}\n";
        let index = make_index(&[
            ("src/defs.ts", LanguageId::TypeScript, defs),
            ("src/caller.ts", LanguageId::TypeScript, caller),
        ]);

        // Matching `inner` on `wrap(inner(), false)` must annotate `inner`, not `wrap`.
        let hits = lines_matching("src/caller.ts", caller, "inner()");
        let report = index.annotate_search_hits(&hits);
        assert_eq!(target_of(&report.hits[0].enrichment).qualified_name, "inner");

        // Matching `false` on `wrap(inner(), false)` must stay unenriched.
        let hits = lines_matching("src/caller.ts", caller, "false");
        let report = index.annotate_search_hits(&hits);
        assert!(report.hits[0].enrichment.is_none());

        // Matching return type `OutType` on `export function run(): OutType` must resolve Ref -> OutType, not Def run.
        let hits = lines_matching("src/caller.ts", caller, "OutType {");
        let report = index.annotate_search_hits(&hits);
        assert_eq!(target_of(&report.hits[0].enrichment).qualified_name, "OutType");

        // Matching `export function run` still resolves Def run.
        let hits = lines_matching("src/caller.ts", caller, "export function run");
        let report = index.annotate_search_hits(&hits);
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::Def { .. })
        ));
    }

    #[test]
    fn preview_centers_long_lines_around_match_with_ellipsis() {
        let line = format!("{}NEEDLE_HERE{}", "a".repeat(250), "b".repeat(250));
        let start = line.find("NEEDLE_HERE").unwrap();
        let hit = SearchHit {
            path: "long.txt".to_string(),
            line: 1,
            line_byte_start: 0,
            line_byte_end: line.len(),
            line_text: line,
            match_ranges: vec![(start, start + "NEEDLE_HERE".len())],
        };
        let rendered = preview(&hit);
        assert!(rendered.chars().count() <= 200, "len={}", rendered.chars().count());
        assert!(rendered.starts_with("..."), "{rendered}");
        assert!(rendered.ends_with("..."), "{rendered}");
        assert!(rendered.contains("NEEDLE_HERE"), "{rendered}");

        let tail_line = format!("{}END_NEEDLE", "a".repeat(250));
        let tail_start = tail_line.find("END_NEEDLE").unwrap();
        let tail_hit = SearchHit {
            path: "tail.txt".to_string(),
            line: 1,
            line_byte_start: 0,
            line_byte_end: tail_line.len(),
            line_text: tail_line,
            match_ranges: vec![(tail_start, tail_start + "END_NEEDLE".len())],
        };
        let tail_rendered = preview(&tail_hit);
        assert!(tail_rendered.chars().count() <= 200);
        assert!(tail_rendered.starts_with("..."), "{tail_rendered}");
        assert!(tail_rendered.ends_with("END_NEEDLE"), "{tail_rendered}");
    }
}
