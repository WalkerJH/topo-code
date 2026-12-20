use crate::ast_diff::{diff_symbol_nodes, slice_span, unified_diff};
use code_analysis::boundary::ContentHash;
use code_analysis::lang::{ExtractedSymbol, ParsedFile, ensure_symbol_fingerprints};
use code_analysis::parsed::{ParsedOutcome, ParsedStateCache};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use change_model::{
    EditOp, NodeDelta, NodeRole, RelatedKind, SourceSpan, StructuralHunk, SystemDelta,
};

pub type ProjectionKey = (Option<String>, Option<String>, String);

/// Internal per-node content-hash keys captured while computing a delta.
///
/// These keys intentionally live outside the serialized change model so the wire surface does
/// not expose projection cache internals, while `ProjectionCache` can still key entries by
/// before/after file content hashes.
#[derive(Debug, Clone, Default)]
pub struct ProjectionKeys {
    keys: HashMap<String, ProjectionKey>,
    parsed_entries: HashMap<String, HashSet<ContentHash>>,
}

impl ProjectionKeys {
    pub fn insert(
        &mut self,
        node_id: String,
        before_content_hash: Option<String>,
        after_content_hash: Option<String>,
    ) {
        self.keys.insert(
            node_id.clone(),
            (before_content_hash, after_content_hash, node_id),
        );
    }

    /// Records a parsed-file cache entry needed to lazily materialize this delta's projections.
    pub(crate) fn record_parsed_entry(&mut self, path: &str, content_hash: Option<&str>) {
        let Some(hash) = content_hash.and_then(ContentHash::from_hex) else {
            return;
        };
        self.parsed_entries
            .entry(path.to_string())
            .or_default()
            .insert(hash);
    }

    /// Parsed-file entries referenced by this delta's lazy projection keys, grouped by path.
    pub fn live_parsed_hashes(&self) -> &HashMap<String, HashSet<ContentHash>> {
        &self.parsed_entries
    }

    pub fn get(&self, node_id: &str) -> Option<&ProjectionKey> {
        self.keys.get(node_id)
    }

    /// Projection cache keys still addressable by this delta.
    pub fn live_projection_keys(&self) -> impl Iterator<Item = &ProjectionKey> {
        self.keys.values()
    }
}

#[derive(Debug, Clone, Default)]
pub struct NodeProjection {
    pub structural_hunks: Vec<StructuralHunk>,
    pub text_diff: Option<String>,
}

/// Per-repository cache of lazily materialized projections keyed by before/after content hashes.
#[derive(Debug, Default)]
pub struct ProjectionCache {
    entries: HashMap<ProjectionKey, NodeProjection>,
}

impl ProjectionCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn get(&self, key: &ProjectionKey) -> Option<&NodeProjection> {
        self.entries.get(key)
    }

    fn insert(&mut self, key: ProjectionKey, projection: NodeProjection) {
        self.entries.insert(key, projection);
    }

    /// Drops cached projections that no longer correspond to a live node key.
    pub fn retain_live_keys(&mut self, keys: &ProjectionKeys) {
        let live: HashSet<&ProjectionKey> = keys.live_projection_keys().collect();
        self.entries.retain(|key, _| live.contains(key));
    }
}

fn parsed_for(
    cache: &ParsedStateCache,
    path: &str,
    hash_hex: Option<&str>,
) -> Option<Arc<ParsedFile>> {
    let hash = ContentHash::from_hex(hash_hex?)?;
    match cache.get(path, hash) {
        Some(ParsedOutcome::Parsed(pf)) if pf.path == path => Some(Arc::clone(pf)),
        _ => None,
    }
}

fn find_symbol(
    pf: &ParsedFile,
    ids: &[String],
    span: &SourceSpan,
    name: &str,
    qualified_name: &str,
) -> Option<ExtractedSymbol> {
    for id in ids {
        if let Some(s) = pf.symbols.iter().find(|s| s.canonical_id() == *id) {
            return Some(s.clone());
        }
    }
    if let Some(s) = pf.symbols.iter().find(|s| {
        s.span.start_byte == span.start_byte && s.span.end_byte == span.end_byte
    }) {
        return Some(s.clone());
    }
    pf.symbols
        .iter()
        .find(|s| s.qualified_name == qualified_name)
        .or_else(|| pf.symbols.iter().find(|s| s.name == name))
        .cloned()
}

/// Materializes a single node's structural/text diff projection from the shared parsed-state
/// cache, keyed by the node's before/after content hashes.
pub fn materialize_node_projection(
    node: &NodeDelta,
    key: &ProjectionKey,
    cache: &ParsedStateCache,
) -> Result<NodeProjection> {
    let before_hash = key.0.as_deref();
    let after_hash = key.1.as_deref();
    if node.role != NodeRole::Changed {
        return Ok(NodeProjection::default());
    }
    let before_span = node.before_span.as_ref();
    let after_span = node.after_span.as_ref();
    let created = node.ops.contains(&EditOp::Created) || before_span.is_none();
    let deleted = node.ops.contains(&EditOp::Deleted) || after_span.is_none();

    if created && !deleted {
        let Some(span) = after_span else {
            return Ok(NodeProjection::default());
        };
        let Some(a_pf) = parsed_for(cache, &span.file, after_hash)
        else {
            return Ok(NodeProjection::default());
        };
        let a_text = slice_span(&a_pf.source, span);
        let diff = unified_diff(&a_pf.path, &a_pf.path, "", a_text, 1, span.start_line);
        return Ok(NodeProjection {
            structural_hunks: Vec::new(),
            text_diff: Some(diff),
        });
    }
    if deleted && !created {
        let Some(span) = before_span else {
            return Ok(NodeProjection::default());
        };
        let Some(b_pf) = parsed_for(cache, &span.file, before_hash)
        else {
            return Ok(NodeProjection::default());
        };
        let b_text = slice_span(&b_pf.source, span);
        let diff = unified_diff(&b_pf.path, &b_pf.path, b_text, "", span.start_line, 1);
        return Ok(NodeProjection {
            structural_hunks: Vec::new(),
            text_diff: Some(diff),
        });
    }

    let (Some(b_span), Some(a_span)) = (before_span, after_span) else {
        return Ok(NodeProjection::default());
    };
    let Some(b_pf) = parsed_for(cache, &b_span.file, before_hash) else {
        return Ok(NodeProjection::default());
    };
    let Some(a_pf) = parsed_for(cache, &a_span.file, after_hash) else {
        return Ok(NodeProjection::default());
    };

    let before_ids: Vec<String> = node
        .related_symbols
        .iter()
        .filter(|rel| rel.kind == RelatedKind::BeforeId)
        .map(|rel| rel.id.clone())
        .chain(std::iter::once(node.id.clone()))
        .collect();
    let after_ids = vec![node.id.clone()];
    let Some(mut b_sym) = find_symbol(
        &b_pf,
        &before_ids,
        b_span,
        &node.name,
        &node.qualified_name,
    ) else {
        let b_text = slice_span(&b_pf.source, b_span);
        let a_text = slice_span(&a_pf.source, a_span);
        let diff = unified_diff(
            &b_pf.path,
            &a_pf.path,
            b_text,
            a_text,
            b_span.start_line,
            a_span.start_line,
        );
        return Ok(NodeProjection {
            structural_hunks: Vec::new(),
            text_diff: Some(diff),
        });
    };
    let Some(mut a_sym) = find_symbol(
        &a_pf,
        &after_ids,
        a_span,
        &node.name,
        &node.qualified_name,
    ) else {
        let b_text = slice_span(&b_pf.source, b_span);
        let a_text = slice_span(&a_pf.source, a_span);
        let diff = unified_diff(
            &b_pf.path,
            &a_pf.path,
            b_text,
            a_text,
            b_span.start_line,
            a_span.start_line,
        );
        return Ok(NodeProjection {
            structural_hunks: Vec::new(),
            text_diff: Some(diff),
        });
    };
    ensure_symbol_fingerprints(&b_pf, &mut b_sym);
    ensure_symbol_fingerprints(&a_pf, &mut a_sym);
    let diff_res = diff_symbol_nodes(
        b_pf.lang.adapter(),
        &b_pf.tree,
        &b_pf.source,
        &b_sym.span,
        b_sym.body_span.as_ref(),
        &b_sym.signature_text,
        b_sym.normalized_ast_hash,
        b_sym.body_ast_hash,
        &a_pf.tree,
        &a_pf.source,
        &a_sym.span,
        a_sym.body_span.as_ref(),
        &a_sym.signature_text,
        a_sym.normalized_ast_hash,
        a_sym.body_ast_hash,
        true,
    );
    Ok(NodeProjection {
        structural_hunks: diff_res.structural_hunks,
        text_diff: Some(diff_res.text_diff),
    })
}

/// Materializes projections for all changed nodes in `delta`, reusing content-hash-keyed cache
/// entries so repeated folds over identical file content do not recompute projections.
pub fn materialize_delta_projections_with_cache(
    delta: &mut SystemDelta,
    projection_keys: &ProjectionKeys,
    parsed_cache: &ParsedStateCache,
    projection_cache: &mut ProjectionCache,
) -> Result<()> {
    for node in &mut delta.nodes {
        if node.role != NodeRole::Changed {
            continue;
        }
        if node.structural_hunks.is_some() || node.text_diff.is_some() {
            continue;
        }
        let key: ProjectionKey = projection_keys
            .get(&node.id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing projection key for changed node {}", node.id))?;
        if let Some(proj) = projection_cache.get(&key).cloned() {
            node.structural_hunks = Some(proj.structural_hunks);
            node.text_diff = proj.text_diff;
            continue;
        }
        let proj = materialize_node_projection(node, &key, parsed_cache)?;
        node.structural_hunks = Some(proj.structural_hunks.clone());
        node.text_diff = proj.text_diff.clone();
        projection_cache.insert(key, proj);
    }
    Ok(())
}

/// Materializes projections for a single node in place.
pub fn materialize_node_in_place(
    node: &mut NodeDelta,
    projection_keys: &ProjectionKeys,
    parsed_cache: &ParsedStateCache,
    projection_cache: &mut ProjectionCache,
) -> Result<()> {
    if node.role != NodeRole::Changed {
        return Ok(());
    }
    if node.structural_hunks.is_some() || node.text_diff.is_some() {
        return Ok(());
    }
    let key: ProjectionKey = projection_keys
        .get(&node.id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing projection key for changed node {}", node.id))?;
    if let Some(proj) = projection_cache.get(&key).cloned() {
        node.structural_hunks = Some(proj.structural_hunks);
        node.text_diff = proj.text_diff;
        return Ok(());
    }
    let proj = materialize_node_projection(node, &key, parsed_cache)?;
    node.structural_hunks = Some(proj.structural_hunks.clone());
    node.text_diff = proj.text_diff.clone();
    projection_cache.insert(key, proj);
    Ok(())
}
