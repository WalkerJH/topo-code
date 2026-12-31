use crate::boundary::FileClassifier;
use crate::lang::{
    ExtractedCall, ExtractedImport, ExtractedSymbol, ExtractedTypeRef, LanguageId, ParseOptions,
};
use crate::parsed::{ParsedOutcome, parse_source_outcome_uncached};
pub use crate::snapshot::{
    FileStamp, IndexBatchStatus, IndexRefreshStats, PersistFn, SnapshotState,
};
use crate::workspace::discover_package_roots;
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    pub path: String,
    pub lang: LanguageId,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<ExtractedImport>,
    pub calls: Vec<ExtractedCall>,
    pub type_refs: Vec<ExtractedTypeRef>,
}

#[derive(Debug, Default)]
pub(crate) struct InvertedLookup {
    callers_by_callee: HashMap<String, HashSet<usize>>,
    type_refs_by_name: HashMap<String, HashSet<usize>>,
    /// `name -> [(file_idx, symbol_idx)]` for position-based reference resolution.
    symbols_by_name: HashMap<String, Vec<(usize, usize)>>,
    /// `repo-relative path -> file_idx` for direct symbol/id lookups.
    by_path: HashMap<String, usize>,
}

impl InvertedLookup {
    pub(crate) fn add_file(&mut self, idx: usize, file: &IndexedFile) {
        self.by_path.insert(file.path.clone(), idx);
        for call in &file.calls {
            if let Some(set) = self.callers_by_callee.get_mut(&call.callee) {
                set.insert(idx);
            } else {
                let mut set = HashSet::new();
                set.insert(idx);
                self.callers_by_callee.insert(call.callee.clone(), set);
            }
        }
        for tref in &file.type_refs {
            if let Some(set) = self.type_refs_by_name.get_mut(&tref.type_name) {
                set.insert(idx);
            } else {
                let mut set = HashSet::new();
                set.insert(idx);
                self.type_refs_by_name.insert(tref.type_name.clone(), set);
            }
        }
        for (sym_idx, sym) in file.symbols.iter().enumerate() {
            if let Some(list) = self.symbols_by_name.get_mut(&sym.name) {
                list.push((idx, sym_idx));
            } else {
                self.symbols_by_name
                    .insert(sym.name.clone(), vec![(idx, sym_idx)]);
            }
        }
    }

    pub(crate) fn remove_file(&mut self, idx: usize, file: &IndexedFile) {
        self.by_path.remove(&file.path);
        for call in &file.calls {
            if let Some(set) = self.callers_by_callee.get_mut(&call.callee) {
                set.remove(&idx);
                if set.is_empty() {
                    self.callers_by_callee.remove(&call.callee);
                }
            }
        }
        for tref in &file.type_refs {
            if let Some(set) = self.type_refs_by_name.get_mut(&tref.type_name) {
                set.remove(&idx);
                if set.is_empty() {
                    self.type_refs_by_name.remove(&tref.type_name);
                }
            }
        }
        for sym in &file.symbols {
            if let Some(list) = self.symbols_by_name.get_mut(&sym.name) {
                list.retain(|&(file_idx, _)| file_idx != idx);
                if list.is_empty() {
                    self.symbols_by_name.remove(&sym.name);
                }
            }
        }
    }

    pub(crate) fn symbols_named(&self, name: &str) -> &[(usize, usize)] {
        self.symbols_by_name
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Repo-wide index of unchanged files.
#[derive(Debug, Default)]
pub struct RepoIndex {
    pub files: Vec<IndexedFile>,
    pub package_roots: Vec<String>,
    pub(crate) lookup: std::sync::OnceLock<InvertedLookup>,
}

impl RepoIndex {
    /// Indexes all supported files in `repo`, skipping `exclude_paths`.
    pub fn build(repo: &Path, exclude_paths: &HashSet<String>) -> Result<Self> {
        Self::build_filtered(repo, exclude_paths, None)
    }

    /// Indexes unchanged files in `repo` that mention any name in `candidate_names`,
    /// skipping `exclude_paths`.
    pub fn build_matching(
        repo: &Path,
        exclude_paths: &HashSet<String>,
        candidate_names: &HashSet<String>,
    ) -> Result<Self> {
        if candidate_names.is_empty() {
            return Ok(Self::default());
        }
        Self::build_filtered(repo, exclude_paths, Some(candidate_names))
    }

    fn build_filtered(
        repo: &Path,
        exclude_paths: &HashSet<String>,
        candidate_names: Option<&HashSet<String>>,
    ) -> Result<Self> {
        let classifier = FileClassifier::new(repo);
        let target_files: Vec<(String, LanguageId)> = classifier
            .list_supported_files()?
            .into_iter()
            .filter(|(p, _)| !exclude_paths.contains(p))
            .collect();

        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };

        let files: Vec<IndexedFile> = target_files
            .par_iter()
            .filter_map(|(rel_path, lang)| {
                let full_path = repo.join(rel_path);
                let source = std::fs::read_to_string(&full_path).ok()?;
                if let Some(names) = candidate_names {
                    if !names.iter().any(|name| source.contains(name.as_str())) {
                        return None;
                    }
                }
                parse_indexed_file_from_source(rel_path, *lang, &source, parse_opts)
            })
            .collect();

        let package_roots = discover_package_roots(repo, files.iter().map(|f| f.path.as_str()));

        Ok(Self {
            files,
            package_roots,
            lookup: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn lookup(&self) -> &InvertedLookup {
        self.lookup.get_or_init(|| {
            let mut lookup = InvertedLookup::default();
            for (idx, file) in self.files.iter().enumerate() {
                lookup.add_file(idx, file);
            }
            lookup
        })
    }

    /// Looks up an indexed symbol by its canonical Topo Code node id.
    pub fn symbol_by_canonical_id(
        &self,
        canonical_id: &str,
    ) -> Option<(&IndexedFile, &ExtractedSymbol)> {
        let rest = canonical_id.strip_prefix("sym:")?;
        let (file_path, _) = rest.rsplit_once(':')?;
        let &idx = self.lookup().by_path.get(file_path)?;
        let file = self.files.get(idx)?;
        let symbol = file
            .symbols
            .iter()
            .find(|symbol| symbol.canonical_id() == canonical_id)?;
        Some((file, symbol))
    }

    /// Looks up an indexed symbol in a known source file by its canonical node id.
    /// Avoids scanning all indexed files when the path is already known.
    pub fn symbol_by_canonical_id_in_file(
        &self,
        file_path: &str,
        canonical_id: &str,
    ) -> Option<&ExtractedSymbol> {
        let lookup = self.lookup();
        let &idx = lookup.by_path.get(file_path)?;
        let file = self.files.get(idx)?;
        file.symbols
            .iter()
            .find(|symbol| symbol.canonical_id() == canonical_id)
    }

    /// Returns candidate files that call any of `callees` or reference any of `type_names`,
    /// ordered by their position in the index. Read-only query used by change analysis for
    /// unchanged-caller enrichment.
    pub fn candidate_files_for_names<'a>(
        &'a self,
        callees: impl IntoIterator<Item = &'a str>,
        type_names: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a IndexedFile> {
        let lookup = self.lookup();
        let mut indices: BTreeSet<usize> = BTreeSet::new();
        for name in callees {
            if let Some(indices_for_name) = lookup.callers_by_callee.get(name) {
                indices.extend(indices_for_name.iter().copied());
            }
        }
        for name in type_names {
            if let Some(indices_for_name) = lookup.type_refs_by_name.get(name) {
                indices.extend(indices_for_name.iter().copied());
            }
        }
        indices
            .into_iter()
            .filter_map(|idx| self.files.get(idx))
            .collect()
    }
}

pub(crate) fn indexed_file_from_outcome(
    rel_path: &str,
    lang: LanguageId,
    outcome: &ParsedOutcome,
) -> Option<IndexedFile> {
    let ParsedOutcome::Parsed(pf) = outcome else {
        return None;
    };
    if pf.has_errors {
        return None;
    }
    Some(IndexedFile {
        path: rel_path.to_string(),
        lang,
        symbols: pf.symbols.clone(),
        imports: pf.imports.clone(),
        calls: pf.calls.clone(),
        type_refs: pf.type_refs.clone(),
    })
}

pub(crate) fn parse_indexed_file_from_source(
    rel_path: &str,
    lang: LanguageId,
    source: &str,
    parse_opts: ParseOptions,
) -> Option<IndexedFile> {
    let outcome = parse_source_outcome_uncached(rel_path, lang, source, parse_opts);
    indexed_file_from_outcome(rel_path, lang, &outcome)
}
