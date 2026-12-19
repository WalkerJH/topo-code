use super::adapters::{adapter_for_pack, adapter_for_path};
use super::manager::{LspManager, LspPositionResult, LspServerState, LspSession, SessionKey};
use super::protocol::{LspDiagnostic, LspLocation, lsp_position_to_byte};
use change_analysis::{
    SemanticResolution, apply_semantic_resolution, finalize_delta_facts,
    unchanged_candidate_files,
};
use change_model::{
    Diagnostic, DiagnosticSeverity, EdgeChange, EdgeDelta, EdgeKind, NodeDelta, NodeKind, NodeRole,
    RecommendedView, Resolution, SourceSpan, SystemDelta, Visibility,
};
use code_analysis::boundary::ContentHash;
use code_analysis::index::RepoIndex;
use code_analysis::search::{
    AnnotatedSearchHit, SearchDiagnostic, SearchEnrichment, SearchHit, SearchRefKind, SearchReport,
    SearchSymbol,
};
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

#[derive(Debug, Clone)]
pub struct SymbolSpan {
    pub id: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: NodeKind,
    pub subkind: Option<String>,
    pub visibility: Visibility,
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// File-relative byte span of the declaration identifier itself.
    pub name_start_byte: usize,
    pub name_end_byte: usize,
    pub signature_text: String,
}

impl SymbolSpan {
    pub fn source_span(&self) -> SourceSpan {
        SourceSpan {
            file: self.file.clone(),
            start_line: self.start_line,
            end_line: self.end_line,
            start_byte: self.start_byte,
            end_byte: self.end_byte,
        }
    }

    pub fn search_symbol(&self) -> SearchSymbol {
        let signature = self
            .signature_text
            .trim()
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        SearchSymbol {
            id: self.id.clone(),
            file: self.file.clone(),
            kind: self.kind,
            subkind: self.subkind.clone(),
            qualified_name: self.qualified_name.clone(),
            visibility: self.visibility,
            start_line: self.start_line,
            end_line: self.end_line,
            signature,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CallSite {
    pub callee: String,
    pub qualifier: Option<String>,
    pub byte_offset: usize,
    pub enclosing_symbol: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TypeRefSite {
    pub type_name: String,
    pub byte_offset: usize,
    pub enclosing_symbol: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FileSemanticIndex {
    pub symbols: Vec<SymbolSpan>,
    pub calls: Vec<CallSite>,
    pub type_refs: Vec<TypeRefSite>,
    pub import_spans: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Default)]
pub struct SemanticIndexSnapshot {
    pub repo_root: std::path::PathBuf,
    pub files: HashMap<String, FileSemanticIndex>,
}

impl SemanticIndexSnapshot {
    pub fn from_repo_index(repo: &Path, index: &RepoIndex) -> Self {
        let mut files = HashMap::new();
        for file in &index.files {
            let symbols = file
                .symbols
                .iter()
                .map(|sym| SymbolSpan {
                    id: sym.canonical_id(),
                    name: sym.name.clone(),
                    qualified_name: sym.qualified_name.clone(),
                    kind: sym.kind,
                    subkind: sym.subkind.clone(),
                    visibility: sym.visibility,
                    file: sym.file.clone(),
                    start_line: sym.span.start_line,
                    end_line: sym.span.end_line,
                    start_byte: sym.span.start_byte,
                    end_byte: sym.span.end_byte,
                    name_start_byte: sym.name_span.start_byte,
                    name_end_byte: sym.name_span.end_byte,
                    signature_text: sym.signature_text.clone(),
                })
                .collect();
            let calls = file
                .calls
                .iter()
                .map(|call| CallSite {
                    callee: call.callee.clone(),
                    qualifier: call.qualifier.clone(),
                    byte_offset: call.byte_offset,
                    enclosing_symbol: call.enclosing_symbol.clone(),
                })
                .collect();
            let type_refs = file
                .type_refs
                .iter()
                .map(|tref| TypeRefSite {
                    type_name: tref.type_name.clone(),
                    byte_offset: tref.byte_offset,
                    enclosing_symbol: tref.enclosing_symbol.clone(),
                })
                .collect();
            let import_spans = file
                .imports
                .iter()
                .map(|imp| (imp.span.start_byte, imp.span.end_byte))
                .collect();
            files.insert(
                file.path.clone(),
                FileSemanticIndex {
                    symbols,
                    calls,
                    type_refs,
                    import_spans,
                },
            );
        }
        Self {
            repo_root: repo.to_path_buf(),
            files,
        }
    }

    pub fn symbol_by_id(&self, id: &str) -> Option<&SymbolSpan> {
        self.files
            .values()
            .flat_map(|file| file.symbols.iter())
            .find(|sym| sym.id == id)
    }

    pub fn symbol_at_byte(&self, file: &str, byte: usize) -> Option<&SymbolSpan> {
        let file_idx = self.files.get(file)?;
        let mut candidates: Vec<&SymbolSpan> = file_idx
            .symbols
            .iter()
            .filter(|sym| sym.start_byte <= byte && byte < sym.end_byte.max(sym.start_byte + 1))
            .collect();
        candidates.sort_by_key(|sym| sym.end_byte.saturating_sub(sym.start_byte));
        candidates.first().copied()
    }

    pub fn symbol_covering_line(&self, file: &str, line_1based: usize) -> Option<&SymbolSpan> {
        let file_idx = self.files.get(file)?;
        let mut candidates: Vec<&SymbolSpan> = file_idx
            .symbols
            .iter()
            .filter(|sym| sym.start_line <= line_1based && line_1based <= sym.end_line)
            .collect();
        candidates.sort_by_key(|sym| sym.end_line.saturating_sub(sym.start_line));
        candidates.first().copied()
    }

    pub fn symbol_at_lsp_location(
        &self,
        location: &LspLocation,
        utf8: bool,
        sources: &mut HashMap<String, Option<String>>,
    ) -> Option<&SymbolSpan> {
        let source = load_source(sources, &self.repo_root, &location.file)?;
        let byte = lsp_position_to_byte(
            &source,
            location.range.start_line,
            location.range.start_character,
            utf8,
        );
        if let Some(sym) = self.symbol_at_byte(&location.file, byte) {
            return Some(sym);
        }
        self.symbol_covering_line(&location.file, location.range.start_line as usize + 1)
    }

    pub fn symbol_at_hit(&self, hit: &SearchHit) -> Option<&SymbolSpan> {
        let byte = hit
            .match_ranges
            .first()
            .map(|&(start, _)| start)
            .unwrap_or(hit.line_byte_start);
        self.symbol_at_byte(&hit.path, byte)
    }

}

fn load_source(
    sources: &mut HashMap<String, Option<String>>,
    repo: &Path,
    file: &str,
) -> Option<String> {
    let abs = repo.join(file);
    let key = abs.to_string_lossy().to_string();
    if !sources.contains_key(&key) {
        let content = std::fs::read_to_string(&abs).ok();
        sources.insert(key.clone(), content);
    }
    sources.get(&key).and_then(|s| s.clone())
}

fn source_line_and_char(source: &str, byte: usize, utf8: bool) -> (u32, u32) {
    let mut clamped = byte.min(source.len());
    while clamped > 0 && !source.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let before = &source[..clamped];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let line_slice = &source[line_start..clamped];
    let character = if utf8 {
        line_slice.len() as u32
    } else {
        line_slice.chars().map(|c| c.len_utf16() as u32).sum()
    };
    (line, character)
}

pub(crate) fn byte_to_lsp_position(source: &str, byte: usize, utf8: bool) -> (u32, u32) {
    source_line_and_char(source, byte, utf8)
}

fn change_model_range(range: super::protocol::LspRange) -> (usize, usize, usize, usize) {
    (
        range.start_line as usize + 1,
        range.start_character as usize,
        range.end_line as usize + 1,
        range.end_character as usize,
    )
}

fn change_severity(severity: u8) -> DiagnosticSeverity {
    match severity {
        2 => DiagnosticSeverity::Warning,
        3 => DiagnosticSeverity::Information,
        4 => DiagnosticSeverity::Hint,
        _ => DiagnosticSeverity::Error,
    }
}

pub fn diagnostics_to_model(diagnostics: &[LspDiagnostic]) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = diagnostics
        .iter()
        .map(|diag| {
            let (start_line, start_column, end_line, end_column) =
                change_model_range(diag.range);
            Diagnostic {
                file: diag.file.clone(),
                start_line,
                start_column,
                end_line,
                end_column,
                severity: change_severity(diag.severity),
                message: diag.message.clone(),
                source: diag.source.clone(),
                code: diag.code.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.start_column.cmp(&b.start_column))
            .then_with(|| a.message.cmp(&b.message))
    });
    out.dedup_by(|a, b| a == b);
    out
}

#[derive(Debug, Clone)]
pub struct ChangedSymbolSite {
    pub id: String,
    pub name: String,
    pub file: String,
    /// File-relative byte offset of the symbol declaration name.
    pub byte_offset: usize,
}

#[derive(Debug, Clone)]
pub struct OutgoingSite {
    pub file: String,
    pub byte_offset: usize,
    pub from_id: String,
    pub kind: EdgeKind,
}

#[derive(Debug, Clone, Default)]
pub struct LspSemanticRequest {
    pub changed_files: HashSet<String>,
    pub changed_symbols: Vec<ChangedSymbolSite>,
    pub outgoing_sites: Vec<OutgoingSite>,
    pub candidate_caller_files: Vec<String>,
    pub file_hashes: HashMap<String, String>,
    pub snapshot: SemanticIndexSnapshot,
}

#[derive(Debug, Clone, Default)]
pub struct CachedFileSemantic {
    pub edges: Vec<EdgeDelta>,
    pub language_keys: BTreeSet<String>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct LspSemanticOutcome {
    pub resolution: SemanticResolution,
    pub context_nodes: Vec<NodeDelta>,
    pub diagnostics: Vec<Diagnostic>,
    pub state: LspServerState,
    pub note: Option<String>,
}

impl LspSemanticOutcome {
    pub fn apply_to_delta(&self, delta: &mut SystemDelta) {
        let mut existing: HashSet<String> =
            delta.nodes.iter().map(|node| node.id.clone()).collect();
        let mut next_ctx = delta
            .nodes
            .iter()
            .filter_map(|node| {
                node.handle
                    .strip_prefix("ctx")
                    .and_then(|rest| rest.parse::<usize>().ok())
            })
            .max()
            .unwrap_or(0)
            + 1;
        let mut context_nodes: Vec<NodeDelta> = Vec::new();
        for node in &self.context_nodes {
            if existing.insert(node.id.clone()) {
                let mut node = node.clone();
                node.handle = format!("ctx{next_ctx}");
                next_ctx += 1;
                context_nodes.push(node);
            }
        }
        delta.nodes.extend(context_nodes);
        apply_semantic_resolution(&self.resolution, delta);
        if !self.diagnostics.is_empty() {
            let mut merged = delta.diagnostics.clone();
            for diag in &self.diagnostics {
                if !merged.contains(diag) {
                    merged.push(diag.clone());
                }
            }
            merged.sort_by(|a, b| {
                a.file
                    .cmp(&b.file)
                    .then_with(|| a.start_line.cmp(&b.start_line))
                    .then_with(|| a.start_column.cmp(&b.start_column))
                    .then_with(|| a.message.cmp(&b.message))
            });
            merged.dedup();
            delta.diagnostics = merged;
        }
        finalize_delta_facts(delta);
    }
}

/// Snapshots only the small query inputs required for semantic enrichment from the locked index.
pub fn build_semantic_request(
    repo: &Path,
    index: &RepoIndex,
    delta: &SystemDelta,
) -> LspSemanticRequest {
    let snapshot = SemanticIndexSnapshot::from_repo_index(repo, index);
    let mut changed_ids: HashSet<String> = HashSet::new();
    let mut changed_files: HashSet<String> = HashSet::new();
    for node in &delta.nodes {
        if node.role != NodeRole::Changed {
            continue;
        }
        changed_ids.insert(node.id.clone());
        if let Some(span) = &node.after_span {
            changed_files.insert(span.file.clone());
        }
        if let Some(span) = &node.before_span {
            changed_files.insert(span.file.clone());
        }
    }
    for file in &delta.files {
        changed_files.insert(file.file.clone());
    }
    for hunk in &delta.unmapped_hunks {
        changed_files.insert(hunk.file.clone());
    }

    let mut sources: HashMap<String, Option<String>> = HashMap::new();
    let mut changed_symbols = Vec::new();
    for node in &delta.nodes {
        if node.role != NodeRole::Changed {
            continue;
        }
        let Some(span) = node.after_span.as_ref().or(node.before_span.as_ref()) else {
            continue;
        };
        let file = span.file.clone();
        let Some(source) = load_source(&mut sources, repo, &file) else {
            continue;
        };
        let symbol = snapshot.symbol_by_id(&node.id);
        let byte_offset = if let Some(sym) = symbol {
            // Prefer the tree-sitter declaration-name identifier span; scanning the whole
            // symbol slice for the name can hit a docstring/comment or the symbol body.
            let name_start = sym.name_start_byte.min(source.len());
            let name_end = sym.name_end_byte.min(source.len());
            if name_start < name_end {
                name_start
            } else {
                sym.start_byte.min(source.len())
            }
        } else {
            span.start_byte.min(source.len())
        };
        changed_symbols.push(ChangedSymbolSite {
            id: node.id.clone(),
            name: node.name.clone(),
            file,
            byte_offset,
        });
    }

    let mut outgoing_sites = Vec::new();
    for file in &changed_files {
        let Some(file_idx) = snapshot.files.get(file) else {
            continue;
        };
        for call in &file_idx.calls {
            let Some(from_id) = call.enclosing_symbol.as_ref() else {
                continue;
            };
            if !changed_ids.contains(from_id) {
                continue;
            }
            outgoing_sites.push(OutgoingSite {
                file: file.clone(),
                byte_offset: call.byte_offset,
                from_id: from_id.clone(),
                kind: EdgeKind::Calls,
            });
        }
        for tref in &file_idx.type_refs {
            let Some(from_id) = tref.enclosing_symbol.as_ref() else {
                continue;
            };
            if !changed_ids.contains(from_id) {
                continue;
            }
            outgoing_sites.push(OutgoingSite {
                file: file.clone(),
                byte_offset: tref.byte_offset,
                from_id: from_id.clone(),
                kind: EdgeKind::ReferencesType,
            });
        }
    }

    let candidate_caller_files: Vec<String> =
        unchanged_candidate_files(index, delta).into_iter().collect();

    let mut file_hashes = HashMap::new();
    for file in &changed_files {
        if let Some(source) = load_source(&mut sources, repo, file) {
            file_hashes.insert(
                file.clone(),
                ContentHash::hash_bytes(source.as_bytes()).to_hex(),
            );
        }
    }

    LspSemanticRequest {
        changed_files,
        changed_symbols,
        outgoing_sites,
        candidate_caller_files,
        file_hashes,
        snapshot,
    }
}

fn symbol_to_context_node(sym: &SymbolSpan) -> NodeDelta {
    NodeDelta {
        handle: String::new(),
        id: sym.id.clone(),
        kind: sym.kind,
        subkind: sym.subkind.clone(),
        name: sym.name.clone(),
        qualified_name: sym.qualified_name.clone(),
        visibility: sym.visibility,
        role: NodeRole::Context,
        ops: Vec::new(),
        signals: Vec::new(),
        related_symbols: Vec::new(),
        cross_refs: Vec::new(),
        preservation_ratio: None,
        fragmentation: None,
        recommended_view: RecommendedView::Collapsed,
        before_span: Some(sym.source_span()),
        after_span: Some(sym.source_span()),
        structural_hunks: None,
        text_diff: None,
    }
}

fn pack_language_key(pack_id: &str) -> Option<&'static str> {
    adapter_for_pack(pack_id).map(|adapter| adapter.language_key())
}

/// Maps a byte offset in `file` to an LSP position using the session's position encoding.
fn position_for_byte(
    repo: &Path,
    file: &str,
    byte: usize,
    utf8: bool,
    sources: &mut HashMap<String, Option<String>>,
) -> Option<(u32, u32)> {
    let source = load_source(sources, repo, file)?;
    Some(byte_to_lsp_position(&source, byte, utf8))
}

fn classify_reference_kind(
    snapshot: &SemanticIndexSnapshot,
    location: &LspLocation,
    target: Option<&SymbolSpan>,
    repo: &Path,
    utf8: bool,
    sources: &mut HashMap<String, Option<String>>,
) -> EdgeKind {
    let Some(source) = load_source(sources, repo, &location.file) else {
        return target
            .filter(|sym| matches!(sym.kind, NodeKind::Type | NodeKind::Class))
            .map(|_| EdgeKind::ReferencesType)
            .unwrap_or(EdgeKind::Calls);
    };
    let byte = lsp_position_to_byte(
        &source,
        location.range.start_line,
        location.range.start_character,
        utf8,
    );
    if let Some(file_idx) = snapshot.files.get(&location.file) {
        if file_idx.calls.iter().any(|call| {
            byte >= call.byte_offset
                && byte <= call.byte_offset + call.callee.len() + call.qualifier.as_deref().map(|q| q.len() + 2).unwrap_or(0)
        }) {
            return EdgeKind::Calls;
        }
        if file_idx
            .import_spans
            .iter()
            .any(|&(start, end)| start <= byte && byte <= end)
        {
            return EdgeKind::Imports;
        }
    }
    let line = source_line_at_byte(&source, byte);
    let trimmed = line.trim_start();
    let is_impl_site = line.contains("implements")
        || line.contains("extends")
        || trimmed.starts_with("impl ")
        || trimmed.starts_with("impl<");
    if is_impl_site
        && target.is_some_and(|sym| matches!(sym.kind, NodeKind::Type | NodeKind::Class | NodeKind::Macro))
    {
        return EdgeKind::Implements;
    }
    if let Some(file_idx) = snapshot.files.get(&location.file)
        && file_idx.type_refs.iter().any(|tref| {
            byte >= tref.byte_offset && byte <= tref.byte_offset + tref.type_name.len()
        })
    {
        return EdgeKind::ReferencesType;
    }
    target
        .filter(|sym| matches!(sym.kind, NodeKind::Type | NodeKind::Class))
        .map(|_| EdgeKind::ReferencesType)
        .unwrap_or(EdgeKind::Calls)
}

fn source_line_at_byte(source: &str, byte: usize) -> &str {
    let clamped = byte.min(source.len());
    let start = source[..clamped].rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let end = source[clamped..]
        .find('\n')
        .map(|idx| clamped + idx)
        .unwrap_or(source.len());
    &source[start..end]
}

fn references_params(repo: &Path, file: &str, position: (u32, u32), include_declaration: bool) -> serde_json::Value {
    let uri = super::protocol::path_to_uri(&repo.join(file));
    json!({
        "textDocument": { "uri": uri },
        "position": { "line": position.0, "character": position.1 },
        "context": { "includeDeclaration": include_declaration },
    })
}

fn definition_params(repo: &Path, file: &str, position: (u32, u32)) -> serde_json::Value {
    let uri = super::protocol::path_to_uri(&repo.join(file));
    json!({
        "textDocument": { "uri": uri },
        "position": { "line": position.0, "character": position.1 },
    })
}

impl LspManager {
    fn ready_session_for_key(&self, key: &SessionKey) -> Option<std::sync::Arc<super::manager::LspSession>> {
        self.session_for_key(key).filter(|session| session.is_ready())
    }

    fn session_for_request_file(
        &self,
        repo: &Path,
        file: &str,
    ) -> Option<std::sync::Arc<super::manager::LspSession>> {
        let canonical = Self::canonical_repo(repo);
        let target = Self::target_for_file(&canonical, file)?;
        let key = Self::key_for(&canonical, &target);
        self.ready_session_for_key(&key)
    }

    /// Builds an LSP-backed semantic resolution and target-wide diagnostics for `request`.
    /// Never blocks on a cold server: if no session is ready it triggers a lazy start and
    /// returns an empty/fallback outcome immediately.
    pub async fn semantic_enrichment(
        self: &std::sync::Arc<Self>,
        repo: &Path,
        request: &LspSemanticRequest,
        timeout: Duration,
    ) -> LspSemanticOutcome {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let deadline = Instant::now() + timeout;
        let mut ready_by_file: HashMap<String, Option<std::sync::Arc<super::manager::LspSession>>> =
            HashMap::new();
        let mut any_ready = false;
        for file in &request.changed_files {
            let session = self.session_for_request_file(&canonical, file);
            if session.is_some() {
                any_ready = true;
            } else {
                self.spawn_start_for_file(&canonical, file);
            }
            ready_by_file.insert(file.clone(), session);
        }
        if !any_ready {
            let (state, error) = self.repo_readiness(&canonical);
            let diagnostics = diagnostics_to_model(&self.diagnostics_for_repo(&canonical));
            let note = match state {
                LspServerState::Stopped => Some("LSP not configured; using tree-sitter".to_string()),
                LspServerState::Error => {
                    Some(format!(
                        "LSP error{}; using tree-sitter",
                        error.map(|e| format!(": {e}")).unwrap_or_default()
                    ))
                }
                _ => Some("LSP warming up; using tree-sitter".to_string()),
            };
            return LspSemanticOutcome {
                resolution: SemanticResolution::default(),
                context_nodes: Vec::new(),
                diagnostics,
                state,
                note,
            };
        }

        let mut resolution = SemanticResolution::default();
        let mut edges_by_file: HashMap<String, Vec<EdgeDelta>> = HashMap::new();
        let mut language_keys_by_file: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut context_nodes: HashMap<String, NodeDelta> = HashMap::new();
        let mut sources: HashMap<String, Option<String>> = HashMap::new();
        let mut queried_langs: BTreeSet<String> = BTreeSet::new();
        let mut truncated = false;

        // Reuse per-changed-file semantic results when content hashes match.
        let mut cache_hits: HashSet<String> = HashSet::new();
        let mut cacheable_files = 0usize;
        let mut all_cached = true;
        for file in &request.changed_files {
            let Some(hash) = request.file_hashes.get(file) else {
                all_cached = false;
                continue;
            };
            let Some(session) = ready_by_file.get(file).and_then(|s| s.as_ref()) else {
                all_cached = false;
                continue;
            };
            cacheable_files += 1;
            let pack_id = session.key().pack_id.clone();
            let cache_key = (
                format!("{}/{}", canonical.to_string_lossy(), file),
                hash.clone(),
                pack_id,
            );
            let cached = self
                .file_cache
                .lock()
                .ok()
                .and_then(|cache| cache.get(&cache_key).cloned());
            if let Some(cached) = cached {
                cache_hits.insert(file.clone());
                edges_by_file
                    .entry(file.clone())
                    .or_default()
                    .extend(cached.edges.clone());
                resolution.exact_keys.extend(cached.edges.iter().map(|e| {
                    (e.from.clone(), e.to.clone(), e.kind)
                }));
                resolution.edges.extend(cached.edges);
                if !cached.language_keys.is_empty() {
                    let entry = language_keys_by_file.entry(file.clone()).or_default();
                    entry.extend(cached.language_keys.iter().cloned());
                    queried_langs.extend(cached.language_keys);
                }
            } else {
                all_cached = false;
            }
        }

        let changed_ids: HashSet<String> = request
            .changed_symbols
            .iter()
            .map(|site| site.id.clone())
            .collect();
        let mut per_file_new_edges: HashMap<String, Vec<EdgeDelta>> = HashMap::new();
        let mut per_file_lang: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut synced_documents: HashMap<String, bool> = HashMap::new();

        // Incoming references for changed symbols.
        for site in &request.changed_symbols {
            if cache_hits.contains(&site.file) {
                continue;
            }
            if Instant::now() >= deadline {
                truncated = true;
                break;
            }
            let Some(session) = ready_by_file.get(&site.file).and_then(|s| s.as_ref()) else {
                continue;
            };
            if !ensure_document_once(session, &site.file, &mut synced_documents).await {
                continue;
            }
            let utf8 = session.position_encoding();
            let Some(position) =
                position_for_byte(&canonical, &site.file, site.byte_offset, utf8, &mut sources)
            else {
                continue;
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                truncated = true;
                break;
            }
            let params = references_params(&canonical, &site.file, position, false);
            let responded;
            let location_values = match session
                .request("textDocument/references", params, remaining)
                .await
            {
                Ok(value) => {
                    responded = true;
                    super::protocol::locations_from_value(&canonical, &value)
                }
                Err(_) => {
                    responded = false;
                    if Instant::now() >= deadline {
                        truncated = true;
                    }
                    Vec::new()
                }
            };

            let mut call_hierarchy_hits: Vec<LspLocation> = Vec::new();
            if session.supports_call_hierarchy()
                && Instant::now() < deadline
                && !location_values.is_empty()
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let uri = super::protocol::path_to_uri(&canonical.join(&site.file));
                let params = json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": position.0, "character": position.1 },
                });
                if let Ok(prepared) = session
                    .request("textDocument/prepareCallHierarchy", params, remaining)
                    .await
                    && let Some(first) = prepared.as_array().and_then(|a| a.first()).cloned()
                {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !remaining.is_zero()
                        && let Ok(calls) = session
                            .request(
                                "callHierarchy/incomingCalls",
                                json!({ "item": first }),
                                remaining,
                            )
                            .await
                        && let Some(items) = calls.as_array()
                    {
                        for item in items {
                            if let Some(from) = item.get("from")
                                && let Some(location) =
                                    super::protocol::value_to_location(&canonical, from)
                            {
                                call_hierarchy_hits.push(location);
                            }
                        }
                    }
                }
            }

            let target_symbol = request.snapshot.symbol_by_id(&site.id);
            let mut seen_callers: HashSet<(String, EdgeKind)> = HashSet::new();
            for location in call_hierarchy_hits
                .iter()
                .map(|loc| (loc, Some(EdgeKind::Calls)))
                .chain(location_values.iter().map(|loc| (loc, None)))
            {
                let (location, forced_kind) = location;
                let caller_kind = forced_kind.unwrap_or_else(|| {
                    classify_reference_kind(
                        &request.snapshot,
                        location,
                        target_symbol,
                        &canonical,
                        utf8,
                        &mut sources,
                    )
                });
                let caller = request
                    .snapshot
                    .symbol_at_lsp_location(location, utf8, &mut sources)
                    .cloned();
                let Some(caller) = caller else {
                    continue;
                };
                if caller.id == site.id {
                    continue;
                }
                if !seen_callers.insert((caller.id.clone(), caller_kind)) {
                    continue;
                }
                let change = if request.changed_files.contains(&caller.file) {
                    if changed_ids.contains(&caller.id) {
                        EdgeChange::Added
                    } else {
                        EdgeChange::UnchangedImpacted
                    }
                } else {
                    EdgeChange::UnchangedImpacted
                };
                let edge = EdgeDelta {
                    from: caller.id.clone(),
                    to: site.id.clone(),
                    kind: caller_kind,
                    change,
                    resolution: Resolution::Exact,
                };
                per_file_new_edges
                    .entry(site.file.clone())
                    .or_default()
                    .push(edge.clone());
                if let Some(key) = pack_language_key(&session.key().pack_id) {
                    per_file_lang
                        .entry(site.file.clone())
                        .or_default()
                        .insert(key.to_string());
                }
                if !changed_ids.contains(&caller.id) {
                    context_nodes
                        .entry(caller.id.clone())
                        .or_insert_with(|| symbol_to_context_node(&caller));
                }
            }
            if responded
                && let Some(key) = pack_language_key(&session.key().pack_id)
            {
                per_file_lang
                    .entry(site.file.clone())
                    .or_default()
                    .insert(key.to_string());
                queried_langs.insert(key.to_string());
            }
        }

        // Outgoing call/type-reference edges from changed symbols via definition queries.
        for site in &request.outgoing_sites {
            if Instant::now() >= deadline {
                truncated = true;
                break;
            }
            if cache_hits.contains(&site.file) {
                continue;
            }
            let Some(session) = ready_by_file.get(&site.file).and_then(|s| s.as_ref()) else {
                continue;
            };
            if !ensure_document_once(session, &site.file, &mut synced_documents).await {
                continue;
            }
            let utf8 = session.position_encoding();
            let Some(position) =
                position_for_byte(&canonical, &site.file, site.byte_offset, utf8, &mut sources)
            else {
                continue;
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                truncated = true;
                break;
            }
            let params = definition_params(&canonical, &site.file, position);
            let value = match session
                .request("textDocument/definition", params, remaining)
                .await
            {
                Ok(value) => value,
                Err(_) => {
                    if Instant::now() >= deadline {
                        truncated = true;
                    }
                    continue;
                }
            };
            let responded = true;
            for location in super::protocol::locations_from_value(&canonical, &value) {
                let target = request
                    .snapshot
                    .symbol_at_lsp_location(&location, utf8, &mut sources)
                    .cloned();
                let Some(target) = target else {
                    continue;
                };
                if target.id == site.from_id {
                    continue;
                }
                let change = if changed_ids.contains(&site.from_id) {
                    EdgeChange::Added
                } else {
                    EdgeChange::UnchangedImpacted
                };
                if !changed_ids.contains(&target.id) {
                    context_nodes
                        .entry(target.id.clone())
                        .or_insert_with(|| symbol_to_context_node(&target));
                }
                let edge = EdgeDelta {
                    from: site.from_id.clone(),
                    to: target.id.clone(),
                    kind: site.kind,
                    change,
                    resolution: Resolution::Exact,
                };
                per_file_new_edges
                    .entry(site.file.clone())
                    .or_default()
                    .push(edge);
                if let Some(key) = pack_language_key(&session.key().pack_id) {
                    per_file_lang
                        .entry(site.file.clone())
                        .or_default()
                        .insert(key.to_string());
                }
            }
            if responded
                && let Some(key) = pack_language_key(&session.key().pack_id)
            {
                per_file_lang
                    .entry(site.file.clone())
                    .or_default()
                    .insert(key.to_string());
                queried_langs.insert(key.to_string());
            }
        }

        // Merge new per-file edges into the global resolution.
        for (file, mut edges) in per_file_new_edges {
            let mut seen_triples = HashSet::new();
            edges.retain(|edge| {
                seen_triples.insert((edge.from.clone(), edge.to.clone(), edge.kind))
            });
            let langs = per_file_lang.remove(&file).unwrap_or_default();
            for edge in &edges {
                resolution
                    .exact_keys
                    .insert((edge.from.clone(), edge.to.clone(), edge.kind));
            }
            resolution.edges.extend(edges.iter().cloned());
            let entry = edges_by_file.entry(file.clone()).or_default();
            entry.extend(edges.clone());
            let lang_entry = language_keys_by_file.entry(file.clone()).or_default();
            lang_entry.extend(langs.iter().cloned());
        }
        for lang in &queried_langs {
            resolution.language_keys.insert(lang.clone());
        }

        // Diagnostics across the full target/workspace plus open-file-only candidate callers.
        // Previously these repo-wide diagnostics were cloned into every cached file entry;
        // reuse live session push state instead so cache entries stay small and fresh.
        let diagnostics = if all_cached && cacheable_files > 0 {
            diagnostics_to_model(&self.diagnostics_for_repo(&canonical))
        } else {
            let mut raw_diagnostics = self.diagnostics_for_repo(&canonical);
            let candidate_wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(120));
            if !request.candidate_caller_files.is_empty() {
                let temp_diags = self
                    .collect_diagnostics_with_temp_open(
                        &canonical,
                        &request.candidate_caller_files,
                        candidate_wait,
                    )
                    .await;
                raw_diagnostics.extend(temp_diags);
            }
            diagnostics_to_model(&raw_diagnostics)
        };

        // Persist per-changed-file semantic results keyed by (path, content_hash, pack_id).
        // Never cache a result produced after the latency deadline cut work short.
        if !truncated && Instant::now() < deadline {
            for file in &request.changed_files {
                let Some(hash) = request.file_hashes.get(file) else {
                    continue;
                };
                let Some(session) = ready_by_file.get(file).and_then(|s| s.as_ref()) else {
                    continue;
                };
                let pack_id = session.key().pack_id.clone();
                let edges = edges_by_file.get(file).cloned().unwrap_or_default();
                let langs = language_keys_by_file
                    .get(file)
                    .cloned()
                    .unwrap_or_default();
                let key = (
                    format!("{}/{}", canonical.to_string_lossy(), file),
                    hash.clone(),
                    pack_id,
                );
                if let Ok(mut cache) = self.file_cache.lock() {
                    cache.insert(
                        key,
                        CachedFileSemantic {
                            edges,
                            language_keys: langs,
                            diagnostics: Vec::new(),
                        },
                    );
                }
            }
        }
        let context_nodes: Vec<NodeDelta> = context_nodes.into_values().collect();
        let state = if resolution.language_keys.is_empty() && resolution.edges.is_empty() {
            self.repo_readiness(&canonical).0
        } else {
            LspServerState::Ready
        };
        let note = if resolution.language_keys.is_empty() && Instant::now() >= deadline {
            Some("LSP timed out; using tree-sitter".to_string())
        } else if all_cached && cacheable_files == 0 && !request.changed_files.is_empty() {
            Some("LSP warming up; using tree-sitter".to_string())
        } else {
            None
        };
        LspSemanticOutcome {
            resolution,
            context_nodes,
            diagnostics,
            state,
            note,
        }
    }

    /// Stamps already-pushed error diagnostics onto matching search hits (Tier 0: 0 RPCs).
    pub fn annotate_search_diagnostics(&self, repo: &Path, report: &mut SearchReport) {
        if report.hits.is_empty() {
            return;
        }
        let mut by_path: HashMap<String, Vec<(usize, usize, SearchDiagnostic)>> = HashMap::new();
        for hit in &report.hits {
            let path = &hit.hit.path;
            if by_path.contains_key(path) {
                continue;
            }
            let mut entries = Vec::new();
            for diag in self.error_diagnostics_for_file(repo, path) {
                let start_line = diag.range.start_line as usize + 1;
                let end_line = (diag.range.end_line as usize + 1).max(start_line);
                entries.push((
                    start_line,
                    end_line,
                    SearchDiagnostic {
                        severity: diag.severity,
                        message: diag.message,
                    },
                ));
            }
            by_path.insert(path.clone(), entries);
        }
        for annotated in &mut report.hits {
            let Some(entries) = by_path.get(&annotated.hit.path) else {
                continue;
            };
            for (start, end, diag) in entries {
                if *start <= annotated.hit.line && annotated.hit.line <= *end {
                    if !annotated
                        .diagnostics
                        .iter()
                        .any(|existing| existing.message == diag.message && existing.severity == diag.severity)
                    {
                        annotated.diagnostics.push(diag.clone());
                    }
                }
            }
        }
    }

    /// Annotates the returned grep hits with LSP-resolved symbols using a bounded timeout.
    /// Returns an optional note when the server is cold/busy, or explicit coverage counts when
    /// the latency budget expires before every unresolved hit can be checked.
    pub async fn annotate_search_report(
        self: &std::sync::Arc<Self>,
        repo: &Path,
        report: &mut SearchReport,
        snapshot: &SemanticIndexSnapshot,
        timeout: Duration,
    ) -> Option<String> {
        const MAX_IN_FLIGHT: usize = 6;
        if report.hits.is_empty() {
            return None;
        }
        // Tier 0: inline diagnostics come from in-memory session push state.
        self.annotate_search_diagnostics(repo, report);
        report.classify_syntax_in_dir(repo);

        let canonical = Self::canonical_repo(repo);
        let deadline = Instant::now() + timeout;
        let candidate_indices: Vec<usize> = report
            .hits
            .iter()
            .enumerate()
            .filter(|(_, hit)| hit_needs_lsp_enrichment(hit) && hit.syntax_kind.is_none())
            .map(|(idx, _)| idx)
            .collect();
        if candidate_indices.is_empty() {
            return None;
        }

        let mut any_supported_hit = false;
        let mut path_sessions: HashMap<String, std::sync::Arc<LspSession>> = HashMap::new();
        for &idx in &candidate_indices {
            let path = report.hits[idx].hit.path.clone();
            if adapter_for_path(&path).is_none() {
                continue;
            }
            any_supported_hit = true;
            if let Some(session) = self.session_for_request_file(&canonical, &path) {
                path_sessions
                    .entry(path)
                    .or_insert(session);
            } else {
                self.spawn_start_for_file(&canonical, &path);
            }
        }
        if !any_supported_hit {
            return None;
        }

        // Def hits present in the search results are candidate definitions for references
        // inversion. Include their files' sessions as well.
        let def_indices: Vec<usize> = report
            .hits
            .iter()
            .enumerate()
            .filter_map(|(idx, hit)| {
                matches!(hit.enrichment, Some(SearchEnrichment::Def { .. })).then_some(idx)
            })
            .collect();
        for &idx in &def_indices {
            let path = report.hits[idx].hit.path.clone();
            if path_sessions.contains_key(&path) {
                continue;
            }
            if let Some(session) = self.session_for_request_file(&canonical, &path) {
                path_sessions.insert(path, session);
            }
        }

        if path_sessions.is_empty() {
            return Some("LSP warming up".to_string());
        }

        let mut sources: HashMap<String, Option<String>> = HashMap::new();
        let mut synced_documents: HashMap<String, bool> = HashMap::new();
        let mut document_ok: HashMap<String, bool> = HashMap::new();
        for (path, session) in &path_sessions {
            let ok = ensure_document_once(session, path, &mut synced_documents).await;
            document_ok.insert(path.clone(), ok);
        }

        let mut queried_any = false;
        let mut budget_expired = false;

        // Tier 1: invert resolution by querying references for Def hits in parallel, then
        // intersect returned locations with unresolved hits instead of issuing one definition
        // request per hit.
        let mut ref_queries: Vec<(usize, std::sync::Arc<LspSession>, String, serde_json::Value)> =
            Vec::new();
        let mut ref_def_symbols: HashMap<usize, SearchSymbol> = HashMap::new();
        for &idx in &def_indices {
            let hit = report.hits[idx].hit.clone();
            let symbol = match &report.hits[idx].enrichment {
                Some(SearchEnrichment::Def { symbol }) => symbol.clone(),
                _ => continue,
            };
            let Some(session) = path_sessions.get(&hit.path) else {
                continue;
            };
            if !document_ok.get(&hit.path).copied().unwrap_or(false) {
                continue;
            }
            let byte = snapshot
                .symbol_by_id(&symbol.id)
                .and_then(|sym| {
                    (sym.name_start_byte < sym.name_end_byte).then_some(sym.name_start_byte)
                })
                .or_else(|| hit.match_ranges.first().map(|&(start, _)| start))
                .unwrap_or(hit.line_byte_start);
            let Some(source) = load_source(&mut sources, &canonical, &hit.path) else {
                continue;
            };
            let utf8 = session.position_encoding();
            let position = byte_to_lsp_position(&source, byte, utf8);
            let params = references_params(&canonical, &hit.path, position, false);
            ref_def_symbols.insert(idx, symbol);
            ref_queries.push((
                idx,
                std::sync::Arc::clone(session),
                "textDocument/references".to_string(),
                params,
            ));
        }

        let mut resolved_lsp: HashSet<usize> = HashSet::new();
        if !ref_queries.is_empty() {
            if Instant::now() >= deadline {
                budget_expired = true;
            } else {
                let (results, expired, launched) =
                    run_search_lsp_queries(ref_queries, MAX_IN_FLIGHT, deadline).await;
                budget_expired |= expired;
                queried_any |= launched > 0;
                for (def_idx, result) in results {
                    let Ok(value) = result else {
                        continue;
                    };
                    let Some(def_symbol) = ref_def_symbols.get(&def_idx).cloned() else {
                        continue;
                    };
                    let locations = super::protocol::locations_from_value(&canonical, &value);
                    let def_utf8 = report_hits_path_encoding(&path_sessions, &report.hits[def_idx].hit.path);
                    for location in locations {
                        let Some(source) = load_source(&mut sources, &canonical, &location.file)
                        else {
                            continue;
                        };
                        let utf8 = path_sessions
                            .get(&location.file)
                            .map(|session| session.position_encoding())
                            .unwrap_or(def_utf8);
                        for &cand_idx in &candidate_indices {
                            if resolved_lsp.contains(&cand_idx) {
                                continue;
                            }
                            if !hit_needs_lsp_enrichment(&report.hits[cand_idx]) {
                                continue;
                            }
                            let hit = report.hits[cand_idx].hit.clone();
                            if !location_matches_hit(&hit, &location, &source, utf8) {
                                continue;
                            }
                            apply_search_ref(
                                report,
                                snapshot,
                                cand_idx,
                                def_symbol.clone(),
                                &source,
                                location_start_byte(&location, &source, utf8),
                            );
                            resolved_lsp.insert(cand_idx);
                        }
                    }
                }
            }
        }

        // Bounded parallel definition fallback for unresolved hits not matched via references.
        let fallback_indices: Vec<usize> = candidate_indices
            .iter()
            .copied()
            .filter(|idx| {
                !resolved_lsp.contains(idx)
                    && hit_needs_lsp_enrichment(&report.hits[*idx])
                    && path_sessions.contains_key(&report.hits[*idx].hit.path)
                    && document_ok
                        .get(&report.hits[*idx].hit.path)
                        .copied()
                        .unwrap_or(false)
            })
            .collect();
        let mut def_queries: Vec<(usize, std::sync::Arc<LspSession>, String, serde_json::Value)> =
            Vec::new();
        let mut hit_query_bytes: HashMap<usize, usize> = HashMap::new();
        for &idx in &fallback_indices {
            let hit = report.hits[idx].hit.clone();
            let Some(session) = path_sessions.get(&hit.path) else {
                continue;
            };
            let Some(source) = load_source(&mut sources, &canonical, &hit.path) else {
                continue;
            };
            let byte = hit_identifier_byte(snapshot, &hit);
            let utf8 = session.position_encoding();
            let position = byte_to_lsp_position(&source, byte, utf8);
            let params = definition_params(&canonical, &hit.path, position);
            hit_query_bytes.insert(idx, byte);
            def_queries.push((
                idx,
                std::sync::Arc::clone(session),
                "textDocument/definition".to_string(),
                params,
            ));
        }
        if !def_queries.is_empty() {
            if Instant::now() >= deadline {
                budget_expired = true;
            } else {
                let (results, expired, launched) =
                    run_search_lsp_queries(def_queries, MAX_IN_FLIGHT, deadline).await;
                budget_expired |= expired;
                queried_any |= launched > 0;
                for (idx, result) in results {
                    let Ok(value) = result else {
                        continue;
                    };
                    if !hit_needs_lsp_enrichment(&report.hits[idx]) {
                        continue;
                    }
                    let hit = report.hits[idx].hit.clone();
                    let locations = super::protocol::locations_from_value(&canonical, &value);
                    let Some(location) = locations.first() else {
                        continue;
                    };
                    let utf8 = report_hits_path_encoding(&path_sessions, &hit.path);
                    let Some(target) = snapshot
                        .symbol_at_lsp_location(location, utf8, &mut sources)
                        .cloned()
                    else {
                        continue;
                    };
                    let hit_symbol = snapshot.symbol_at_hit(&hit).cloned();
                    if hit_symbol.as_ref().is_some_and(|sym| sym.id == target.id)
                        || (location.file == hit.path
                            && location.range.start_line as usize + 1 == hit.line
                            && hit_symbol
                                .as_ref()
                                .is_some_and(|sym| sym.start_line == hit.line))
                    {
                        report.hits[idx].enrichment =
                            Some(SearchEnrichment::Def { symbol: target.search_symbol() });
                        report.hits[idx].has_unresolved_ref = false;
                        continue;
                    }
                    let byte = hit_query_bytes
                        .get(&idx)
                        .copied()
                        .unwrap_or(hit.line_byte_start);
                    let Some(source) = load_source(&mut sources, &canonical, &hit.path) else {
                        continue;
                    };
                    let line_text = source_line_at_byte(&source, byte);
                    if matches!(report.hits[idx].enrichment, Some(SearchEnrichment::Import))
                        || line_text.contains("import ")
                        || line_text.contains("require(")
                        || {
                            let trimmed = line_text.trim_start();
                            trimmed.starts_with("use ")
                                || trimmed.starts_with("pub use ")
                                || trimmed.starts_with("export ")
                                    && trimmed.contains(" from ")
                        }
                    {
                        report.hits[idx].enrichment = Some(SearchEnrichment::Import);
                        report.hits[idx].has_unresolved_ref = false;
                        continue;
                    }
                    let enclosing = hit_symbol
                        .filter(|sym| sym.id != target.id && is_enclosing_scope(sym.kind))
                        .map(|sym| sym.search_symbol());
                    let kind = classify_hit_ref_kind(snapshot, &hit, &target, byte, &source);
                    report.hits[idx].enrichment = Some(SearchEnrichment::Ref {
                        target: target.search_symbol(),
                        enclosing,
                        kind,
                    });
                    report.hits[idx].has_unresolved_ref = false;
                }
            }
        }

        let unverified = candidate_indices
            .iter()
            .filter(|&&idx| hit_needs_lsp_enrichment(&report.hits[idx]))
            .count();
        if budget_expired && unverified > 0 {
            let exact = report
                .hits
                .iter()
                .filter(|hit| {
                    matches!(
                        hit.enrichment,
                        Some(SearchEnrichment::Def { .. })
                            | Some(SearchEnrichment::Ref { .. })
                            | Some(SearchEnrichment::Import)
                    )
                })
                .count();
            return Some(format!("{exact} exact, {unverified} unverified: LSP budget"));
        }
        if !queried_any && !matches!(self.repo_readiness(&canonical).0, LspServerState::Ready) {
            return Some("LSP warming up".to_string());
        }
        None
    }
}

fn report_hits_path_encoding(
    path_sessions: &HashMap<String, std::sync::Arc<LspSession>>,
    path: &str,
) -> bool {
    path_sessions
        .get(path)
        .map(|session| session.position_encoding())
        .unwrap_or(false)
}

fn location_start_byte(location: &LspLocation, source: &str, utf8: bool) -> usize {
    lsp_position_to_byte(
        source,
        location.range.start_line,
        location.range.start_character,
        utf8,
    )
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn location_matches_hit(
    hit: &SearchHit,
    location: &LspLocation,
    source: &str,
    utf8: bool,
) -> bool {
    if location.file != hit.path || location.range.start_line as usize + 1 != hit.line {
        return false;
    }
    if hit.match_ranges.is_empty() {
        return true;
    }
    let start = location_start_byte(location, source, utf8);
    let end = lsp_position_to_byte(
        source,
        location.range.end_line,
        location.range.end_character,
        utf8,
    )
    .max(start.saturating_add(1));
    hit.match_ranges
        .iter()
        .any(|&range| ranges_overlap((start, end), range))
}

/// Picks a tree-sitter identifier span when available, falling back to the first regex match.
fn hit_identifier_byte(snapshot: &SemanticIndexSnapshot, hit: &SearchHit) -> usize {
    let first_match = hit.match_ranges.first().map(|&(start, _)| start);
    let overlaps = |span: (usize, usize)| {
        first_match.is_none_or(|m| m >= span.0 && m < span.1)
            || hit
                .match_ranges
                .iter()
                .any(|&range| ranges_overlap(span, range))
    };
    if let Some(file_idx) = snapshot.files.get(&hit.path) {
        if let Some(symbol) = file_idx.symbols.iter().find(|sym| {
            sym.name_start_byte >= hit.line_byte_start
                && sym.name_start_byte < hit.line_byte_end
                && sym.name_start_byte < sym.name_end_byte
                && overlaps((sym.name_start_byte, sym.name_end_byte))
        }) {
            return symbol.name_start_byte;
        }
        if let Some(call) = file_idx.calls.iter().find(|call| {
            let span = (
                call.byte_offset,
                call.byte_offset.saturating_add(call.callee.len().max(1)),
            );
            call.byte_offset >= hit.line_byte_start
                && call.byte_offset < hit.line_byte_end
                && overlaps(span)
        }) {
            return call.byte_offset;
        }
        if let Some(tref) = file_idx.type_refs.iter().find(|tref| {
            let span = (
                tref.byte_offset,
                tref.byte_offset.saturating_add(tref.type_name.len().max(1)),
            );
            tref.byte_offset >= hit.line_byte_start
                && tref.byte_offset < hit.line_byte_end
                && overlaps(span)
        }) {
            return tref.byte_offset;
        }
    }
    first_match.unwrap_or(hit.line_byte_start)
}

fn apply_search_ref(
    report: &mut SearchReport,
    snapshot: &SemanticIndexSnapshot,
    hit_idx: usize,
    target: SearchSymbol,
    source: &str,
    byte: usize,
) {
    let hit = report.hits[hit_idx].hit.clone();
    let hit_symbol = snapshot.symbol_at_hit(&hit).cloned();
    let enclosing = hit_symbol
        .filter(|sym| sym.id != target.id && is_enclosing_scope(sym.kind))
        .map(|sym| sym.search_symbol());
    let kind = if let Some(target_span) = snapshot.symbol_by_id(&target.id) {
        classify_hit_ref_kind(snapshot, &hit, target_span, byte, source)
    } else {
        classify_ref_kind_from_symbol(&hit, target.kind, byte, source)
    };
    report.hits[hit_idx].enrichment = Some(SearchEnrichment::Ref {
        target,
        enclosing,
        kind,
    });
    report.hits[hit_idx].has_unresolved_ref = false;
}

fn classify_ref_kind_from_symbol(
    hit: &SearchHit,
    kind: NodeKind,
    byte: usize,
    source: &str,
) -> SearchRefKind {
    let line = source_line_at_byte(source, byte);
    if line.contains("import ") || line.contains("require(") {
        return SearchRefKind::Ref;
    }
    match kind {
        NodeKind::Function | NodeKind::Method => {
            if hit.line_text.contains('(') {
                SearchRefKind::Call
            } else {
                SearchRefKind::Ref
            }
        }
        NodeKind::Type | NodeKind::Class => SearchRefKind::Type,
        _ => SearchRefKind::Ref,
    }
}

async fn run_search_lsp_queries(
    queries: Vec<(usize, std::sync::Arc<LspSession>, String, serde_json::Value)>,
    max_in_flight: usize,
    deadline: Instant,
) -> (Vec<(usize, anyhow::Result<serde_json::Value>)>, bool, usize) {
    let mut queue: VecDeque<_> = queries.into();
    let mut in_flight: JoinSet<(usize, anyhow::Result<serde_json::Value>)> = JoinSet::new();
    let mut results = Vec::new();
    let mut expired = false;
    let mut launched = 0usize;
    let limit = max_in_flight.max(1);
    loop {
        while in_flight.len() < limit && !queue.is_empty() {
            if Instant::now() >= deadline {
                expired = true;
                break;
            }
            let (idx, session, method, params) = queue.pop_front().expect("queue non-empty");
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                expired = true;
                break;
            }
            launched += 1;
            in_flight.spawn(async move {
                let result = session.request(&method, params, remaining).await;
                (idx, result)
            });
        }
        if in_flight.is_empty() {
            break;
        }
        let Some(joined) = in_flight.join_next().await else {
            break;
        };
        match joined {
            Ok((idx, result)) => {
                if result.is_err() && Instant::now() >= deadline {
                    expired = true;
                }
                results.push((idx, result));
            }
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            while let Some(joined) = in_flight.try_join_next() {
                if let Ok((idx, result)) = joined {
                    if result.is_err() {
                        expired = true;
                    }
                    results.push((idx, result));
                }
            }
            if !queue.is_empty() || !in_flight.is_empty() {
                expired = true;
            }
            in_flight.abort_all();
            break;
        }
    }
    (results, expired, launched)
}

fn hit_needs_lsp_enrichment(hit: &AnnotatedSearchHit) -> bool {
    !matches!(
        hit.enrichment,
        Some(SearchEnrichment::Def { .. })
            | Some(SearchEnrichment::Ref { .. })
            | Some(SearchEnrichment::Import)
    )
}

/// Ensures each document is synchronized at most once per semantic request, avoiding repeated
/// full-file reads/hashes when many symbols or search hits share a file.
async fn ensure_document_once(
    session: &LspSession,
    file: &str,
    synced: &mut HashMap<String, bool>,
) -> bool {
    if let Some(ok) = synced.get(file) {
        return *ok;
    }
    let ok = session.ensure_document(file).await.is_ok();
    synced.insert(file.to_string(), ok);
    ok
}

fn is_enclosing_scope(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Method | NodeKind::Class | NodeKind::Type
    )
}

fn classify_hit_ref_kind(
    snapshot: &SemanticIndexSnapshot,
    hit: &SearchHit,
    target: &SymbolSpan,
    byte: usize,
    source: &str,
) -> SearchRefKind {
    if let Some(file_idx) = snapshot.files.get(&hit.path) {
        if file_idx.calls.iter().any(|call| {
            byte >= call.byte_offset
                && byte <= call.byte_offset + call.callee.len()
        }) {
            return SearchRefKind::Call;
        }
        if file_idx.type_refs.iter().any(|tref| {
            byte >= tref.byte_offset && byte <= tref.byte_offset + tref.type_name.len()
        }) {
            return SearchRefKind::Type;
        }
    }
    let line = source_line_at_byte(source, byte);
    if line.contains("import ") || line.contains("require(") {
        return SearchRefKind::Ref;
    }
    match target.kind {
        NodeKind::Function | NodeKind::Method => SearchRefKind::Call,
        NodeKind::Type | NodeKind::Class => SearchRefKind::Type,
        _ => SearchRefKind::Ref,
    }
}

/// Maps a raw LSP position result onto the public response shape with canonical node IDs.
pub fn map_position_result(
    repo: &Path,
    file: &str,
    line: usize,
    column: usize,
    result: LspPositionResult,
    snapshot: &SemanticIndexSnapshot,
) -> serde_json::Value {
    map_position_result_with_encoding(repo, file, line, column, result, snapshot, false)
}

/// Same as [`map_position_result`], interpreting result ranges using the session's negotiated
/// position encoding (`true` = UTF-8 offsets, `false` = UTF-16).
pub fn map_position_result_with_encoding(
    _repo: &Path,
    file: &str,
    line: usize,
    column: usize,
    mut result: LspPositionResult,
    snapshot: &SemanticIndexSnapshot,
    utf8: bool,
) -> serde_json::Value {
    let mut sources: HashMap<String, Option<String>> = HashMap::new();
    let mapped = |locations: &mut Vec<LspLocation>, snapshot: &SemanticIndexSnapshot, sources: &mut HashMap<String, Option<String>>| {
        locations
            .iter()
            .map(|loc| {
                let sym = snapshot
                    .symbol_at_lsp_location(loc, utf8, sources)
                    .cloned();
                let (start_line, start_character, end_line, end_character) = change_model_range(loc.range);
                json!({
                    "file": loc.file,
                    "range": {
                        "start_line": start_line.saturating_sub(1),
                        "start_character": start_character,
                        "end_line": end_line.saturating_sub(1),
                        "end_character": end_character,
                    },
                    "symbol": sym.as_ref().map(|s| s.qualified_name.clone()).unwrap_or_default(),
                    "display_name": sym.as_ref().map(|s| s.name.clone()),
                    "canonical_id": sym.as_ref().map(|s| s.id.clone()),
                    "line": loc.range.start_line as usize + 1,
                    "column": loc.range.start_character as usize,
                })
            })
            .collect::<Vec<_>>()
    };
    let definitions = mapped(&mut result.definitions, snapshot, &mut sources);
    let references = mapped(&mut result.references, snapshot, &mut sources);
    let fidelity = if result.state == LspServerState::Ready {
        "semantic"
    } else {
        "syntax"
    };
    json!({
        "file": file,
        "line": line,
        "column": column,
        "state": result.state,
        "fidelity": fidelity,
        "definitions": definitions,
        "references": references,
        "hover": result.hover,
        "stale_files": [],
        "error": result.error,
    })
}
