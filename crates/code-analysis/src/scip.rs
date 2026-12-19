//! Minimal SCIP index ingestion and mapping.
//!
//! SCIP (`scip.proto`) is a protobuf format. To keep Topo Code's dependency footprint small we
//! decode only the fields we need with a tiny wire-format reader instead of pulling in `prost`.

use crate::boundary::ContentHash;
use crate::lang::{ExtractedSymbol, LanguageId};
use anyhow::{Context, Result, anyhow, bail};
use code_model::{EdgeKind, NodeKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Zero-based half-open SCIP source range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScipRange {
    pub start_line: u32,
    pub start_character: u32,
    pub end_line: u32,
    pub end_character: u32,
}

impl ScipRange {
    pub fn contains_line_column(&self, line: u32, character: u32) -> bool {
        if line < self.start_line || line > self.end_line {
            return false;
        }
        if line == self.start_line && character < self.start_character {
            return false;
        }
        if line == self.end_line && character > self.end_character {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipMetadata {
    pub version: i32,
    pub tool_name: String,
    pub tool_version: String,
    pub project_root: String,
    pub text_document_encoding: i32,
}

/// Provenance for a single language-pack/target SCIP index merged into a workspace snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipSourceMetadata {
    pub pack_id: String,
    pub root: String,
    pub metadata: Option<ScipMetadata>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipOccurrence {
    pub range: ScipRange,
    pub symbol: String,
    pub symbol_roles: i32,
    pub syntax_kind: i32,
    pub enclosing_range: Option<ScipRange>,
}

impl Default for ScipRange {
    fn default() -> Self {
        Self {
            start_line: 0,
            start_character: 0,
            end_line: 0,
            end_character: 0,
        }
    }
}

impl ScipOccurrence {
    pub fn is_definition(&self) -> bool {
        self.symbol_roles & 0x1 != 0
    }

    pub fn is_reference(&self) -> bool {
        !self.is_definition() || self.symbol_roles & 0x2 != 0
    }

    pub fn is_import(&self) -> bool {
        self.symbol_roles & 0x2 != 0
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipRelationship {
    pub symbol: String,
    pub is_reference: bool,
    pub is_implementation: bool,
    pub is_type_definition: bool,
    pub is_definition: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipSymbolInformation {
    pub symbol: String,
    pub kind: i32,
    pub display_name: Option<String>,
    pub documentation: Vec<String>,
    pub relationships: Vec<ScipRelationship>,
    pub enclosing_symbol: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipDocument {
    pub relative_path: String,
    pub language: String,
    pub occurrences: Vec<ScipOccurrence>,
    pub symbols: Vec<ScipSymbolInformation>,
    pub position_encoding: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipIndex {
    pub metadata: Option<ScipMetadata>,
    pub documents: Vec<ScipDocument>,
    pub external_symbols: Vec<ScipSymbolInformation>,
}

/// A persisted SCIP document together with the hash of the file content it was produced from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScipStoredDocument {
    pub document: ScipDocument,
    /// Blake3 content hash of the indexed file. Used to detect stale documents.
    pub content_hash: [u8; 32],
}

impl ScipStoredDocument {
    pub fn content_hash(&self) -> ContentHash {
        ContentHash(self.content_hash)
    }
}

/// Snapshot of a SCIP index with per-document content hashes for staleness checks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScipSnapshot {
    pub metadata: Option<ScipMetadata>,
    #[serde(default)]
    pub sources: Vec<ScipSourceMetadata>,
    pub documents: Vec<ScipStoredDocument>,
    pub external_symbols: Vec<ScipSymbolInformation>,
}

impl ScipSnapshot {
    /// Builds a stored snapshot from a parsed SCIP index, hashing documents from `repo`.
    pub fn from_index(index: ScipIndex, repo: &Path) -> Self {
        Self::from_index_at(index, repo, "")
    }

    /// Builds a stored snapshot from a parsed SCIP index produced inside `prefix`
    /// (relative to `repo`), normalizing all document paths to be repo-relative before hashing.
    pub fn from_index_at(mut index: ScipIndex, repo: &Path, prefix: &str) -> Self {
        index.normalize_paths(prefix);
        let documents = index
            .documents
            .into_iter()
            .map(|document| {
                let bytes = std::fs::read(repo.join(&document.relative_path)).unwrap_or_default();
                let hash = ContentHash::hash_bytes(&bytes).0;
                ScipStoredDocument {
                    document,
                    content_hash: hash,
                }
            })
            .collect();
        Self {
            metadata: index.metadata,
            sources: Vec::new(),
            documents,
            external_symbols: index.external_symbols,
        }
    }

    /// Builds a stored snapshot from multiple per-target indexes, retaining per-target metadata
    /// provenance, deduplicating documents and external symbols, and hashing files from `repo`.
    pub fn from_target_indexes(
        target_indexes: Vec<(ScipSourceMetadata, ScipIndex)>,
        repo: &Path,
    ) -> Self {
        let mut sources: Vec<ScipSourceMetadata> = Vec::with_capacity(target_indexes.len());
        let mut indexes: Vec<ScipIndex> = Vec::with_capacity(target_indexes.len());
        for (mut source, mut index) in target_indexes {
            let prefix = if source.root == "." {
                ""
            } else {
                source.root.as_str()
            };
            index.normalize_paths(prefix);
            if source.metadata.is_none() {
                source.metadata = index.metadata.clone();
            }
            sources.push(source);
            indexes.push(index);
        }
        let merged = ScipIndex::merge(indexes);
        let mut snapshot = Self::from_index(merged, repo);
        snapshot.sources = sources;
        snapshot
    }

    /// Merges `other` into `self`, replacing documents with matching `relative_path`,
    /// deduplicating `external_symbols`, and updating `sources` keyed by `(pack_id, root)`.
    pub fn merge_with(self, other: ScipSnapshot) -> ScipSnapshot {
        let mut docs_by_path: BTreeMap<String, ScipStoredDocument> = BTreeMap::new();
        for doc in self.documents.into_iter().chain(other.documents) {
            docs_by_path.insert(doc.document.relative_path.clone(), doc);
        }
        let mut external_by_symbol: BTreeMap<String, ScipSymbolInformation> = BTreeMap::new();
        for ext in self
            .external_symbols
            .into_iter()
            .chain(other.external_symbols)
        {
            external_by_symbol.entry(ext.symbol.clone()).or_insert(ext);
        }
        let mut sources_by_key: BTreeMap<(String, String), ScipSourceMetadata> = BTreeMap::new();
        for src in self.sources.into_iter().chain(other.sources) {
            sources_by_key.insert((src.pack_id.clone(), src.root.clone()), src);
        }
        ScipSnapshot {
            metadata: self.metadata.or(other.metadata),
            sources: sources_by_key.into_values().collect(),
            documents: docs_by_path.into_values().collect(),
            external_symbols: external_by_symbol.into_values().collect(),
        }
    }

    pub fn into_index(self) -> ScipIndex {
        ScipIndex {
            metadata: self.metadata,
            documents: self.documents.into_iter().map(|d| d.document).collect(),
            external_symbols: self.external_symbols,
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let index = ScipIndex::from_bytes(bytes)?;
        Ok(Self {
            metadata: index.metadata,
            sources: Vec::new(),
            documents: index
                .documents
                .into_iter()
                .map(|document| ScipStoredDocument {
                    document,
                    content_hash: [0; 32],
                })
                .collect(),
            external_symbols: index.external_symbols,
        })
    }

    pub fn is_fresh(&self, file: &str, current_hash: Option<ContentHash>) -> bool {
        let Some(doc) = self
            .documents
            .iter()
            .find(|d| d.document.relative_path == file)
        else {
            return false;
        };
        match current_hash {
            Some(hash) => doc.content_hash() == hash,
            // A document with an explicitly stored hash cannot be trusted without a current hash.
            None => doc.content_hash == [0; 32],
        }
    }

    pub fn document(&self, file: &str) -> Option<&ScipStoredDocument> {
        self.documents
            .iter()
            .find(|d| d.document.relative_path == file)
    }

    /// Languages covered by fresh-by-default documents, mapped to Topo Code language keys.
    pub fn language_keys(&self) -> BTreeSet<&'static str> {
        let mut keys = BTreeSet::new();
        for doc in &self.documents {
            if let Some(key) = scip_language_to_key(&doc.document.language) {
                keys.insert(key);
            } else if let Some(lang) = LanguageId::from_path(&doc.document.relative_path) {
                keys.insert(lang.key());
            }
        }
        keys
    }
}

pub fn scip_language_to_key(language: &str) -> Option<&'static str> {
    match language.to_ascii_lowercase().as_str() {
        "typescript" | "typescriptreact" | "tsx" | "javascript" | "javascriptreact" => Some("ts"),
        "rust" => Some("rust"),
        "go" => Some("go"),
        _ => None,
    }
}

impl ScipIndex {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut pos = 0usize;
        let mut index = ScipIndex::default();
        while pos < bytes.len() {
            let (field, wire) = read_tag(bytes, &mut pos)?;
            match (field, wire) {
                (1, 2) => {
                    let payload = read_len_delimited(bytes, &mut pos)?;
                    index.metadata = Some(parse_metadata(payload)?);
                }
                (2, 2) => {
                    let payload = read_len_delimited(bytes, &mut pos)?;
                    index.documents.push(parse_document(payload)?);
                }
                (3, 2) => {
                    let payload = read_len_delimited(bytes, &mut pos)?;
                    index
                        .external_symbols
                        .push(parse_symbol_information(payload)?);
                }
                _ => skip_field(bytes, &mut pos, wire)?,
            }
        }
        Ok(index)
    }

    pub fn document(&self, file: &str) -> Option<&ScipDocument> {
        self.documents
            .iter()
            .find(|doc| doc.relative_path == file)
    }

    /// Returns true when `symbol` is defined inside one of the indexed workspace documents.
    pub fn is_workspace_symbol(&self, symbol: &str) -> bool {
        if symbol.is_empty() || symbol.starts_with("local ") {
            return false;
        }
        self.documents.iter().any(|doc| {
            doc.occurrences
                .iter()
                .any(|occ| occ.is_definition() && occ.symbol == symbol)
                || doc.symbols.iter().any(|info| info.symbol == symbol)
        })
    }

    /// Normalizes all document `relative_path` values to forward-slash repo-relative paths,
    /// prefixing `prefix` (e.g. `"services/billing"`) when non-empty. Documents whose normalized
    /// path escapes the repo root (`..`) are dropped.
    pub fn normalize_paths(&mut self, prefix: &str) {
        let clean_prefix = normalize_rel_prefix(prefix);
        self.documents.retain_mut(|doc| {
            let combined = if clean_prefix.is_empty() {
                doc.relative_path.clone()
            } else {
                format!("{clean_prefix}/{}", doc.relative_path)
            };
            match normalize_repo_rel_path(&combined) {
                Some(normalized) => {
                    doc.relative_path = normalized;
                    true
                }
                None => false,
            }
        });
    }

    /// Merges multiple per-language or per-target SCIP indexes into a single workspace index.
    ///
    /// Documents are deduplicated by `relative_path` (later indexes override earlier ones) and
    /// `external_symbols` are deduplicated by `symbol`.
    pub fn merge(indexes: Vec<ScipIndex>) -> ScipIndex {
        let mut merged = ScipIndex::default();
        let mut docs_by_path: BTreeMap<String, ScipDocument> = BTreeMap::new();
        let mut external_by_symbol: BTreeMap<String, ScipSymbolInformation> = BTreeMap::new();
        for index in indexes {
            if merged.metadata.is_none() {
                merged.metadata = index.metadata;
            }
            for doc in index.documents {
                docs_by_path.insert(doc.relative_path.clone(), doc);
            }
            for ext in index.external_symbols {
                external_by_symbol.entry(ext.symbol.clone()).or_insert(ext);
            }
        }
        merged.documents = docs_by_path.into_values().collect();
        merged.external_symbols = external_by_symbol.into_values().collect();
        merged
    }

    pub fn external_symbol_set(&self) -> BTreeSet<&str> {
        self.external_symbols
            .iter()
            .map(|info| info.symbol.as_str())
            .collect()
    }

    pub fn definitions_at(&self, file: &str, line: usize, column: usize) -> Vec<ScipLocation> {
        self.locations_at(file, line, column, true)
    }

    pub fn references_at(&self, file: &str, line: usize, column: usize) -> Vec<ScipLocation> {
        self.locations_at(file, line, column, false)
    }

    /// Position query: `line` is 1-based, `column` is 0-based within the line.
    fn locations_at(
        &self,
        file: &str,
        line: usize,
        column: usize,
        want_definitions: bool,
    ) -> Vec<ScipLocation> {
        let Some(doc) = self.document(file) else {
            return Vec::new();
        };
        let line = line.saturating_sub(1) as u32;
        let column = column as u32;
        let mut out = Vec::new();
        for occ in &doc.occurrences {
            if !occ.range.contains_line_column(line, column) {
                continue;
            }
            if occ.symbol.is_empty() {
                continue;
            }
            let is_def = occ.is_definition();
            if want_definitions != is_def {
                continue;
            }
            if !self.is_workspace_symbol(&occ.symbol) {
                continue;
            }
            let info = doc
                .symbols
                .iter()
                .find(|s| s.symbol == occ.symbol)
                .or_else(|| {
                    self.documents
                        .iter()
                        .flat_map(|d| d.symbols.iter())
                        .find(|s| s.symbol == occ.symbol)
                });
            out.push(ScipLocation {
                file: doc.relative_path.clone(),
                range: occ.range,
                symbol: occ.symbol.clone(),
                display_name: info.and_then(|i| i.display_name.clone()),
                canonical_id: None,
            });
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipLocation {
    pub file: String,
    pub range: ScipRange,
    pub symbol: String,
    pub display_name: Option<String>,
    /// Canonical Topo Code node id when mapped against parsed symbols.
    pub canonical_id: Option<String>,
}

impl ScipLocation {
    pub fn start_line_1_based(&self) -> usize {
        self.range.start_line as usize + 1
    }
}

/// Parsed symbols and content hash for a single file, used to map SCIP monikers to Topo nodes.
#[derive(Debug, Clone, Default)]
pub struct ScipFileSymbols {
    pub symbols: Vec<ExtractedSymbol>,
    pub content_hash: Option<ContentHash>,
}

impl ScipFileSymbols {
    pub fn from_parsed(pf: &crate::lang::ParsedFile) -> Self {
        Self {
            symbols: pf.symbols.clone(),
            content_hash: Some(ContentHash::hash_bytes(pf.source.as_bytes())),
        }
    }
}

/// A compiler-resolved edge between two canonical Topo Code node IDs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MappedSemanticEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

#[derive(Debug, Clone)]
pub struct MappedSymbol {
    pub moniker: String,
    pub canonical_id: String,
    pub name: String,
    pub kind: Option<NodeKind>,
    pub file: String,
    pub range: ScipRange,
}

/// SCIP snapshot with monikers resolved to canonical Topo Code node IDs.
#[derive(Debug, Clone, Default)]
pub struct MappedScipSnapshot {
    pub symbols_by_moniker: BTreeMap<String, MappedSymbol>,
    pub moniker_by_canonical: BTreeMap<String, String>,
    pub edges: HashSet<MappedSemanticEdge>,
    pub stale_files: BTreeSet<String>,
    pub language_keys: BTreeSet<&'static str>,
    /// Raw occurrences from fresh documents, retained for position queries.
    pub occurrences_by_file: BTreeMap<String, Vec<ScipOccurrence>>,
    pub documents_by_file: BTreeMap<String, ScipDocument>,
}

impl MappedScipSnapshot {
    /// Maps a raw SCIP snapshot to Topo Code canonical node IDs.
    ///
    /// - External, stdlib, dependency, and local symbols are filtered out.
    /// - Documents whose stored content hash does not match `files` are marked stale and
    ///   contribute no facts.
    /// - Definition occurrences map to symbols by definition file/range/name.
    pub fn map(snapshot: &ScipSnapshot, files: &HashMap<String, ScipFileSymbols>) -> Self {
        let mut mapped = Self::default();
        let external: BTreeSet<&str> = snapshot
            .external_symbols
            .iter()
            .map(|s| s.symbol.as_str())
            .collect();

        let mut workspace_symbols: BTreeSet<String> = BTreeSet::new();
        for stored in &snapshot.documents {
            let doc = &stored.document;
            let file = &doc.relative_path;
            let current_hash = files.get(file).and_then(|f| f.content_hash);
            let fresh = if stored.content_hash == [0; 32] {
                // Snapshot built in-memory without file hashes: trust document as provided.
                current_hash.is_some() || files.get(file).is_some()
            } else {
                current_hash == Some(stored.content_hash())
            };
            if !fresh {
                mapped.stale_files.insert(file.clone());
                continue;
            }
            let Some(_) = files.get(file) else {
                mapped.stale_files.insert(file.clone());
                continue;
            };
            if let Some(key) = scip_language_to_key(&doc.language)
                .or_else(|| LanguageId::from_path(file).map(|l| l.key()))
            {
                mapped.language_keys.insert(key);
            }
            mapped
                .documents_by_file
                .insert(file.clone(), doc.clone());
            mapped
                .occurrences_by_file
                .insert(file.clone(), doc.occurrences.clone());

            // Map definition occurrences to canonical Topo symbols.
            let mut symbol_info_by_moniker: HashMap<&str, &ScipSymbolInformation> = HashMap::new();
            for info in &doc.symbols {
                symbol_info_by_moniker.insert(info.symbol.as_str(), info);
            }
            for occ in &doc.occurrences {
                if !occ.is_definition() || occ.symbol.is_empty() {
                    continue;
                }
                if occ.symbol.starts_with("local ") || external.contains(occ.symbol.as_str()) {
                    continue;
                }
                workspace_symbols.insert(occ.symbol.clone());
                let info = symbol_info_by_moniker.get(occ.symbol.as_str()).copied();
                let display_name = info
                    .and_then(|i| i.display_name.clone())
                    .or_else(|| parse_scip_symbol_name(&occ.symbol));
                let Some(extracted) = find_definition_symbol(
                    files.get(file).map(|f| f.symbols.as_slice()).unwrap_or(&[]),
                    occ.range.start_line as usize + 1,
                    display_name.as_deref(),
                ) else {
                    continue;
                };
                let canonical_id = extracted.canonical_id();
                mapped
                    .symbols_by_moniker
                    .entry(occ.symbol.clone())
                    .or_insert_with(|| MappedSymbol {
                        moniker: occ.symbol.clone(),
                        canonical_id: canonical_id.clone(),
                        name: extracted.name.clone(),
                        kind: Some(extracted.kind),
                        file: file.clone(),
                        range: occ.range,
                    });
                mapped
                    .moniker_by_canonical
                    .entry(canonical_id)
                    .or_insert_with(|| occ.symbol.clone());
            }
        }

        // Build exact edges from fresh documents after moniker map is complete.
        let mut edges = HashSet::new();
        for stored in &snapshot.documents {
            let doc = &stored.document;
            let file = &doc.relative_path;
            if mapped.stale_files.contains(file) {
                continue;
            }
            let Some(file_symbols) = files.get(file) else {
                continue;
            };
            for occ in &doc.occurrences {
                if occ.symbol.is_empty() || !occ.is_reference() {
                    continue;
                }
                if occ.symbol.starts_with("local ") {
                    continue;
                }
                let Some(target) = mapped.symbols_by_moniker.get(&occ.symbol) else {
                    continue;
                };
                if !workspace_symbols.contains(&occ.symbol) {
                    continue;
                }
                let Some(enclosing) = find_enclosing_symbol(
                    &file_symbols.symbols,
                    occ.enclosing_range.unwrap_or(occ.range),
                )
                else {
                    continue;
                };
                let from = enclosing.canonical_id();
                let to = target.canonical_id.clone();
                if from == to {
                    continue;
                }
                let kind = match occ.syntax_kind {
                    15 | 16 | 17 | 18 => EdgeKind::Calls,
                    19 | 20 => EdgeKind::ReferencesType,
                    _ => {
                        if matches!(target.kind, Some(NodeKind::Type | NodeKind::Class))
                            && !matches!(enclosing.kind, NodeKind::Method | NodeKind::Function)
                        {
                            EdgeKind::ReferencesType
                        } else {
                            EdgeKind::Calls
                        }
                    }
                };
                edges.insert(MappedSemanticEdge {
                    from,
                    to,
                    kind,
                });
            }

            // `is_implementation` relationships yield Implements edges from the defining
            // symbol to the implemented symbol.
            for info in &doc.symbols {
                let Some(source) = mapped.symbols_by_moniker.get(&info.symbol) else {
                    continue;
                };
                for rel in &info.relationships {
                    if !rel.is_implementation {
                        continue;
                    }
                    let Some(target) = mapped.symbols_by_moniker.get(&rel.symbol) else {
                        continue;
                    };
                    if source.canonical_id == target.canonical_id {
                        continue;
                    }
                    edges.insert(MappedSemanticEdge {
                        from: source.canonical_id.clone(),
                        to: target.canonical_id.clone(),
                        kind: EdgeKind::Implements,
                    });
                }
            }
        }
        mapped.edges = edges;
        mapped
    }

    /// Position query returning definitions plus canonical node IDs.
    pub fn definitions_at(&self, file: &str, line: usize, column: usize) -> Vec<ScipLocation> {
        self.locations_at(file, line, column, true)
    }

    /// Position query returning references plus canonical node IDs.
    pub fn references_at(&self, file: &str, line: usize, column: usize) -> Vec<ScipLocation> {
        self.locations_at(file, line, column, false)
    }

    fn locations_at(
        &self,
        file: &str,
        line: usize,
        column: usize,
        want_definitions: bool,
    ) -> Vec<ScipLocation> {
        let Some(occurrences) = self.occurrences_by_file.get(file) else {
            return Vec::new();
        };
        let Some(doc) = self.documents_by_file.get(file) else {
            return Vec::new();
        };
        let line0 = line.saturating_sub(1) as u32;
        let col = column as u32;
        let mut out = Vec::new();
        for occ in occurrences {
            if occ.symbol.is_empty() || !occ.range.contains_line_column(line0, col) {
                continue;
            }
            if occ.is_definition() != want_definitions {
                continue;
            }
            let mapped = self.symbols_by_moniker.get(&occ.symbol);
            // Filter external/stdlib/dependency symbols that did not map to workspace nodes.
            let Some(mapped_symbol) = mapped else {
                continue;
            };
            let display = doc
                .symbols
                .iter()
                .find(|s| s.symbol == occ.symbol)
                .and_then(|s| s.display_name.clone())
                .or_else(|| parse_scip_symbol_name(&occ.symbol));
            out.push(ScipLocation {
                file: file.to_string(),
                range: occ.range,
                symbol: occ.symbol.clone(),
                display_name: display,
                canonical_id: Some(mapped_symbol.canonical_id.clone()),
            });
        }
        out
    }
}

fn find_definition_symbol<'a>(
    symbols: &'a [ExtractedSymbol],
    line_1_based: usize,
    display_name: Option<&str>,
) -> Option<&'a ExtractedSymbol> {
    let name = display_name.map(normalize_symbol_name);
    let shortest_on_line = |require_name: bool| -> Option<&'a ExtractedSymbol> {
        symbols
            .iter()
            .filter(|sym| {
                if sym.span.start_line != line_1_based {
                    return false;
                }
                if require_name
                    && let Some(name) = name.as_deref()
                    && sym.name != name
                    && sym.qualified_name.rsplit('.').next() != Some(name)
                {
                    return false;
                }
                true
            })
            .min_by_key(|sym| sym.span.end_line.saturating_sub(sym.span.start_line))
    };
    shortest_on_line(true).or_else(|| shortest_on_line(false))
}

fn find_enclosing_symbol(symbols: &[ExtractedSymbol], range: ScipRange) -> Option<&ExtractedSymbol> {
    let start_line = range.start_line as usize + 1;
    let end_line = range.end_line as usize + 1;
    symbols
        .iter()
        .filter(|s| s.span.start_line <= start_line && s.span.end_line >= end_line)
        .min_by_key(|s| s.span.end_line - s.span.start_line)
}

fn normalize_symbol_name(raw: &str) -> String {
    raw.trim_matches(|c| c == '`' || c == '(' || c == ')' || c == '.')
        .to_string()
}

fn normalize_rel_prefix(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    s.trim_matches('/').trim_start_matches("./").to_string()
}

fn normalize_repo_rel_path(raw: &str) -> Option<String> {
    let replaced = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Extracts a human-readable name from a SCIP moniker's final descriptor.
pub fn parse_scip_symbol_name(symbol: &str) -> Option<String> {
    if symbol.starts_with("local ") {
        return None;
    }
    // Strip optional method disambiguator `(+1)` and descriptor suffix characters.
    let last = symbol
        .split_whitespace()
        .last()?
        .split('/')
        .last()?
        .split('#')
        .last()?;
    let last = last.split('(').next().unwrap_or(last);
    let last = last.trim_matches(|c| c == '.' || c == ':' || c == '!' || c == '`');
    if last.is_empty() {
        None
    } else {
        Some(last.to_string())
    }
}

// ---------------------------------------------------------------------------
// Protobuf wire-format decoding
// ---------------------------------------------------------------------------

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= bytes.len() {
            bail!("truncated protobuf varint");
        }
        let byte = bytes[*pos];
        *pos += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= 64 {
            bail!("protobuf varint overflow");
        }
    }
}

fn read_tag(bytes: &[u8], pos: &mut usize) -> Result<(u32, u32)> {
    let tag = read_varint(bytes, pos)?;
    let field = (tag >> 3) as u32;
    let wire = (tag & 0x7) as u32;
    if field == 0 {
        bail!("invalid protobuf field number 0");
    }
    Ok((field, wire))
}

fn read_len_delimited<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len = read_varint(bytes, pos)? as usize;
    let end = pos
        .checked_add(len)
        .ok_or_else(|| anyhow!("protobuf length overflow"))?;
    if end > bytes.len() {
        bail!("truncated protobuf length-delimited field");
    }
    let slice = &bytes[*pos..end];
    *pos = end;
    Ok(slice)
}

fn skip_field(bytes: &[u8], pos: &mut usize, wire: u32) -> Result<()> {
    match wire {
        0 => {
            read_varint(bytes, pos)?;
        }
        1 => {
            *pos += 8;
        }
        2 => {
            read_len_delimited(bytes, pos)?;
        }
        5 => {
            *pos += 4;
        }
        other => bail!("unsupported protobuf wire type {other}"),
    }
    if *pos > bytes.len() {
        bail!("truncated protobuf field");
    }
    Ok(())
}

fn read_string(bytes: &[u8], pos: &mut usize) -> Result<String> {
    let slice = read_len_delimited(bytes, pos)?;
    String::from_utf8(slice.to_vec()).context("invalid UTF-8 in protobuf string")
}

fn decode_packed_varints(payload: &[u8]) -> Result<Vec<i32>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < payload.len() {
        out.push(read_varint(payload, &mut pos)? as i32);
    }
    Ok(out)
}

fn parse_metadata(bytes: &[u8]) -> Result<ScipMetadata> {
    let mut pos = 0usize;
    let mut out = ScipMetadata::default();
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 0) => out.version = read_varint(bytes, &mut pos)? as i32,
            (2, 2) => {
                let tool = read_len_delimited(bytes, &mut pos)?;
                let mut tpos = 0usize;
                while tpos < tool.len() {
                    let (tf, tw) = read_tag(tool, &mut tpos)?;
                    match (tf, tw) {
                        (1, 2) => out.tool_name = read_string(tool, &mut tpos)?,
                        (2, 2) => out.tool_version = read_string(tool, &mut tpos)?,
                        _ => skip_field(tool, &mut tpos, tw)?,
                    }
                }
            }
            (3, 2) => out.project_root = read_string(bytes, &mut pos)?,
            (4, 0) => out.text_document_encoding = read_varint(bytes, &mut pos)? as i32,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(out)
}

fn parse_document(bytes: &[u8]) -> Result<ScipDocument> {
    let mut pos = 0usize;
    let mut out = ScipDocument::default();
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => out.relative_path = read_string(bytes, &mut pos)?,
            (2, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                out.occurrences.push(parse_occurrence(payload)?);
            }
            (3, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                out.symbols.push(parse_symbol_information(payload)?);
            }
            (4, 2) => out.language = read_string(bytes, &mut pos)?,
            (5, 2) => {
                // `text` is optional; skip contents.
                let _ = read_len_delimited(bytes, &mut pos)?;
            }
            (6, 0) => out.position_encoding = read_varint(bytes, &mut pos)? as i32,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(out)
}

fn parse_range_from_codes(codes: &[i32; 4]) -> ScipRange {
    ScipRange {
        start_line: codes[0].max(0) as u32,
        start_character: codes[1].max(0) as u32,
        end_line: codes[2].max(0) as u32,
        end_character: codes[3].max(0) as u32,
    }
}

fn parse_single_line_range(bytes: &[u8]) -> Result<ScipRange> {
    let mut pos = 0usize;
    let mut line = 0i32;
    let mut start = 0i32;
    let mut end = 0i32;
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 0) => line = read_varint(bytes, &mut pos)? as i32,
            (2, 0) => start = read_varint(bytes, &mut pos)? as i32,
            (3, 0) => end = read_varint(bytes, &mut pos)? as i32,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(ScipRange {
        start_line: line.max(0) as u32,
        start_character: start.max(0) as u32,
        end_line: line.max(0) as u32,
        end_character: end.max(0) as u32,
    })
}

fn parse_multi_line_range(bytes: &[u8]) -> Result<ScipRange> {
    let mut pos = 0usize;
    let mut start_line = 0i32;
    let mut start_char = 0i32;
    let mut end_line = 0i32;
    let mut end_char = 0i32;
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 0) => start_line = read_varint(bytes, &mut pos)? as i32,
            (2, 0) => start_char = read_varint(bytes, &mut pos)? as i32,
            (3, 0) => end_line = read_varint(bytes, &mut pos)? as i32,
            (4, 0) => end_char = read_varint(bytes, &mut pos)? as i32,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(ScipRange {
        start_line: start_line.max(0) as u32,
        start_character: start_char.max(0) as u32,
        end_line: end_line.max(0) as u32,
        end_character: end_char.max(0) as u32,
    })
}

fn parse_occurrence(bytes: &[u8]) -> Result<ScipOccurrence> {
    let mut pos = 0usize;
    let mut out = ScipOccurrence::default();
    let mut range_codes: Vec<i32> = Vec::new();
    let mut enclosing_codes: Vec<i32> = Vec::new();
    let mut typed_range: Option<ScipRange> = None;
    let mut typed_enclosing: Option<ScipRange> = None;
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                range_codes.extend(decode_packed_varints(payload)?);
            }
            (1, 0) => range_codes.push(read_varint(bytes, &mut pos)? as i32),
            (2, 2) => out.symbol = read_string(bytes, &mut pos)?,
            (3, 0) => out.symbol_roles = read_varint(bytes, &mut pos)? as i32,
            (5, 0) => out.syntax_kind = read_varint(bytes, &mut pos)? as i32,
            (7, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                enclosing_codes.extend(decode_packed_varints(payload)?);
            }
            (7, 0) => enclosing_codes.push(read_varint(bytes, &mut pos)? as i32),
            (8, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                typed_range = Some(parse_single_line_range(payload)?);
            }
            (9, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                typed_range = Some(parse_multi_line_range(payload)?);
            }
            (10, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                typed_enclosing = Some(parse_single_line_range(payload)?);
            }
            (11, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                typed_enclosing = Some(parse_multi_line_range(payload)?);
            }
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    let from_codes = |codes: &[i32]| -> Option<ScipRange> {
        match codes {
            [line, start, end] => Some(ScipRange {
                start_line: (*line).max(0) as u32,
                start_character: (*start).max(0) as u32,
                end_line: (*line).max(0) as u32,
                end_character: (*end).max(0) as u32,
            }),
            [start_line, start_char, end_line, end_char] => Some(parse_range_from_codes(&[
                *start_line,
                *start_char,
                *end_line,
                *end_char,
            ])),
            _ => None,
        }
    };
    out.range = typed_range.or_else(|| from_codes(&range_codes)).unwrap_or_default();
    out.enclosing_range = typed_enclosing.or_else(|| from_codes(&enclosing_codes));
    Ok(out)
}

fn parse_relationship(bytes: &[u8]) -> Result<ScipRelationship> {
    let mut pos = 0usize;
    let mut out = ScipRelationship::default();
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => out.symbol = read_string(bytes, &mut pos)?,
            (2, 0) => out.is_reference = read_varint(bytes, &mut pos)? != 0,
            (3, 0) => out.is_implementation = read_varint(bytes, &mut pos)? != 0,
            (4, 0) => out.is_type_definition = read_varint(bytes, &mut pos)? != 0,
            (5, 0) => out.is_definition = read_varint(bytes, &mut pos)? != 0,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(out)
}

fn parse_symbol_information(bytes: &[u8]) -> Result<ScipSymbolInformation> {
    let mut pos = 0usize;
    let mut out = ScipSymbolInformation::default();
    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => out.symbol = read_string(bytes, &mut pos)?,
            (3, 2) => out.documentation.push(read_string(bytes, &mut pos)?),
            (4, 2) => {
                let payload = read_len_delimited(bytes, &mut pos)?;
                out.relationships.push(parse_relationship(payload)?);
            }
            (5, 0) => out.kind = read_varint(bytes, &mut pos)? as i32,
            (6, 2) => out.display_name = Some(read_string(bytes, &mut pos)?),
            (7, 2) => {
                // signature_documentation (unused)
                let _ = read_len_delimited(bytes, &mut pos)?;
            }
            (8, 2) => out.enclosing_symbol = Some(read_string(bytes, &mut pos)?),
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Encoding helpers for fixtures/tests
// ---------------------------------------------------------------------------

/// Small protobuf encoder used by tests and fixture builders to emit SCIP indexes without
/// depending on code generation.
#[doc(hidden)]
pub mod encode {
    pub fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    pub fn tag(field: u32, wire: u32, out: &mut Vec<u8>) {
        varint(((field << 3) | wire) as u64, out);
    }

    pub fn field_varint(field: u32, value: u64, out: &mut Vec<u8>) {
        tag(field, 0, out);
        varint(value, out);
    }

    pub fn field_bytes(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
        tag(field, 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    pub fn field_string(field: u32, value: &str, out: &mut Vec<u8>) {
        field_bytes(field, value.as_bytes(), out);
    }

    pub fn packed_i32(field: u32, values: &[i32], out: &mut Vec<u8>) {
        let mut payload = Vec::new();
        for v in values {
            varint(*v as u64, &mut payload);
        }
        field_bytes(field, &payload, out);
    }

    pub fn occurrence(
        range: &[i32],
        symbol: &str,
        roles: i32,
        enclosing_range: Option<&[i32]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        packed_i32(1, range, &mut out);
        if !symbol.is_empty() {
            field_string(2, symbol, &mut out);
        }
        if roles != 0 {
            field_varint(3, roles as u64, &mut out);
        }
        if let Some(enclosing) = enclosing_range {
            packed_i32(7, enclosing, &mut out);
        }
        out
    }

    pub fn relationship(
        symbol: &str,
        is_implementation: bool,
        is_reference: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        field_string(1, symbol, &mut out);
        if is_reference {
            field_varint(2, 1, &mut out);
        }
        if is_implementation {
            field_varint(3, 1, &mut out);
        }
        out
    }

    pub fn symbol_information(
        symbol: &str,
        kind: i32,
        display_name: &str,
        relationships: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        field_string(1, symbol, &mut out);
        for rel in relationships {
            field_bytes(4, rel, &mut out);
        }
        if kind != 0 {
            field_varint(5, kind as u64, &mut out);
        }
        if !display_name.is_empty() {
            field_string(6, display_name, &mut out);
        }
        out
    }

    pub fn document(
        relative_path: &str,
        language: &str,
        occurrences: &[Vec<u8>],
        symbols: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        field_string(1, relative_path, &mut out);
        for occ in occurrences {
            field_bytes(2, occ, &mut out);
        }
        for sym in symbols {
            field_bytes(3, sym, &mut out);
        }
        field_string(4, language, &mut out);
        out
    }

    pub fn index(documents: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        // Metadata: tool_info(name="test")
        let mut tool = Vec::new();
        field_string(1, "test-indexer", &mut tool);
        let mut meta = Vec::new();
        field_bytes(2, &tool, &mut meta);
        field_bytes(1, &meta, &mut out);
        for doc in documents {
            field_bytes(2, doc, &mut out);
        }
        out
    }
}

/// Creates an in-memory `ScipSnapshot` for tests without touching the filesystem.
pub fn snapshot_from_index(index: ScipIndex) -> ScipSnapshot {
    let documents = index
        .documents
        .into_iter()
        .map(|document| ScipStoredDocument {
            document,
            content_hash: [0; 32],
        })
        .collect();
    ScipSnapshot {
        metadata: index.metadata,
        sources: Vec::new(),
        documents,
        external_symbols: index.external_symbols,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_index_documents_occurrences_and_symbols() {
        let occ_def = encode::occurrence(&[0, 9, 22], "local 0", 1, Some(&[0, 0, 2, 1]));
        let occ_ref = encode::occurrence(
            &[1, 2, 7],
            "rust-analyzer cargo demo 0.1 demo/save().",
            0,
            Some(&[1, 0, 1, 12]),
        );
        let sym_info = encode::symbol_information(
            "rust-analyzer cargo demo 0.1 demo/save().",
            26,
            "save",
            &[],
        );
        let doc = encode::document(
            "src/lib.rs",
            "Rust",
            &[occ_def, occ_ref],
            &[sym_info],
        );
        let bytes = encode::index(&[doc]);
        let index = ScipIndex::from_bytes(&bytes).expect("parse scip index");
        assert_eq!(index.documents.len(), 1);
        let doc = &index.documents[0];
        assert_eq!(doc.relative_path, "src/lib.rs");
        assert_eq!(doc.language, "Rust");
        assert_eq!(doc.occurrences.len(), 2);
        assert!(doc.occurrences[0].is_definition());
        assert!(!doc.occurrences[1].is_definition());
        assert_eq!(doc.occurrences[1].enclosing_range.unwrap().end_character, 12);
        assert_eq!(
            doc.symbols[0].display_name.as_deref(),
            Some("save")
        );
        assert_eq!(
            parse_scip_symbol_name("rust-analyzer cargo demo 0.1 demo/save()."),
            Some("save".to_string())
        );
    }

    #[test]
    fn maps_monikers_to_canonical_nodes_and_filters_external() {
        use crate::lang::{ExtractedSymbol, LanguageId};
        use code_model::{SourceSpan, Visibility};

        let sym_span = SourceSpan {
            file: "src/lib.rs".to_string(),
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 20,
        };
        let symbol = ExtractedSymbol {
            file: "src/lib.rs".to_string(),
            kind: NodeKind::Function,
            subkind: None,
            name: "save".to_string(),
            qualified_name: "save".to_string(),
            owner_name: None,
            visibility: Visibility::Public,
            span: sym_span,
            signature_text: String::new(),
            body_span: None,
            normalized_ast_hash: 0,
            body_ast_hash: None,
            body_tokens: Vec::new(),
        };
        let moniker = "rust-analyzer cargo demo 0.1 demo/save().";
        let occ_def = encode::occurrence(&[0, 3, 7], moniker, 1, Some(&[0, 0, 3, 1]));
        let occ_ref = encode::occurrence(&[1, 2, 7], moniker, 0, Some(&[1, 0, 2, 15]));
        let occ_ext = encode::occurrence(
            &[2, 2, 6],
            "rust-analyzer cargo std 0.1 vec/Vec#",
            0,
            Some(&[2, 0, 2, 15]),
        );
        let doc = encode::document(
            "src/lib.rs",
            "Rust",
            &[occ_def, occ_ref, occ_ext],
            &[encode::symbol_information(moniker, 17, "save", &[])],
        );
        let mut external = Vec::new();
        encode::field_string(1, "rust-analyzer cargo std 0.1 vec/Vec#", &mut external);
        let mut bytes = encode::index(&[doc]);
        encode::field_bytes(3, &external, &mut bytes);
        let index = ScipIndex::from_bytes(&bytes).unwrap();
        let snap = snapshot_from_index(index);
        let mut files = HashMap::new();
        files.insert(
            "src/lib.rs".to_string(),
            ScipFileSymbols {
                symbols: vec![symbol],
                content_hash: None,
            },
        );
        let mapped = MappedScipSnapshot::map(&snap, &files);
        assert_eq!(mapped.symbols_by_moniker.len(), 1);
        assert!(mapped.symbols_by_moniker.contains_key(moniker));
        assert!(!mapped.symbols_by_moniker.contains_key("rust-analyzer cargo std 0.1 vec/Vec#"));
        let defs = mapped.definitions_at("src/lib.rs", 1, 4);
        assert_eq!(defs.len(), 1);
        assert_eq!(
            defs[0].canonical_id.as_deref(),
            Some("sym:src/lib.rs:save")
        );
        let refs = mapped.references_at("src/lib.rs", 2, 3);
        assert_eq!(refs.len(), 1);
        // External reference must not produce an edge.
        assert!(mapped.edges.iter().all(|e| e.to != "rust-analyzer cargo std 0.1 vec/Vec#"));
        let _ = LanguageId::Rust;
    }

    #[test]
    fn detects_stale_documents_and_degrades() {
        let moniker = "rust-analyzer cargo demo 0.1 demo/save().";
        let doc = encode::document(
            "src/lib.rs",
            "Rust",
            &[encode::occurrence(&[0, 3, 7], moniker, 1, Some(&[0, 0, 2, 1]))],
            &[],
        );
        let index = ScipIndex::from_bytes(&encode::index(&[doc])).unwrap();
        let mut snap = ScipSnapshot::from_index(
            index,
            Path::new("/definitely/missing"),
        );
        snap.documents[0].content_hash = ContentHash::hash_bytes(b"old").0;
        let current = ContentHash::hash_bytes(b"new");
        assert!(!snap.is_fresh("src/lib.rs", Some(current)));
        let mut files = HashMap::new();
        files.insert(
            "src/lib.rs".to_string(),
            ScipFileSymbols {
                symbols: Vec::new(),
                content_hash: Some(current),
            },
        );
        let mapped = MappedScipSnapshot::map(&snap, &files);
        assert!(mapped.stale_files.contains("src/lib.rs"));
        assert!(mapped.edges.is_empty());
    }

    #[test]
    fn normalizes_subproject_paths_and_drops_escaping_entries() {
        let mut index = ScipIndex {
            metadata: None,
            documents: vec![
                ScipDocument {
                    relative_path: "./handlers\\invoice.go".to_string(),
                    language: "Go".to_string(),
                    ..Default::default()
                },
                ScipDocument {
                    relative_path: "../../../etc/passwd".to_string(),
                    language: "Go".to_string(),
                    ..Default::default()
                },
            ],
            external_symbols: Vec::new(),
        };
        index.normalize_paths("services/billing");
        assert_eq!(index.documents.len(), 1);
        assert_eq!(
            index.documents[0].relative_path,
            "services/billing/handlers/invoice.go"
        );
    }

    #[test]
    fn merge_deduplicates_documents_and_external_symbols() {
        let idx_a = ScipIndex {
            metadata: None,
            documents: vec![ScipDocument {
                relative_path: "services/api/main.go".to_string(),
                language: "Go".to_string(),
                ..Default::default()
            }],
            external_symbols: vec![ScipSymbolInformation {
                symbol: "scip-go gomod std fmt/Println().".to_string(),
                display_name: Some("Println".to_string()),
                ..Default::default()
            }],
        };
        let idx_b = ScipIndex {
            metadata: Some(ScipMetadata {
                tool_name: "scip-go".to_string(),
                ..Default::default()
            }),
            documents: vec![
                ScipDocument {
                    relative_path: "services/api/main.go".to_string(),
                    language: "Go".to_string(),
                    position_encoding: 2,
                    ..Default::default()
                },
                ScipDocument {
                    relative_path: "apps/web/index.ts".to_string(),
                    language: "TypeScript".to_string(),
                    ..Default::default()
                },
            ],
            external_symbols: vec![ScipSymbolInformation {
                symbol: "scip-go gomod std fmt/Println().".to_string(),
                display_name: Some("Println".to_string()),
                ..Default::default()
            }],
        };

        let merged = ScipIndex::merge(vec![idx_a, idx_b]);
        assert_eq!(
            merged.metadata.as_ref().map(|m| m.tool_name.as_str()),
            Some("scip-go")
        );
        assert_eq!(merged.documents.len(), 2);
        assert_eq!(merged.documents[0].relative_path, "apps/web/index.ts");
        assert_eq!(merged.documents[1].relative_path, "services/api/main.go");
        assert_eq!(merged.documents[1].position_encoding, 2);
        assert_eq!(merged.external_symbols.len(), 1);
    }

    #[test]
    fn snapshot_retains_per_target_sources_and_merges_incrementally() {
        let base_dir = Path::new("/definitely/missing");
        let rust_idx = ScipIndex {
            metadata: Some(ScipMetadata {
                tool_name: "rust-analyzer".to_string(),
                ..Default::default()
            }),
            documents: vec![ScipDocument {
                relative_path: "src/lib.rs".to_string(),
                language: "Rust".to_string(),
                ..Default::default()
            }],
            external_symbols: Vec::new(),
        };
        let go_idx = ScipIndex {
            metadata: Some(ScipMetadata {
                tool_name: "scip-go".to_string(),
                ..Default::default()
            }),
            documents: vec![ScipDocument {
                relative_path: "main.go".to_string(),
                language: "Go".to_string(),
                ..Default::default()
            }],
            external_symbols: Vec::new(),
        };
        let initial = ScipSnapshot::from_target_indexes(
            vec![
                (
                    ScipSourceMetadata {
                        pack_id: "rust".to_string(),
                        root: "backend".to_string(),
                        metadata: None,
                    },
                    rust_idx,
                ),
                (
                    ScipSourceMetadata {
                        pack_id: "go".to_string(),
                        root: "services/billing".to_string(),
                        metadata: None,
                    },
                    go_idx,
                ),
            ],
            base_dir,
        );
        assert_eq!(initial.sources.len(), 2);
        assert_eq!(
            initial.sources[0].metadata.as_ref().map(|m| m.tool_name.as_str()),
            Some("rust-analyzer")
        );
        assert_eq!(
            initial.sources[1].metadata.as_ref().map(|m| m.tool_name.as_str()),
            Some("scip-go")
        );
        assert_eq!(initial.documents.len(), 2);
        assert_eq!(initial.documents[0].document.relative_path, "backend/src/lib.rs");
        assert_eq!(
            initial.documents[1].document.relative_path,
            "services/billing/main.go"
        );

        // Incremental update replacing only the Go target preserves Rust documents and provenance.
        let go_update = ScipSnapshot::from_target_indexes(
            vec![(
                ScipSourceMetadata {
                    pack_id: "go".to_string(),
                    root: "services/billing".to_string(),
                    metadata: None,
                },
                ScipIndex {
                    metadata: Some(ScipMetadata {
                        tool_name: "scip-go".to_string(),
                        tool_version: "2.0".to_string(),
                        ..Default::default()
                    }),
                    documents: vec![ScipDocument {
                        relative_path: "main.go".to_string(),
                        language: "Go".to_string(),
                        position_encoding: 2,
                        ..Default::default()
                    }],
                    external_symbols: Vec::new(),
                },
            )],
            base_dir,
        );
        let merged = initial.merge_with(go_update);
        assert_eq!(merged.documents.len(), 2);
        assert_eq!(merged.sources.len(), 2);
        let go_src = merged
            .sources
            .iter()
            .find(|s| s.pack_id == "go")
            .expect("go source");
        assert_eq!(
            go_src.metadata.as_ref().map(|m| m.tool_version.as_str()),
            Some("2.0")
        );
        assert_eq!(
            merged
                .document("services/billing/main.go")
                .unwrap()
                .document
                .position_encoding,
            2
        );
        assert!(merged.document("backend/src/lib.rs").is_some());
    }
}
