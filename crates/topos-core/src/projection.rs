use crate::ast_diff::{diff_symbol_nodes, slice_span, unified_diff};
use crate::boundary::ContentHash;
use crate::lang::{ExtractedSymbol, ParsedFile, ensure_symbol_fingerprints};
use crate::parsed::{ParsedOutcome, ParsedStateCache};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;
use topos_protocol::{EditOp, NodeDelta, NodeRole, SourceSpan, StructuralHunk, SystemDelta};

pub type ProjectionKey = (Option<String>, Option<String>, String);

#[derive(Debug, Clone, Default)]
pub struct NodeProjection {
    pub structural_hunks: Vec<StructuralHunk>,
    pub text_diff: Option<String>,
}

fn parsed_for(
    cache: &ParsedStateCache,
    path: &str,
    hash_hex: Option<&String>,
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
    cache: &ParsedStateCache,
) -> Result<NodeProjection> {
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
        let Some(a_pf) = parsed_for(cache, &span.file, node.after_content_hash.as_ref())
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
        let Some(b_pf) = parsed_for(cache, &span.file, node.before_content_hash.as_ref())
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
    let Some(b_pf) = parsed_for(cache, &b_span.file, node.before_content_hash.as_ref()) else {
        return Ok(NodeProjection::default());
    };
    let Some(a_pf) = parsed_for(cache, &a_span.file, node.after_content_hash.as_ref()) else {
        return Ok(NodeProjection::default());
    };

    let before_ids: Vec<String> = node
        .related_ids
        .get("before_id")
        .cloned()
        .into_iter()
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
    parsed_cache: &ParsedStateCache,
    projection_cache: &mut HashMap<ProjectionKey, NodeProjection>,
) -> Result<()> {
    for node in &mut delta.nodes {
        if node.role != NodeRole::Changed {
            continue;
        }
        if node.structural_hunks.is_some() || node.text_diff.is_some() {
            continue;
        }
        let key: ProjectionKey = (
            node.before_content_hash.clone(),
            node.after_content_hash.clone(),
            node.id.clone(),
        );
        if let Some(proj) = projection_cache.get(&key).cloned() {
            node.structural_hunks = Some(proj.structural_hunks);
            node.text_diff = proj.text_diff;
            continue;
        }
        let proj = materialize_node_projection(node, parsed_cache)?;
        node.structural_hunks = Some(proj.structural_hunks.clone());
        node.text_diff = proj.text_diff.clone();
        projection_cache.insert(key, proj);
    }
    Ok(())
}

/// Materializes projections for a single node in place.
pub fn materialize_node_in_place(
    node: &mut NodeDelta,
    parsed_cache: &ParsedStateCache,
    projection_cache: &mut HashMap<ProjectionKey, NodeProjection>,
) -> Result<()> {
    if node.role != NodeRole::Changed {
        return Ok(());
    }
    if node.structural_hunks.is_some() || node.text_diff.is_some() {
        return Ok(());
    }
    let key: ProjectionKey = (
        node.before_content_hash.clone(),
        node.after_content_hash.clone(),
        node.id.clone(),
    );
    if let Some(proj) = projection_cache.get(&key).cloned() {
        node.structural_hunks = Some(proj.structural_hunks);
        node.text_diff = proj.text_diff;
        return Ok(());
    }
    let proj = materialize_node_projection(node, parsed_cache)?;
    node.structural_hunks = Some(proj.structural_hunks.clone());
    node.text_diff = proj.text_diff.clone();
    projection_cache.insert(key, proj);
    Ok(())
}
