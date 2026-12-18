//! Shared semantic enrichment layer.
//!
//! Both changed-file edge construction (`engine`) and unchanged-caller enrichment (`enrich`)
//! consume the same [`SemanticEnricher`] so compiler-resolved edges upgrade `Approximate`
//! edges to `Exact` and never emit duplicate or conflicting approximate/exact pairs.

use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, Fidelity, Resolution, SystemDelta,
};
use code_analysis::lang::LanguageId;
use code_analysis::scip::{
    MappedScipSnapshot, ScipFileSymbols, ScipSnapshot, scip_language_to_key,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Compiler-backed edge evidence for a delta.
#[derive(Debug, Clone, Default)]
pub struct SemanticResolution {
    /// Exact resolved edges touching the delta's changed nodes.
    pub edges: Vec<EdgeDelta>,
    /// Exact `(from, to, kind)` triples valid in base/head snapshots.
    pub exact_keys: HashSet<(String, String, EdgeKind)>,
    /// Language keys (`ts`, `rust`, `go`) whose changed documents are semantically indexed.
    pub language_keys: BTreeSet<String>,
}

/// Shared resolver consumed by changed-file edge construction and unchanged-caller enrichment.
pub trait SemanticEnricher: Send + Sync {
    /// Resolves exact edges touching `changed_ids` against the base and head snapshots.
    fn resolve(&self, changed_ids: &HashSet<String>) -> SemanticResolution;

    /// True when semantic evidence confirms an existing edge.
    fn confirms(&self, edge: &EdgeDelta, resolution: &SemanticResolution) -> bool {
        let key = (edge.from.clone(), edge.to.clone(), edge.kind);
        match edge.change {
            EdgeChange::Added | EdgeChange::UnchangedImpacted => {
                resolution.exact_keys.contains(&key)
            }
            EdgeChange::Removed => resolution.exact_keys.contains(&key),
        }
    }
}

/// SCIP-backed enricher over mapped base and head snapshots.
#[derive(Debug, Clone, Default)]
pub struct ScipEnricher {
    base_edges: BTreeSet<(String, String, EdgeKind)>,
    head_edges: BTreeSet<(String, String, EdgeKind)>,
    base_stale_files: BTreeSet<String>,
    head_stale_files: BTreeSet<String>,
    base_languages: BTreeSet<&'static str>,
    head_languages: BTreeSet<&'static str>,
    /// Changed file paths and language keys whose head/working doc must be fresh.
    changed_files: Vec<(String, String)>,
    /// Head documents present (fresh) keyed by path, used to detect missing docs.
    head_fresh_files: BTreeSet<String>,
}

impl ScipEnricher {
    /// Builds a resolver from raw base/head snapshots and parsed symbol tables.
    ///
    /// `changed_files` is `(repo-relative-path, language_key)`. If a changed file's document is
    /// missing or stale in the head snapshot, its language degrades to syntax fidelity.
    pub fn new(
        base: Option<&ScipSnapshot>,
        head: Option<&ScipSnapshot>,
        base_files: &HashMap<String, ScipFileSymbols>,
        head_files: &HashMap<String, ScipFileSymbols>,
        changed_files: &[(String, String)],
    ) -> Self {
        let mapped_base = base.map(|snap| MappedScipSnapshot::map(snap, base_files));
        let mapped_head = head.map(|snap| MappedScipSnapshot::map(snap, head_files));

        let to_set = |m: &Option<MappedScipSnapshot>| -> BTreeSet<(String, String, EdgeKind)> {
            m.as_ref()
                .map(|snap| {
                    snap.edges
                        .iter()
                        .map(|e| (e.from.clone(), e.to.clone(), e.kind))
                        .collect()
                })
                .unwrap_or_default()
        };
        let base_edges = to_set(&mapped_base);
        let head_edges = to_set(&mapped_head);
        let base_stale_files = mapped_base
            .as_ref()
            .map(|m| m.stale_files.clone())
            .unwrap_or_default();
        let head_stale_files = mapped_head
            .as_ref()
            .map(|m| m.stale_files.clone())
            .unwrap_or_default();
        let base_languages = mapped_base
            .as_ref()
            .map(|m| m.language_keys.clone())
            .unwrap_or_default();
        let head_languages = mapped_head
            .as_ref()
            .map(|m| m.language_keys.clone())
            .unwrap_or_default();
        let head_fresh_files = mapped_head
            .as_ref()
            .map(|m| {
                m.documents_by_file
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();

        Self {
            base_edges,
            head_edges,
            base_stale_files,
            head_stale_files,
            base_languages,
            head_languages,
            changed_files: changed_files.to_vec(),
            head_fresh_files,
        }
    }

    /// Builds an enricher directly from raw snapshots and parsed symbol maps.
    pub fn from_snapshots(
        base: Option<&ScipSnapshot>,
        head: Option<&ScipSnapshot>,
        base_files: &HashMap<String, ScipFileSymbols>,
        head_files: &HashMap<String, ScipFileSymbols>,
        changed_files: &[(String, String)],
    ) -> Self {
        Self::new(base, head, base_files, head_files, changed_files)
    }

    fn semantic_language_keys(&self) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        let mut degraded: BTreeSet<String> = BTreeSet::new();
        for (path, lang_key) in &self.changed_files {
            let head_ok = self.head_fresh_files.contains(path)
                && !self.head_stale_files.contains(path);
            let base_ok = self.base_stale_files.is_empty() || !self.base_stale_files.contains(path);
            if !head_ok || !base_ok {
                degraded.insert(lang_key.clone());
            } else {
                keys.insert(lang_key.clone());
            }
        }
        // Only keep languages that actually appear in a fresh snapshot.
        let available: BTreeSet<String> = self
            .head_languages
            .iter()
            .chain(self.base_languages.iter())
            .filter(|key| **key == "ts" || **key == "rust" || **key == "go")
            .map(|key| (*key).to_string())
            .collect();
        keys.retain(|key| available.contains(key) && !degraded.contains(key));
        keys
    }

    /// File that owns a canonical node id (`sym:<file>:<qualified>`).
    fn file_of_node<'a>(&self, id: &'a str) -> Option<&'a str> {
        let rest = id.strip_prefix("sym:")?;
        // File paths may contain ':' only rarely; qualified names are separated by the last ':'.
        rest.rsplit_once(':').map(|(file, _)| file)
    }

    fn edge_is_stale(&self, edge: &(String, String, EdgeKind)) -> bool {
        [&edge.0, &edge.1].into_iter().any(|id| {
            self.file_of_node(id).is_some_and(|file| {
                self.base_stale_files.contains(file) || self.head_stale_files.contains(file)
            })
        })
    }
}

impl SemanticEnricher for ScipEnricher {
    fn resolve(&self, changed_ids: &HashSet<String>) -> SemanticResolution {
        let mut edges = Vec::new();
        let mut exact_keys = HashSet::new();
        let mut seen = HashSet::new();

        let mut push_edge = |edge: EdgeDelta, seen: &mut HashSet<(String, String, EdgeKind, EdgeChange)>| {
            if !seen.insert((edge.from.clone(), edge.to.clone(), edge.kind, edge.change)) {
                return;
            }
            exact_keys.insert((edge.from.clone(), edge.to.clone(), edge.kind));
            edges.push(edge);
        };

        // Added / UnchangedImpacted from head against base.
        for key in &self.head_edges {
            let touches_changed = changed_ids.contains(&key.0) || changed_ids.contains(&key.1);
            if !touches_changed {
                continue;
            }
            let change = if self.base_edges.contains(key) {
                EdgeChange::UnchangedImpacted
            } else {
                EdgeChange::Added
            };
            push_edge(
                EdgeDelta {
                    from: key.0.clone(),
                    to: key.1.clone(),
                    kind: key.2,
                    change,
                    resolution: Resolution::Exact,
                },
                &mut seen,
            );
        }

        // Removed edges present in base but absent in head. Skip if any endpoint's document was
        // stale in either snapshot so we never emit false removals while degrading.
        for key in &self.base_edges {
            let touches_changed = changed_ids.contains(&key.0) || changed_ids.contains(&key.1);
            if !touches_changed || self.head_edges.contains(key) {
                continue;
            }
            if self.edge_is_stale(key) || self.base_stale_files.contains(&key.0) {
                continue;
            }
            // If the defining file's document is missing in head, we cannot prove removal.
            if self.file_of_node(&key.1).is_some_and(|file| {
                !self.head_fresh_files.contains(file) && !self.head_stale_files.contains(file)
            }) {
                continue;
            }
            push_edge(
                EdgeDelta {
                    from: key.0.clone(),
                    to: key.1.clone(),
                    kind: key.2,
                    change: EdgeChange::Removed,
                    resolution: Resolution::Exact,
                },
                &mut seen,
            );
        }

        SemanticResolution {
            edges,
            exact_keys,
            language_keys: self.semantic_language_keys(),
        }
    }
}

/// Applies semantic evidence to an edge list: upgrades approximate edges to exact, adds
/// missing compiler-resolved edges, and collapses duplicate/conflicting edges.
pub fn apply_semantic_resolution_to_edges(
    resolution: &SemanticResolution,
    edges: &mut Vec<EdgeDelta>,
    node_ids: &HashSet<&str>,
) {
    // Exact triples from semantic evidence whose endpoints exist in the delta.
    let mut semantic_by_triple: BTreeMap<(String, String, EdgeKind), Vec<EdgeDelta>> =
        BTreeMap::new();
    for edge in &resolution.edges {
        if node_ids.contains(edge.from.as_str()) && node_ids.contains(edge.to.as_str()) {
            semantic_by_triple
                .entry((edge.from.clone(), edge.to.clone(), edge.kind))
                .or_default()
                .push(edge.clone());
        }
    }

    // Remove existing edges for triples that semantic evidence covers; they are reinserted exact.
    // Also upgrade confirmed existing edges.
    let mut kept: Vec<EdgeDelta> = Vec::new();
    let mut seen: HashSet<(String, String, EdgeKind, EdgeChange)> = HashSet::new();
    for mut edge in std::mem::take(edges) {
        let triple = (edge.from.clone(), edge.to.clone(), edge.kind);
        if semantic_by_triple.contains_key(&triple) {
            continue;
        }
        if edge.resolution != Resolution::Exact && resolution.exact_keys.contains(&triple) {
            edge.resolution = Resolution::Exact;
        }
        if !seen.insert((edge.from.clone(), edge.to.clone(), edge.kind, edge.change)) {
            continue;
        }
        kept.push(edge);
    }

    for (_triple, mut semantic_edges) in semantic_by_triple {
        // Prefer Changed (Added/Removed) over UnchangedImpacted when semantic sources overlap.
        semantic_edges.sort_by_key(|e| match e.change {
            EdgeChange::Added => 0,
            EdgeChange::Removed => 1,
            EdgeChange::UnchangedImpacted => 2,
        });
        if let Some(mut edge) = semantic_edges.into_iter().next() {
            edge.resolution = Resolution::Exact;
            let key = (edge.from.clone(), edge.to.clone(), edge.kind, edge.change);
            if seen.insert(key) {
                kept.push(edge);
            }
        }
    }

    // Final safety: never retain approximate duplicates of an exact triple.
    let exact_triples: HashSet<(String, String, EdgeKind)> = kept
        .iter()
        .filter(|e| e.resolution == Resolution::Exact)
        .map(|e| (e.from.clone(), e.to.clone(), e.kind))
        .collect();
    kept.retain(|e| {
        e.resolution == Resolution::Exact
            || !exact_triples.contains(&(e.from.clone(), e.to.clone(), e.kind))
    });

    // Deterministic order matching engine conventions.
    kept.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| edge_kind_rank(a.kind).cmp(&edge_kind_rank(b.kind)))
            .then_with(|| edge_change_rank(a.change).cmp(&edge_change_rank(b.change)))
    });
    *edges = kept;
}

/// Applies semantic evidence to a delta: upgrades approximate edges to exact, adds missing
/// compiler-resolved edges, and collapses duplicate/conflicting edges.
pub fn apply_semantic_resolution(resolution: &SemanticResolution, delta: &mut SystemDelta) {
    let node_ids: HashSet<&str> = delta.nodes.iter().map(|n| n.id.as_str()).collect();
    apply_semantic_resolution_to_edges(resolution, &mut delta.edges, &node_ids);

    // Upgrade fidelity only for language keys already present in the delta.
    for key in &resolution.language_keys {
        if delta.fidelity.contains_key(key) {
            delta.fidelity.insert(key.clone(), Fidelity::Semantic);
        }
    }
}

/// Convenience helper: resolve and apply in one step.
pub fn apply_semantic_enricher(
    enricher: &dyn SemanticEnricher,
    changed_ids: &HashSet<String>,
    delta: &mut SystemDelta,
) {
    let resolution = enricher.resolve(changed_ids);
    apply_semantic_resolution(&resolution, delta);
}

fn edge_kind_rank(kind: EdgeKind) -> u8 {
    match kind {
        EdgeKind::Imports => 0,
        EdgeKind::Calls => 1,
        EdgeKind::ReferencesType => 2,
        EdgeKind::Implements => 3,
        EdgeKind::MemberOf => 4,
        EdgeKind::ReadsWrites => 5,
    }
}

fn edge_change_rank(change: EdgeChange) -> u8 {
    match change {
        EdgeChange::Added => 0,
        EdgeChange::Removed => 1,
        EdgeChange::UnchangedImpacted => 2,
    }
}

/// Utility used by callers building `ScipFileSymbols`: maps a language key for a path.
pub fn language_key_for_path(path: &str) -> Option<&'static str> {
    LanguageId::from_path(path).map(|lang| lang.key())
}

/// Utility: maps a SCIP language string to Topo language key.
pub fn semantic_language_key(scip_language: &str) -> Option<&'static str> {
    scip_language_to_key(scip_language)
}
