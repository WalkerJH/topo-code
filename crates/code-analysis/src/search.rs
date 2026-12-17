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

fn preview(hit: &SearchHit) -> String {
    hit.line_text.chars().take(200).collect()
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
            if line.contains(needle) {
                hits.push(SearchHit {
                    path: path.to_string(),
                    line: idx + 1,
                    line_byte_start: start,
                    line_byte_end: offset,
                    line_text: line.to_string(),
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
}
