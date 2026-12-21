//! Shared semantic enrichment layer.
//!
//! Resolved semantic edges (from persistent LSP sessions) upgrade tree-sitter `Approximate`
//! edges to `Exact` without emitting duplicate or conflicting pairs.

use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, Fidelity, Resolution, SystemDelta,
};
use code_analysis::lang::LanguageId;
use std::collections::{BTreeSet, HashSet};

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

/// Applies semantic evidence to an edge list: upgrades approximate edges to exact, adds
/// missing compiler-resolved edges, and collapses duplicate/conflicting edges.
pub fn apply_semantic_resolution_to_edges(
    resolution: &SemanticResolution,
    edges: &mut Vec<EdgeDelta>,
    node_ids: &HashSet<&str>,
) {
    // Exact triples from semantic evidence whose endpoints exist in the delta. Removed edges
    // stay owned by tree-sitter and are never synthesized or upgraded from head-only LSP data.
    let mut semantic_edges: Vec<EdgeDelta> = resolution
        .edges
        .iter()
        .filter(|edge| {
            edge.change != EdgeChange::Removed
                && node_ids.contains(edge.from.as_str())
                && node_ids.contains(edge.to.as_str())
        })
        .cloned()
        .collect();

    // Upgrade existing tree-sitter edges in place so their EdgeChange and EdgeKind are
    // preserved: semantic evidence only changes the resolution, never the diff classification.
    let mut kept: Vec<EdgeDelta> = Vec::new();
    let mut seen: HashSet<(String, String, EdgeKind, EdgeChange)> = HashSet::new();
    for mut edge in std::mem::take(edges) {
        let triple = (edge.from.clone(), edge.to.clone(), edge.kind);
        if edge.change == EdgeChange::Removed {
            edge.resolution = Resolution::Approximate;
            if seen.insert((edge.from.clone(), edge.to.clone(), edge.kind, edge.change)) {
                kept.push(edge);
            }
            continue;
        }
        // Prefer an exact-triple match; otherwise match the same endpoints so tree-sitter's
        // EdgeKind and EdgeChange survive an exact upgrade.
        let matched_idx = semantic_edges
            .iter()
            .position(|s| {
                s.from == edge.from && s.to == edge.to && s.kind == edge.kind
            })
            .or_else(|| {
                semantic_edges
                    .iter()
                    .position(|s| s.from == edge.from && s.to == edge.to)
            });
        if let Some(idx) = matched_idx {
            semantic_edges.remove(idx);
            edge.resolution = Resolution::Exact;
        } else if edge.resolution != Resolution::Exact
            && resolution.exact_keys.contains(&triple)
        {
            edge.resolution = Resolution::Exact;
        }
        if !seen.insert((edge.from.clone(), edge.to.clone(), edge.kind, edge.change)) {
            continue;
        }
        kept.push(edge);
    }

    for mut edge in semantic_edges {
        edge.resolution = Resolution::Exact;
        let key = (edge.from.clone(), edge.to.clone(), edge.kind, edge.change);
        if seen.insert(key) {
            kept.push(edge);
        }
    }

    // Final safety: never retain non-removed approximate duplicates of an exact triple.
    // Removed edges are explicitly exempt because tree-sitter owns their inclusion.
    let exact_triples: HashSet<(String, String, EdgeKind)> = kept
        .iter()
        .filter(|e| e.resolution == Resolution::Exact)
        .map(|e| (e.from.clone(), e.to.clone(), e.kind))
        .collect();
    kept.retain(|e| {
        e.change == EdgeChange::Removed
            || e.resolution == Resolution::Exact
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
    let symbol_ids: HashSet<&str> = delta.symbols.iter().map(|s| s.id.as_str()).collect();
    apply_semantic_resolution_to_edges(resolution, &mut delta.edges, &symbol_ids);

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

/// Utility that maps a file path to its Topo Code language key.
pub fn language_key_for_path(path: &str) -> Option<&'static str> {
    LanguageId::from_path(path).map(|lang| lang.key())
}
