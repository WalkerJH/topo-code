use crate::explore::kind_label;
use crate::index::{IndexedFile, RepoIndex};
use crate::lang::{
    ExtractedCall, ExtractedSymbol, ExtractedTypeRef, LanguageId, call_matches_symbol,
    type_ref_matches_symbol,
};
use crate::scip::{MappedScipSnapshot, ScipOccurrence};
use code_model::{NodeKind, Visibility};
use std::collections::{HashMap, HashSet};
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

/// Semantic role of a resolved symbol reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchRefKind {
    Call,
    Type,
    Ref,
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
        kind: SearchRefKind,
    },
    Import,
    InScope {
        enclosing: SearchSymbol,
    },
}

/// Coarse AST syntax kind for an ambiguous grep match (not a def, ref, or import).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMatchSyntaxKind {
    Comment,
    String,
}

#[derive(Debug, Clone)]
pub struct AnnotatedSearchHit {
    pub hit: SearchHit,
    pub enrichment: Option<SearchEnrichment>,
    pub has_unresolved_ref: bool,
    pub syntax_kind: Option<SearchMatchSyntaxKind>,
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
        self.annotate_search_hits_with_semantic(hits, &HashSet::new(), None)
    }

    /// Same as [`Self::annotate_search_hits`], but leaves the given repo-relative paths
    /// unenriched. Used when a hit file is known stale but refreshing it would exceed the
    /// per-search parse budget.
    pub fn annotate_search_hits_with_stale(
        &self,
        hits: &[SearchHit],
        stale_paths: &HashSet<String>,
    ) -> SearchReport {
        self.annotate_search_hits_with_semantic(hits, stale_paths, None)
    }

    /// Same as [`Self::annotate_search_hits_with_stale`], but uses a mapped SCIP snapshot to
    /// resolve hits in fresh documents with compiler-grade precision. Files absent from or stale
    /// in `scip` fall back to tree-sitter enrichment.
    pub fn annotate_search_hits_with_semantic(
        &self,
        hits: &[SearchHit],
        stale_paths: &HashSet<String>,
        scip: Option<&MappedScipSnapshot>,
    ) -> SearchReport {
        let stale: HashSet<&str> = stale_paths.iter().map(String::as_str).collect();
        self.annotate_with_stale_and_scip(hits, &stale, scip)
    }

    fn annotate_with_stale_and_scip(
        &self,
        hits: &[SearchHit],
        stale: &HashSet<&str>,
        scip: Option<&MappedScipSnapshot>,
    ) -> SearchReport {
        let mut annotations = Vec::with_capacity(hits.len());
        for hit in hits {
            let (enrichment, has_unresolved_ref) = if stale.contains(hit.path.as_str()) {
                (None, false)
            } else if let Some(scip_map) = scip {
                self.enrich_search_hit_with_scip(hit, scip_map)
            } else {
                self.enrich_search_hit(hit)
            };
            annotations.push(AnnotatedSearchHit {
                hit: hit.clone(),
                enrichment,
                has_unresolved_ref,
                syntax_kind: None,
            });
        }
        SearchReport { hits: annotations }
    }

    fn enrich_search_hit_with_scip(
        &self,
        hit: &SearchHit,
        scip: &MappedScipSnapshot,
    ) -> (Option<SearchEnrichment>, bool) {
        let Some(file) = self.indexed_file_by_path(&hit.path) else {
            return (None, false);
        };
        if scip.stale_files.contains(&hit.path) {
            return self.enrich_search_hit(hit);
        }
        let Some(occurrences) = scip.occurrences_by_file.get(&hit.path) else {
            return self.enrich_search_hit(hit);
        };

        let line0 = hit.line.saturating_sub(1) as u32;
        let col_ranges = match_col_ranges(hit);

        let mut scip_def: Option<SearchSymbol> = None;
        let mut scip_ref: Option<(u32, SearchSymbol, Option<SearchSymbol>, SearchRefKind)> = None;
        let mut saw_scip_import = false;
        let mut saw_scip_non_workspace = false;

        for occ in occurrences {
            if occ.symbol.is_empty() || !occ_overlaps_line_match(occ, line0, &col_ranges) {
                continue;
            }
            if let Some(mapped) = scip.symbols_by_moniker.get(&occ.symbol)
                && let Some((sym_file, sym)) = self.symbol_by_canonical_id(&mapped.canonical_id)
            {
                if occ.is_definition() {
                    if scip_def.is_none() && sym_file.path == hit.path {
                        scip_def = Some(SearchSymbol::from_extracted(sym));
                    }
                    continue;
                }
                if occ.is_import() {
                    saw_scip_import = true;
                    continue;
                }
                if scip_ref
                    .as_ref()
                    .is_none_or(|(col, _, _, _)| occ.range.start_character < *col)
                {
                    let ref_byte = char_col_to_byte(hit, occ.range.start_character);
                    let enclosing = local_enclosing_symbol(&file.symbols, ref_byte)
                        .filter(|s| is_scope_kind(s.kind))
                        .map(SearchSymbol::from_extracted);
                    let kind = classify_scip_ref_kind(file, hit, ref_byte, sym.kind);
                    scip_ref = Some((
                        occ.range.start_character,
                        SearchSymbol::from_extracted(sym),
                        enclosing,
                        kind,
                    ));
                }
            } else {
                // Non-empty SCIP symbol not mapped to a workspace node (external/stdlib/local).
                saw_scip_non_workspace = true;
            }
        }

        if let Some(symbol) = scip_def {
            return (Some(SearchEnrichment::Def { symbol }), false);
        }
        // Preserve tree-sitter header definitions when matching a declaration keyword/line that
        // didn't directly overlap the SCIP identifier range.
        if let Some(sym) = file.symbols.iter().find(|sym| {
            sym.span.start_byte >= hit.line_byte_start
                && sym.span.start_byte < hit.line_byte_end
                && matches_any_range(hit, declaration_header_span(sym, hit))
        }) {
            return (
                Some(SearchEnrichment::Def {
                    symbol: SearchSymbol::from_extracted(sym),
                }),
                false,
            );
        }
        let matches_import = || {
            file.imports.iter().any(|imp| {
                imp.span.start_byte < hit.line_byte_end
                    && imp.span.end_byte > hit.line_byte_start
                    && matches_any_range(hit, (imp.span.start_byte, imp.span.end_byte))
            })
        };
        if saw_scip_import || matches_import() {
            return (Some(SearchEnrichment::Import), false);
        }
        if let Some((_, target, enclosing, kind)) = scip_ref {
            return (
                Some(SearchEnrichment::Ref {
                    target,
                    enclosing,
                    kind,
                }),
                false,
            );
        }
        if saw_scip_non_workspace {
            let probe_byte = hit
                .match_ranges
                .first()
                .map(|&(start, _)| start)
                .unwrap_or(hit.line_byte_start);
            if let Some(sym) = local_enclosing_symbol(&file.symbols, probe_byte)
                && is_scope_kind(sym.kind)
            {
                return (
                    Some(SearchEnrichment::InScope {
                        enclosing: SearchSymbol::from_extracted(sym),
                    }),
                    false,
                );
            }
            return (None, false);
        }

        self.enrich_search_hit(hit)
    }

    fn indexed_file_by_path(&self, path: &str) -> Option<&IndexedFile> {
        self.files
            .binary_search_by(|file| file.path.as_str().cmp(path))
            .ok()
            .and_then(|idx| self.files.get(idx))
    }

    fn enrich_search_hit(&self, hit: &SearchHit) -> (Option<SearchEnrichment>, bool) {
        let Some(file) = self.indexed_file_by_path(&hit.path) else {
            return (None, false);
        };

        if let Some(sym) = file.symbols.iter().find(|sym| {
            sym.span.start_byte >= hit.line_byte_start
                && sym.span.start_byte < hit.line_byte_end
                && matches_any_range(hit, declaration_header_span(sym, hit))
        }) {
            return (
                Some(SearchEnrichment::Def {
                    symbol: SearchSymbol::from_extracted(sym),
                }),
                false,
            );
        }

        let mut best: Option<(usize, SearchSymbol, Option<SearchSymbol>, SearchRefKind)> = None;
        let mut saw_unresolved_ref = false;
        for call in &file.calls {
            if call.byte_offset < hit.line_byte_start || call.byte_offset >= hit.line_byte_end {
                continue;
            }
            let call_span = (call.byte_offset, call.byte_offset + call.callee.len());
            if !matches_any_range(hit, call_span) {
                if let Some(qualifier) = call.qualifier.as_deref()
                    && let Some((q_start, q_end)) =
                        qualifier_span_before_call(hit, call.byte_offset, qualifier)
                    && matches_any_range(hit, (q_start, q_end))
                {
                    let tref = ExtractedTypeRef {
                        type_name: qualifier.to_string(),
                        byte_offset: q_start,
                        enclosing_symbol: call.enclosing_symbol.clone(),
                    };
                    if let Some(target) = self.resolve_type_ref(file, hit, &tref) {
                        if best
                            .as_ref()
                            .is_none_or(|(offset, _, _, _)| q_start < *offset)
                        {
                            let enclosing = local_enclosing_symbol(&file.symbols, q_start)
                                .filter(|sym| is_scope_kind(sym.kind))
                                .map(SearchSymbol::from_extracted);
                            best = Some((q_start, target, enclosing, SearchRefKind::Type));
                        }
                    } else {
                        saw_unresolved_ref = true;
                    }
                }
                continue;
            }
            let Some(target) = self.resolve_call(file, call) else {
                saw_unresolved_ref = true;
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(offset, _, _, _)| call.byte_offset < *offset)
            {
                let enclosing = local_enclosing_symbol(&file.symbols, call.byte_offset)
                    .filter(|sym| is_scope_kind(sym.kind))
                    .map(SearchSymbol::from_extracted);
                best = Some((call.byte_offset, target, enclosing, SearchRefKind::Call));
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
            let Some(target) = self.resolve_type_ref(file, hit, tref) else {
                saw_unresolved_ref = true;
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(offset, _, _, _)| tref.byte_offset < *offset)
            {
                let enclosing = local_enclosing_symbol(&file.symbols, tref.byte_offset)
                    .filter(|sym| is_scope_kind(sym.kind))
                    .map(SearchSymbol::from_extracted);
                best = Some((tref.byte_offset, target, enclosing, SearchRefKind::Type));
            }
        }

        if let Some((_, target, enclosing, kind)) = best {
            return (
                Some(SearchEnrichment::Ref {
                    target,
                    enclosing,
                    kind,
                }),
                false,
            );
        }

        if file.imports.iter().any(|imp| {
            imp.span.start_byte < hit.line_byte_end
                && imp.span.end_byte > hit.line_byte_start
                && matches_any_range(hit, (imp.span.start_byte, imp.span.end_byte))
        }) {
            return (Some(SearchEnrichment::Import), false);
        }

        let probe_byte = hit
            .match_ranges
            .first()
            .map(|&(start, _)| start)
            .unwrap_or(hit.line_byte_start);
        if let Some(sym) = local_enclosing_symbol(&file.symbols, probe_byte)
            && is_scope_kind(sym.kind)
        {
            return (
                Some(SearchEnrichment::InScope {
                    enclosing: SearchSymbol::from_extracted(sym),
                }),
                saw_unresolved_ref,
            );
        }

        (None, saw_unresolved_ref)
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
        hit: &SearchHit,
        tref: &ExtractedTypeRef,
    ) -> Option<SearchSymbol> {
        let candidates = self.lookup().symbols_named(&tref.type_name);
        if candidates.is_empty() {
            return None;
        }
        let imports: Vec<&str> = file.imports.iter().map(|imp| imp.source.as_str()).collect();
        let qualified_path = extract_preceding_qualifier(hit, tref.byte_offset)
            .map(|q| format!("{q}::{}", tref.type_name));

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
            if let Some(qpath) = qualified_path.as_deref()
                && file.lang.adapter().import_matches_file(
                    &file.path,
                    &target_file.path,
                    &sym.name,
                    &[qpath],
                    &self.package_roots,
                )
            {
                return Some(SearchSymbol::from_extracted(sym));
            }
        }
        None
    }
}

fn is_scope_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Method | NodeKind::Class | NodeKind::Type
    )
}

fn extract_preceding_qualifier(hit: &SearchHit, byte_offset: usize) -> Option<&str> {
    let rel = byte_offset.checked_sub(hit.line_byte_start)?;
    if rel > hit.line_text.len() || !hit.line_text.is_char_boundary(rel) {
        return None;
    }
    let prefix = hit.line_text[..rel].strip_suffix("::")?;
    let bytes = prefix.as_bytes();
    let mut start = bytes.len();
    while start > 0 {
        let b = bytes[start - 1];
        if is_ident_byte(b) || b == b':' {
            start -= 1;
        } else {
            break;
        }
    }
    let qual = prefix[start..].trim_matches(':');
    if qual.is_empty() {
        None
    } else {
        Some(qual)
    }
}

fn classify_scip_ref_kind(
    file: &IndexedFile,
    hit: &SearchHit,
    ref_byte: usize,
    target_kind: NodeKind,
) -> SearchRefKind {
    if file.calls.iter().any(|call| {
        call.byte_offset >= hit.line_byte_start
            && call.byte_offset < hit.line_byte_end
            && ref_byte >= call.byte_offset
            && ref_byte < call.byte_offset + call.callee.len()
    }) {
        return SearchRefKind::Call;
    }
    if file.type_refs.iter().any(|tref| {
        tref.byte_offset >= hit.line_byte_start
            && tref.byte_offset < hit.line_byte_end
            && ref_byte >= tref.byte_offset
            && ref_byte < tref.byte_offset + tref.type_name.len()
    }) {
        return SearchRefKind::Type;
    }
    match target_kind {
        NodeKind::Function | NodeKind::Method => SearchRefKind::Call,
        NodeKind::Type | NodeKind::Class => SearchRefKind::Type,
        _ => SearchRefKind::Ref,
    }
}

/// Returns the file byte span `(start, end)` of `qualifier` immediately before a `::` or `.`
/// call separator at `call_byte_offset`, if present on `hit`.
fn qualifier_span_before_call(
    hit: &SearchHit,
    call_byte_offset: usize,
    qualifier: &str,
) -> Option<(usize, usize)> {
    let rel = call_byte_offset.checked_sub(hit.line_byte_start)?;
    if rel > hit.line_text.len() || !hit.line_text.is_char_boundary(rel) {
        return None;
    }
    let before = hit.line_text[..rel]
        .strip_suffix("::")
        .or_else(|| hit.line_text[..rel].strip_suffix('.'))?;
    let trimmed = before.strip_suffix(qualifier)?;
    if let Some(prev) = trimmed.as_bytes().last()
        && is_ident_byte(*prev)
    {
        return None;
    }
    let q_start = hit.line_byte_start + trimmed.len();
    let q_end = q_start + qualifier.len();
    Some((q_start, q_end))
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
                    has_unresolved_ref: false,
                    syntax_kind: None,
                })
                .collect(),
        }
    }

    /// Classifies ambiguous hits (`InScope` or `None` with `!has_unresolved_ref`) as
    /// `Comment` or `String` by parsing only the matched files that contain such hits.
    pub fn classify_syntax_in_dir(&mut self, repo_root: &std::path::Path) {
        self.classify_syntax_with(|rel| std::fs::read(repo_root.join(rel)).ok());
    }

    /// Classifies ambiguous hits using a caller-supplied source loader (keyed by `hit.path`).
    pub fn classify_syntax_with<F>(&mut self, mut read_source: F)
    where
        F: FnMut(&str) -> Option<Vec<u8>>,
    {
        let mut hits_by_path: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, annotated) in self.hits.iter().enumerate() {
            let needs_classification = !annotated.has_unresolved_ref
                && matches!(
                    annotated.enrichment,
                    None | Some(SearchEnrichment::InScope { .. })
                )
                && !annotated.hit.match_ranges.is_empty();
            if needs_classification && LanguageId::from_path(&annotated.hit.path).is_some() {
                hits_by_path
                    .entry(annotated.hit.path.clone())
                    .or_default()
                    .push(idx);
            }
        }

        let mut parser = tree_sitter::Parser::new();
        for (path, indices) in hits_by_path {
            let Some(lang) = LanguageId::from_path(&path) else {
                continue;
            };
            let Some(bytes) = read_source(&path) else {
                continue;
            };
            if parser.set_language(&lang.adapter().ts_language()).is_err() {
                continue;
            }
            let Some(tree) = parser.parse(&bytes, None) else {
                continue;
            };
            let root = tree.root_node();
            for idx in indices {
                let ranges = &self.hits[idx].hit.match_ranges;
                let mut agreed: Option<SearchMatchSyntaxKind> = None;
                let mut all_match = true;
                for &(start, end) in ranges {
                    let kind = classify_byte_range_syntax(root, start, end);
                    match (agreed, kind) {
                        (_, None) => {
                            all_match = false;
                            break;
                        }
                        (None, Some(k)) => agreed = Some(k),
                        (Some(prev), Some(k)) if prev == k => {}
                        (Some(_), Some(_)) => {
                            all_match = false;
                            break;
                        }
                    }
                }
                if all_match {
                    self.hits[idx].syntax_kind = agreed;
                }
            }
        }
    }

    /// Renders one uniform `path:line: text` line per hit. Enriched hits carry compact,
    /// non-redundant inline annotations; unenriched hits are left as plain grep lines.
    pub fn render(&self, pattern: &str) -> String {
        self.render_with_summary(pattern, false, None)
    }

    /// Same as [`Self::render`], marking the header when results were capped by `limit`.
    pub fn render_with_truncation(&self, pattern: &str, truncated: bool) -> String {
        self.render_with_summary(pattern, truncated, None)
    }

    /// Same as [`Self::render_with_truncation`], optionally including total match/file counts
    /// `(total_matches, total_files, count_capped)` collected past the hit cap.
    pub fn render_with_summary(
        &self,
        pattern: &str,
        truncated: bool,
        total_summary: Option<(usize, usize, bool)>,
    ) -> String {
        const MAX_LEGEND_DEFS: usize = 3;

        if self.hits.is_empty() {
            return String::new();
        }

        let total = self.hits.len();
        let files: HashSet<&str> = self.hits.iter().map(|h| h.hit.path.as_str()).collect();

        // Collect unique `Ref` target symbols and `Def` symbols in encounter order.
        // Hoist into a header legend when there is at least one resolved `Ref` and at most
        // `MAX_LEGEND_DEFS` distinct symbols overall.
        let mut has_any_ref = false;
        let mut legend_symbols: Vec<&SearchSymbol> = Vec::new();
        let mut legend_index_by_id: HashMap<&str, usize> = HashMap::new();
        for annotated in &self.hits {
            let sym = match &annotated.enrichment {
                Some(SearchEnrichment::Ref { target, .. }) => {
                    has_any_ref = true;
                    target
                }
                Some(SearchEnrichment::Def { symbol }) => symbol,
                _ => continue,
            };
            if !legend_index_by_id.contains_key(sym.id.as_str()) {
                let idx = legend_symbols.len() + 1;
                legend_index_by_id.insert(sym.id.as_str(), idx);
                legend_symbols.push(sym);
            }
        }
        let use_legend = has_any_ref && legend_symbols.len() <= MAX_LEGEND_DEFS;
        let single_legend = use_legend && legend_symbols.len() == 1;

        let match_noun = if total == 1 { "match" } else { "matches" };
        let file_noun = if files.len() == 1 { "file" } else { "files" };
        let mut header = if truncated {
            if let Some((total_all, total_files, count_capped)) = total_summary {
                let count_suffix = if count_capped { "+" } else { "" };
                let total_file_noun = if total_files == 1 && !count_capped {
                    "file"
                } else {
                    "files"
                };
                format!(
                    "grep \"{pattern}\" — first {total} of {total_all}{count_suffix} matches in {total_files}{count_suffix} {total_file_noun}"
                )
            } else {
                format!(
                    "grep \"{pattern}\" — first {total} {match_noun} in {} {file_noun} (truncated)",
                    files.len()
                )
            }
        } else {
            format!(
                "grep \"{pattern}\" — {total} {match_noun} in {} {file_noun}",
                files.len()
            )
        };
        let is_plain_ident = !pattern.is_empty()
            && pattern
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let has_exact_legend_match = legend_symbols.iter().any(|sym| {
            let leaf = sym
                .qualified_name
                .rsplit(['.', ':'])
                .next()
                .unwrap_or(&sym.qualified_name);
            leaf == pattern || sym.qualified_name == pattern
        });
        let legend_qualifier = match (truncated, is_plain_ident && !has_exact_legend_match) {
            (true, true) => " (substring, from shown hits)",
            (true, false) => " (from shown hits)",
            (false, true) => " (substring)",
            (false, false) => "",
        };

        if single_legend {
            let target = legend_symbols[0];
            let _ = write!(
                header,
                "\n  def{legend_qualifier}: {} {} ({}:{})",
                kind_label(target.kind, target.subkind.as_deref()),
                target.qualified_name,
                target.file,
                format_line_range(target.start_line, target.end_line)
            );
        } else if use_legend {
            let _ = write!(header, "\n  defs{legend_qualifier}:");
            for (i, target) in legend_symbols.iter().enumerate() {
                let _ = write!(
                    header,
                    "\n    #{} {} {} ({}:{})",
                    i + 1,
                    kind_label(target.kind, target.subkind.as_deref()),
                    target.qualified_name,
                    target.file,
                    format_line_range(target.start_line, target.end_line)
                );
            }
        }

        let mut lines: Vec<String> = Vec::with_capacity(self.hits.len());

        for annotated in &self.hits {
            let hit = &annotated.hit;
            let preview_text = preview(hit);

            let mut line = format!("{}:{}: {preview_text}", hit.path, hit.line);
            match &annotated.enrichment {
                Some(SearchEnrichment::Def { symbol }) => {
                    if single_legend {
                        line.push_str("  │ def");
                    } else if use_legend
                        && let Some(idx) = legend_index_by_id.get(symbol.id.as_str())
                    {
                        let _ = write!(line, "  │ def #{idx}");
                    } else {
                        let range = format_line_range(symbol.start_line, symbol.end_line);
                        let leaf = symbol
                            .qualified_name
                            .rsplit(['.', ':'])
                            .next()
                            .unwrap_or(&symbol.qualified_name);
                        if !leaf.is_empty() && preview_text.contains(leaf) {
                            let _ = write!(line, "  │ def · {range}");
                        } else {
                            let _ = write!(
                                line,
                                "  │ def {} {} · {range}",
                                kind_label(symbol.kind, symbol.subkind.as_deref()),
                                symbol.qualified_name,
                            );
                        }
                    }
                }
                Some(SearchEnrichment::Ref {
                    target,
                    enclosing,
                    kind,
                }) => {
                    let ref_label = match kind {
                        SearchRefKind::Call => "call",
                        SearchRefKind::Type => "type",
                        SearchRefKind::Ref => "ref",
                    };
                    let enc_label = enclosing.as_ref().map(|enc| {
                        format!(
                            "in {} {}",
                            kind_label(enc.kind, enc.subkind.as_deref()),
                            enc.qualified_name
                        )
                    });

                    if single_legend {
                        if let Some(enc) = enc_label {
                            let _ = write!(line, "  │ {ref_label} · {enc}");
                        } else {
                            let _ = write!(line, "  │ {ref_label}");
                        }
                    } else if use_legend
                        && let Some(idx) = legend_index_by_id.get(target.id.as_str())
                    {
                        if let Some(enc) = enc_label {
                            let _ = write!(line, "  │ {ref_label} #{idx} · {enc}");
                        } else {
                            let _ = write!(line, "  │ {ref_label} #{idx}");
                        }
                    } else {
                        let target_loc = if target.file == hit.path {
                            format!("@ :{}", target.start_line)
                        } else {
                            format!("@ {}:{}", target.file, target.start_line)
                        };
                        match enc_label {
                            Some(enc) => {
                                let _ = write!(
                                    line,
                                    "  │ {ref_label} {} {target_loc} · {enc}",
                                    target.qualified_name
                                );
                            }
                            None => {
                                let _ = write!(
                                    line,
                                    "  │ {ref_label} {} {target_loc}",
                                    target.qualified_name
                                );
                            }
                        }
                    }
                }
                Some(SearchEnrichment::Import) => {
                    line.push_str("  │ import");
                }
                Some(SearchEnrichment::InScope { enclosing }) => {
                    let enc = format!(
                        "in {} {}",
                        kind_label(enclosing.kind, enclosing.subkind.as_deref()),
                        enclosing.qualified_name
                    );
                    if let Some(SearchMatchSyntaxKind::Comment) = annotated.syntax_kind {
                        let _ = write!(line, "  │ comment · {enc}");
                    } else if let Some(SearchMatchSyntaxKind::String) = annotated.syntax_kind {
                        let _ = write!(line, "  │ string · {enc}");
                    } else {
                        let _ = write!(line, "  │ {enc}");
                    }
                }
                None => {
                    if let Some(SearchMatchSyntaxKind::Comment) = annotated.syntax_kind {
                        line.push_str("  │ comment");
                    } else if let Some(SearchMatchSyntaxKind::String) = annotated.syntax_kind {
                        line.push_str("  │ string");
                    }
                }
            }
            lines.push(line);
        }

        format!("{header}\n\n{}", lines.join("\n"))
    }
}

fn classify_byte_range_syntax(
    root: tree_sitter::Node<'_>,
    start: usize,
    end: usize,
) -> Option<SearchMatchSyntaxKind> {
    let clamped_end = end.saturating_sub(1).max(start);
    let mut node = root.descendant_for_byte_range(start, clamped_end)?;
    loop {
        let kind = node.kind();
        if kind == "template_substitution" {
            return None;
        }
        if kind == "comment" || kind.ends_with("_comment") {
            return Some(SearchMatchSyntaxKind::Comment);
        }
        if matches!(
            kind,
            "string"
                | "string_literal"
                | "raw_string_literal"
                | "string_fragment"
                | "string_content"
                | "template_string"
                | "char_literal"
                | "byte_string_literal"
                | "raw_byte_string_literal"
                | "c_string_literal"
                | "raw_c_string_literal"
        ) {
            return Some(SearchMatchSyntaxKind::String);
        }
        node = node.parent()?;
    }
}

fn format_line_range(start_line: usize, end_line: usize) -> String {
    if start_line == end_line {
        start_line.to_string()
    } else {
        format!("{start_line}-{end_line}")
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

fn byte_to_char_col(text: &str, byte_offset: usize) -> u32 {
    let clamped = byte_offset.min(text.len());
    text.char_indices()
        .take_while(|&(idx, _)| idx < clamped)
        .count() as u32
}

fn char_col_to_byte(hit: &SearchHit, char_col: u32) -> usize {
    let rel = hit
        .line_text
        .char_indices()
        .nth(char_col as usize)
        .map(|(idx, _)| idx)
        .unwrap_or(hit.line_text.len());
    hit.line_byte_start + rel
}

fn match_col_ranges(hit: &SearchHit) -> Vec<(u32, u32)> {
    hit.match_ranges
        .iter()
        .filter_map(|&(start, end)| {
            if end <= hit.line_byte_start || start >= hit.line_byte_end {
                return None;
            }
            let rel_start = start.saturating_sub(hit.line_byte_start);
            let rel_end = end.saturating_sub(hit.line_byte_start);
            Some((
                byte_to_char_col(&hit.line_text, rel_start),
                byte_to_char_col(&hit.line_text, rel_end),
            ))
        })
        .collect()
}

fn occ_overlaps_line_match(occ: &ScipOccurrence, line0: u32, col_ranges: &[(u32, u32)]) -> bool {
    if occ.range.start_line > line0 || occ.range.end_line < line0 {
        return false;
    }
    if col_ranges.is_empty() {
        return true;
    }
    let occ_start = if occ.range.start_line == line0 {
        occ.range.start_character
    } else {
        0
    };
    let occ_end = if occ.range.end_line == line0 {
        occ.range.end_character
    } else {
        u32::MAX
    };
    col_ranges.iter().any(|&(cs, ce)| {
        if ce <= cs {
            occ_start <= cs && cs < occ_end
        } else {
            occ_start < ce && cs < occ_end
        }
    })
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
        return hit.line_text.trim_start().to_string();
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
    let trimmed = out.trim_start().to_string();
    out = trimmed;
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
    fn annotates_def_ref_import_scope_and_leaves_docs_plain() {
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
        assert!(matches!(
            report.hits[1].enrichment,
            Some(SearchEnrichment::Import)
        ));
        assert!(matches!(
            report.hits[2].enrichment,
            Some(SearchEnrichment::InScope { .. })
        ));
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
            "grep \"compute\" — 5 matches in 3 files\n  def: fn compute (src/api.ts:1-3)\n\n"
        ));
        assert!(
            rendered.contains("src/api.ts:1: export function compute(limit: number): number {  │ def")
        );
        assert!(rendered.contains("src/caller.ts:1: import { compute } from './api';  │ import\n"));
        assert!(
            rendered.contains("src/caller.ts:3: // compute needs sorted input  │ in fn run\n")
        );
        assert!(rendered.contains("src/caller.ts:4: return compute(1);  │ call · in fn run\n"));
        assert!(rendered.contains("docs/design.md:2: compute is a no-op when idle"));
        assert!(!rendered.contains("id=sym:"));
        assert!(!rendered.contains("unknown"));
        assert!(!rendered.contains("unindexed"));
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
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "other"
        ));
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
        assert!(
            rendered.starts_with(
                "grep \"::new\" — 2 matches in 1 file\n  defs:\n    #1 method AgentSession.new (src/session.rs:3)\n    #2 method Cache.new (src/cache.rs:3)\n\n"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/caller.rs:4: let _a = AgentSession::new();  │ call #1 · in fn make"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/caller.rs:5: let _b = Cache::new();  │ call #2 · in fn make"),
            "{rendered}"
        );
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
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "run"
        ));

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
        let rendered = report.render("greet");
        assert!(rendered.contains("def: fn greet (src/api.ts:1-3)"));
        assert!(rendered.contains("src/caller.ts:4: return greet('x');  │ call · in fn run"));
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
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "outer"
        ));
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

        // Matching `false` on `wrap(inner(), false)` must not be a Ref, only InScope `run`.
        let hits = lines_matching("src/caller.ts", caller, "false");
        let report = index.annotate_search_hits(&hits);
        assert!(matches!(
            report.hits[0].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "run"
        ));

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
    fn resolves_crate_qualified_rust_type_refs_without_use_import() {
        let types = "pub struct RepoIndexCache {\n    count: usize,\n}\n";
        let caller = "pub struct Holder {\n    cache: crate::types::RepoIndexCache,\n}\n";
        let index = make_index(&[
            ("src/types.rs", LanguageId::Rust, types),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let hits = lines_matching("src/caller.rs", caller, "RepoIndexCache");
        let report = index.annotate_search_hits(&hits);
        let target = target_of(&report.hits[0].enrichment);
        assert_eq!(target.file, "src/types.rs");
        assert_eq!(target.qualified_name, "RepoIndexCache");
        let rendered = report.render("RepoIndexCache");
        assert!(rendered.contains("def: struct RepoIndexCache (src/types.rs:1-3)"));
        assert!(rendered.contains("│ type · in struct Holder"));
    }

    #[test]
    fn header_marks_truncation_and_omits_unknown_noise_on_toplevel_and_modules() {
        let src = "// top-level needle comment\nmod tests {\n    const TOP: &str = \"needle\";\n    fn test_one() {\n        let a = \"needle\";\n        let b = \"needle\";\n    }\n}\n";
        let index = make_index(&[("src/lib.rs", LanguageId::Rust, src)]);
        let hits = lines_matching("src/lib.rs", src, "needle");
        let report = index.annotate_search_hits(&hits);

        assert!(report.hits[0].enrichment.is_none());
        assert!(report.hits[1].enrichment.is_none());
        assert!(matches!(
            report.hits[2].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "test_one"
        ));
        assert!(matches!(
            report.hits[3].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "test_one"
        ));

        let rendered = report.render_with_truncation("needle", true);
        assert!(rendered.starts_with("grep \"needle\" — first 4 matches in 1 file (truncated)\n\n"));
        assert!(!rendered.contains("unknown"));
        // `│ in fn test_one` appears consistently on both line 5 and line 6.
        assert_eq!(rendered.matches("│ in fn test_one").count(), 2);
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

    #[test]
    fn hoists_defs_legend_when_local_def_differs_from_ref_target() {
        let openrouter = "pub fn stream() -> i32 {\n  1\n}\n";
        let provider = "use crate::openrouter;\npub fn stream() -> i32 {\n  openrouter::stream()\n}\n";
        let index = make_index(&[
            ("src/openrouter.rs", LanguageId::Rust, openrouter),
            ("src/provider.rs", LanguageId::Rust, provider),
        ]);

        // Scoped only to `src/provider.rs`, matching both local `Def` and external `Ref`.
        let hits = lines_matching("src/provider.rs", provider, "stream");
        let rendered = index.annotate_search_hits(&hits).render("stream");
        assert!(
            rendered.contains(
                "\n  defs:\n    #1 fn stream (src/provider.rs:2-4)\n    #2 fn stream (src/openrouter.rs:1-3)"
            ),
            "{rendered}"
        );
        assert!(rendered.contains("│ def #1"), "{rendered}");
        assert!(
            rendered.contains("│ call #2 · in fn stream"),
            "{rendered}"
        );
    }

    #[test]
    fn hoists_def_and_shows_enclosing_scope_for_unresolved_calls() {
        let provider = "pub struct Kind;\nimpl Kind {\n    pub fn from_str(s: &str) -> Self { let _ = s; Self }\n}\n";
        let caller = "use crate::provider::Kind;\nfn parse() {\n    let _a = Kind::from_str(\"x\");\n}\n";
        let other = "fn parse_other() {\n    let _b = external::from_str(\"y\");\n}\n";
        let index = make_index(&[
            ("src/provider.rs", LanguageId::Rust, provider),
            ("src/caller.rs", LanguageId::Rust, caller),
            ("src/other.rs", LanguageId::Rust, other),
        ]);

        let mut hits = lines_matching("src/caller.rs", caller, "from_str");
        hits.extend(lines_matching("src/other.rs", other, "from_str"));
        let rendered = index.annotate_search_hits(&hits).render("from_str");
        assert!(
            rendered.contains("\n  def: method Kind.from_str (src/provider.rs:3)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("│ call · in fn parse"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/other.rs:2: let _b = external::from_str(\"y\");  │ in fn parse_other"),
            "{rendered}"
        );
    }

    #[test]
    fn hoists_def_when_truncated_and_collapses_single_line_range() {
        let api = "pub struct Item {}\n";
        let caller = "use crate::api::Item;\nfn use_it(_x: Item) {}\n";
        let index = make_index(&[
            ("src/api.rs", LanguageId::Rust, api),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let hits = lines_matching("src/caller.rs", caller, "Item");
        let report = index.annotate_search_hits(&hits);
        let full = report.render_with_truncation("Item", false);
        assert!(full.contains("\n  def: struct Item (src/api.rs:1)"), "{full}");

        let truncated = report.render_with_truncation("Item", true);
        assert!(truncated.contains("\n  def (from shown hits): struct Item (src/api.rs:1)"), "{truncated}");
        assert!(
            truncated.contains("│ type · in fn use_it"),
            "{truncated}"
        );
    }

    #[test]
    fn annotates_unresolved_parameter_type_on_single_line_function_signature() {
        let src = "export function buildFlow(delta: MissingType): number {\n  return 1;\n}\n";
        let index = make_index(&[("src/flow.ts", LanguageId::TypeScript, src)]);

        let hits = lines_matching("src/flow.ts", src, "MissingType");
        let rendered = index.annotate_search_hits(&hits).render("MissingType");
        assert!(
            rendered.contains("src/flow.ts:1: export function buildFlow(delta: MissingType): number {  │ in fn buildFlow"),
            "{rendered}"
        );
    }

    #[test]
    fn scip_disambiguates_same_named_calls_and_enables_hoisting() {
        use crate::boundary::ContentHash;
        use crate::scip::{
            MappedScipSnapshot, ScipDocument, ScipFileSymbols, ScipOccurrence, ScipRange,
            ScipSnapshot, ScipStoredDocument, ScipSymbolInformation,
        };
        use std::collections::HashMap;

        let alpha = "pub fn run() -> i32 {\n    1\n}\n";
        let beta = "pub fn run() -> i32 {\n    2\n}\n";
        let caller = "fn main() {\n    let _a = run();\n}\n";
        let index = make_index(&[
            ("src/alpha.rs", LanguageId::Rust, alpha),
            ("src/beta.rs", LanguageId::Rust, beta),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let beta_sym = "rust-analyzer cargo app 0.1.0 beta/run().";
        let snap = ScipSnapshot {
            metadata: None,
            sources: Vec::new(),
            documents: vec![
                ScipStoredDocument {
                    document: ScipDocument {
                        relative_path: "src/beta.rs".to_string(),
                        language: "rust".to_string(),
                        occurrences: vec![ScipOccurrence {
                            range: ScipRange {
                                start_line: 0,
                                start_character: 7,
                                end_line: 0,
                                end_character: 10,
                            },
                            symbol: beta_sym.to_string(),
                            symbol_roles: 0x1,
                            syntax_kind: 0,
                            enclosing_range: None,
                        }],
                        symbols: vec![ScipSymbolInformation {
                            symbol: beta_sym.to_string(),
                            display_name: Some("run".to_string()),
                            ..Default::default()
                        }],
                        position_encoding: 0,
                    },
                    content_hash: ContentHash::hash_bytes(beta.as_bytes()).0,
                },
                ScipStoredDocument {
                    document: ScipDocument {
                        relative_path: "src/caller.rs".to_string(),
                        language: "rust".to_string(),
                        occurrences: vec![ScipOccurrence {
                            range: ScipRange {
                                start_line: 1,
                                start_character: 13,
                                end_line: 1,
                                end_character: 16,
                            },
                            symbol: beta_sym.to_string(),
                            symbol_roles: 0,
                            syntax_kind: 0,
                            enclosing_range: None,
                        }],
                        symbols: Vec::new(),
                        position_encoding: 0,
                    },
                    content_hash: ContentHash::hash_bytes(caller.as_bytes()).0,
                },
            ],
            external_symbols: Vec::new(),
        };

        let mut files = HashMap::new();
        for (path, src) in [
            ("src/alpha.rs", alpha),
            ("src/beta.rs", beta),
            ("src/caller.rs", caller),
        ] {
            let f = index.indexed_file_by_path(path).unwrap();
            files.insert(
                path.to_string(),
                ScipFileSymbols {
                    symbols: f.symbols.clone(),
                    content_hash: Some(ContentHash::hash_bytes(src.as_bytes())),
                },
            );
        }
        let mapped = MappedScipSnapshot::map(&snap, &files);

        // Without SCIP, unqualified `run()` is ambiguous.
        let hits = lines_matching("src/caller.rs", caller, "run");
        let plain = index.annotate_search_hits(&hits);
        assert!(plain.hits[0].has_unresolved_ref);

        // With SCIP, `run()` resolves precisely to `src/beta.rs:1` and clears unresolved flag.
        let semantic =
            index.annotate_search_hits_with_semantic(&hits, &HashSet::new(), Some(&mapped));
        assert!(!semantic.hits[0].has_unresolved_ref);
        assert!(matches!(
            semantic.hits[0].enrichment,
            Some(SearchEnrichment::Ref { ref target, .. }) if target.file == "src/beta.rs"
        ));
        let rendered = semantic.render("run");
        assert!(rendered.contains("src/beta.rs:1"), "{rendered}");
    }

    #[test]
    fn scip_non_workspace_symbol_suppresses_heuristic_ref_match() {
        use crate::boundary::ContentHash;
        use crate::scip::{
            MappedScipSnapshot, ScipDocument, ScipFileSymbols, ScipOccurrence, ScipRange,
            ScipSnapshot, ScipStoredDocument,
        };
        use std::collections::HashMap;

        let local_def = "pub fn parse() -> i32 {\n    1\n}\n";
        let caller = "fn main() {\n    let _a = parse();\n}\n";
        let index = make_index(&[
            ("src/local.rs", LanguageId::Rust, local_def),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let snap = ScipSnapshot {
            metadata: None,
            sources: Vec::new(),
            documents: vec![ScipStoredDocument {
                document: ScipDocument {
                    relative_path: "src/caller.rs".to_string(),
                    language: "rust".to_string(),
                    occurrences: vec![ScipOccurrence {
                        range: ScipRange {
                            start_line: 1,
                            start_character: 13,
                            end_line: 1,
                            end_character: 18,
                        },
                        symbol: "rust-analyzer cargo ext 1.0.0 parse().".to_string(),
                        symbol_roles: 0,
                        syntax_kind: 0,
                        enclosing_range: None,
                    }],
                    symbols: Vec::new(),
                    position_encoding: 0,
                },
                content_hash: ContentHash::hash_bytes(caller.as_bytes()).0,
            }],
            external_symbols: Vec::new(),
        };
        let mut files = HashMap::new();
        for (path, src) in [("src/local.rs", local_def), ("src/caller.rs", caller)] {
            let f = index.indexed_file_by_path(path).unwrap();
            files.insert(
                path.to_string(),
                ScipFileSymbols {
                    symbols: f.symbols.clone(),
                    content_hash: Some(ContentHash::hash_bytes(src.as_bytes())),
                },
            );
        }
        let mapped = MappedScipSnapshot::map(&snap, &files);

        let hits = lines_matching("src/caller.rs", caller, "parse");
        let semantic =
            index.annotate_search_hits_with_semantic(&hits, &HashSet::new(), Some(&mapped));
        assert!(!semantic.hits[0].has_unresolved_ref);
        assert!(matches!(
            semantic.hits[0].enrichment,
            Some(SearchEnrichment::InScope { ref enclosing }) if enclosing.qualified_name == "main"
        ));
    }

    #[test]
    fn scip_stale_file_falls_back_to_tree_sitter() {
        use crate::boundary::ContentHash;
        use crate::scip::{
            MappedScipSnapshot, ScipDocument, ScipFileSymbols, ScipOccurrence, ScipRange,
            ScipSnapshot, ScipStoredDocument,
        };
        use std::collections::HashMap;

        let def = "pub fn unique_target() -> i32 {\n    1\n}\n";
        let caller = "use crate::def::unique_target;\nfn main() {\n    let _a = unique_target();\n}\n";
        let index = make_index(&[
            ("src/def.rs", LanguageId::Rust, def),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);

        let snap = ScipSnapshot {
            metadata: None,
            sources: Vec::new(),
            documents: vec![ScipStoredDocument {
                document: ScipDocument {
                    relative_path: "src/caller.rs".to_string(),
                    language: "rust".to_string(),
                    occurrences: vec![ScipOccurrence {
                        range: ScipRange {
                            start_line: 1,
                            start_character: 13,
                            end_line: 1,
                            end_character: 26,
                        },
                        symbol: "rust-analyzer cargo ext 1.0.0 unique_target().".to_string(),
                        symbol_roles: 0,
                        syntax_kind: 0,
                        enclosing_range: None,
                    }],
                    symbols: Vec::new(),
                    position_encoding: 0,
                },
                // Mismatched hash marks document stale.
                content_hash: [0xAB; 32],
            }],
            external_symbols: Vec::new(),
        };
        let mut files = HashMap::new();
        for (path, src) in [("src/def.rs", def), ("src/caller.rs", caller)] {
            let f = index.indexed_file_by_path(path).unwrap();
            files.insert(
                path.to_string(),
                ScipFileSymbols {
                    symbols: f.symbols.clone(),
                    content_hash: Some(ContentHash::hash_bytes(src.as_bytes())),
                },
            );
        }
        let mapped = MappedScipSnapshot::map(&snap, &files);
        assert!(mapped.stale_files.contains("src/caller.rs"));

        let hits = lines_matching("src/caller.rs", caller, "unique_target");
        let call_hit = vec![hits[1].clone()];
        let semantic =
            index.annotate_search_hits_with_semantic(&call_hit, &HashSet::new(), Some(&mapped));
        assert!(matches!(
            semantic.hits[0].enrichment,
            Some(SearchEnrichment::Ref { ref target, .. }) if target.file == "src/def.rs"
        ));
    }

    #[test]
    fn classifies_comments_and_strings_on_ambiguous_hits() {
        let ts_src = [
            "// top-level needle",
            "export function demo(needle: number): string {",
            "  // inner needle comment",
            "  const a = \"needle\";",
            "  const b = `prefix ${needle}`;",
            "  const c = \"needle\"; // needle",
            "  return a + b + c;",
            "}",
            "",
        ]
        .join("\n");
        let index = make_index(&[("src/demo.ts", LanguageId::TypeScript, &ts_src)]);
        let mut hits = Vec::new();
        let mut offset = 0usize;
        for (idx, chunk) in ts_src.split_inclusive('\n').enumerate() {
            let line_start = offset;
            offset += chunk.len();
            let line = chunk.strip_suffix('\n').unwrap_or(chunk);
            let match_ranges: Vec<(usize, usize)> = line
                .match_indices("needle")
                .map(|(col, m)| (line_start + col, line_start + col + m.len()))
                .collect();
            if !match_ranges.is_empty() {
                hits.push(SearchHit {
                    path: "src/demo.ts".to_string(),
                    line: idx + 1,
                    line_byte_start: line_start,
                    line_byte_end: offset,
                    line_text: line.to_string(),
                    match_ranges,
                });
            }
        }
        let mut report = index.annotate_search_hits(&hits);
        report.classify_syntax_with(|path| {
            (path == "src/demo.ts").then(|| ts_src.as_bytes().to_vec())
        });
        let rendered = report.render("needle");

        assert!(
            rendered.contains("src/demo.ts:1: // top-level needle  │ comment\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/demo.ts:3: // inner needle comment  │ comment · in fn demo\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/demo.ts:4: const a = \"needle\";  │ string · in fn demo\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/demo.ts:5: const b = `prefix ${needle}`;  │ in fn demo\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/demo.ts:6: const c = \"needle\"; // needle  │ in fn demo"),
            "{rendered}"
        );
    }

    #[test]
    fn resolves_qualified_static_call_receiver_and_omits_redundant_def_range_when_hoisted() {
        let model = "pub struct Report {}\nimpl Report {\n    pub fn empty() -> Self { Self {} }\n}\n";
        let caller = "use crate::model::Report;\npub fn make() -> Report {\n    Report::empty()\n}\n";
        let index = make_index(&[
            ("src/model.rs", LanguageId::Rust, model),
            ("src/caller.rs", LanguageId::Rust, caller),
        ]);
        let mut hits = lines_matching("src/model.rs", model, "Report");
        hits.extend(lines_matching("src/caller.rs", caller, "Report"));
        let rendered = index.annotate_search_hits(&hits).render("Report");

        assert!(
            rendered.contains("\n  def: struct Report (src/model.rs:1)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/model.rs:1: pub struct Report {}  │ def\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("src/caller.rs:3: Report::empty()  │ type · in fn make"),
            "{rendered}"
        );
    }
}
