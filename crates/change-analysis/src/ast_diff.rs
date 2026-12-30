use change_model::{EditOp, RecommendedView, SourceSpan, StructuralHunk};
use code_analysis::lang::{
    LanguageAdapter, hash_normalized_ast, is_comment_kind, node_text, token_hash,
};
use similar::TextDiff;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use tree_sitter::{Node, Tree};

/// Minimum number of named AST nodes required for a subtree to count as a
/// meaningful preserved structural unit (prevents matching stray `return null`).
pub const MIN_SUBTREE_MASS: usize = 6;

const PRESERVATION_REWRITE_MAX: f32 = 0.45;

#[derive(Debug, Clone)]
pub struct NodeDiffResult {
    pub ops: Vec<EditOp>,
    pub preservation_ratio: f32,
    pub fragmentation: usize,
    pub recommended_view: RecommendedView,
    pub structural_hunks: Vec<StructuralHunk>,
    pub text_diff: String,
}

#[derive(Debug, Clone)]
pub(crate) struct SubtreeEntry {
    pub hash: u64,
    pub mass: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct DeletedCallerData {
    pub deleted_subtrees: Vec<SubtreeEntry>,
    pub deleted_tokens: Vec<u64>,
}

/// Computes the substantial subtrees and leaf tokens deleted from a modified caller's
/// `before` body (i.e. not preserved in its `after` body).
pub(crate) fn compute_deleted_caller_data(
    adapter: &dyn LanguageAdapter,
    before_tree: &Tree,
    before_source: &str,
    before_span: &SourceSpan,
    before_body_span: Option<&SourceSpan>,
    after_tree: &Tree,
    after_source: &str,
    after_span: &SourceSpan,
    after_body_span: Option<&SourceSpan>,
) -> Option<DeletedCallerData> {
    let b_span = before_body_span.unwrap_or(before_span);
    let a_span = after_body_span.unwrap_or(after_span);
    let b_node = adapter.block_contents_node(find_node_for_span(before_tree.root_node(), b_span)?);
    let a_node = adapter.block_contents_node(find_node_for_span(after_tree.root_node(), a_span)?);

    let mut before_entries = Vec::new();
    collect_subtrees(adapter, b_node, before_source, false, &mut before_entries);
    let mut after_entries = Vec::new();
    collect_subtrees(adapter, a_node, after_source, false, &mut after_entries);

    before_entries.sort_by_key(|x| std::cmp::Reverse(x.mass));
    after_entries.sort_by_key(|x| std::cmp::Reverse(x.mass));

    let mut after_by_hash: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, e) in after_entries.iter().enumerate() {
        after_by_hash.entry(e.hash).or_default().push(idx);
    }

    let mut matched_before_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_after_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_before_entries: Vec<(usize, usize, usize)> = Vec::new();

    for b_entry in &before_entries {
        if overlaps_sorted(&matched_before_ranges, b_entry.start_byte, b_entry.end_byte) {
            continue;
        }
        if let Some(candidates) = after_by_hash.get(&b_entry.hash) {
            for &a_idx in candidates {
                let a_entry = &after_entries[a_idx];
                if overlaps_sorted(&matched_after_ranges, a_entry.start_byte, a_entry.end_byte) {
                    continue;
                }
                insert_sorted_range(
                    &mut matched_before_ranges,
                    b_entry.start_byte,
                    b_entry.end_byte,
                );
                insert_sorted_range(
                    &mut matched_after_ranges,
                    a_entry.start_byte,
                    a_entry.end_byte,
                );
                matched_before_entries.push((b_entry.start_byte, b_entry.end_byte, b_entry.mass));
                break;
            }
        }
    }

    // Also mark small preserved direct-child statements (e.g. `return total;`) so they
    // don't pollute `deleted_tokens`.
    let b_stmts = named_non_comment_children(b_node);
    let a_stmts = named_non_comment_children(a_node);
    let mut a_stmt_hashes: HashMap<u64, usize> = HashMap::new();
    for &a_s in &a_stmts {
        if !overlaps_sorted(&matched_after_ranges, a_s.start_byte(), a_s.end_byte()) {
            *a_stmt_hashes
                .entry(hash_normalized_ast(a_s, after_source))
                .or_default() += 1;
        }
    }
    for &b_s in &b_stmts {
        if overlaps_sorted(&matched_before_ranges, b_s.start_byte(), b_s.end_byte()) {
            continue;
        }
        let h = hash_normalized_ast(b_s, before_source);
        if let Some(cnt) = a_stmt_hashes.get_mut(&h)
            && *cnt > 0
        {
            *cnt -= 1;
            insert_sorted_range(&mut matched_before_ranges, b_s.start_byte(), b_s.end_byte());
        }
    }

    let mut deleted_subtrees = Vec::new();
    for b_entry in before_entries {
        if is_contained_in_sorted(&matched_before_ranges, b_entry.start_byte, b_entry.end_byte) {
            continue;
        }
        let matched_inside: usize = matched_before_entries
            .iter()
            .filter(|&&(ms, me, _)| ms >= b_entry.start_byte && me <= b_entry.end_byte)
            .map(|&(_, _, m)| m)
            .sum();
        let unmatched_mass = b_entry.mass.saturating_sub(matched_inside);
        if unmatched_mass >= MIN_SUBTREE_MASS && unmatched_mass * 2 > b_entry.mass {
            deleted_subtrees.push(b_entry);
        }
    }

    let mut deleted_tokens = Vec::new();
    collect_tokens_outside_ranges(
        b_node,
        before_source,
        &matched_before_ranges,
        &mut deleted_tokens,
    );

    if deleted_subtrees.is_empty() && deleted_tokens.len() < 8 {
        return None;
    }

    Some(DeletedCallerData {
        deleted_subtrees,
        deleted_tokens,
    })
}

/// Scores how strongly a newly added function/method's body matches substantial
/// deleted subtrees (or ordered deleted token sequences) from a modified caller.
pub(crate) fn score_extracted_body(
    adapter: &dyn LanguageAdapter,
    deleted: &DeletedCallerData,
    helper_tree: &Tree,
    helper_source: &str,
    helper_span: &SourceSpan,
    helper_body_span: Option<&SourceSpan>,
    helper_tokens: &[u64],
) -> Option<f32> {
    let h_span = helper_body_span.unwrap_or(helper_span);
    let h_node = adapter.block_contents_node(find_node_for_span(helper_tree.root_node(), h_span)?);

    let mut helper_entries = Vec::new();
    let (helper_mass, _) =
        collect_subtrees(adapter, h_node, helper_source, false, &mut helper_entries);
    if helper_mass < MIN_SUBTREE_MASS {
        return None;
    }

    // 1. Exact deleted-subtree matching (highest confidence)
    if !deleted.deleted_subtrees.is_empty() {
        helper_entries.sort_by_key(|x| std::cmp::Reverse(x.mass));
        let mut deleted_by_hash: HashMap<u64, Vec<usize>> = HashMap::new();
        for (idx, d) in deleted.deleted_subtrees.iter().enumerate() {
            deleted_by_hash.entry(d.hash).or_default().push(idx);
        }

        let mut matched_helper_ranges: Vec<(usize, usize)> = Vec::new();
        let mut used_deleted_ranges: Vec<(usize, usize)> = Vec::new();
        let mut matched_mass = 0usize;

        for h_entry in &helper_entries {
            if overlaps_sorted(&matched_helper_ranges, h_entry.start_byte, h_entry.end_byte) {
                continue;
            }
            if let Some(candidates) = deleted_by_hash.get(&h_entry.hash) {
                for &d_idx in candidates {
                    let d_entry = &deleted.deleted_subtrees[d_idx];
                    if overlaps_sorted(&used_deleted_ranges, d_entry.start_byte, d_entry.end_byte) {
                        continue;
                    }
                    insert_sorted_range(
                        &mut matched_helper_ranges,
                        h_entry.start_byte,
                        h_entry.end_byte,
                    );
                    insert_sorted_range(
                        &mut used_deleted_ranges,
                        d_entry.start_byte,
                        d_entry.end_byte,
                    );
                    matched_mass += h_entry.mass;
                    break;
                }
            }
        }

        let effective_mass = if adapter.is_block_kind(h_node.kind()) {
            helper_mass.saturating_sub(1).max(1)
        } else {
            helper_mass.max(1)
        };
        let subtree_ratio = (matched_mass as f32 / effective_mass as f32).clamp(0.0, 1.0);
        if matched_mass >= MIN_SUBTREE_MASS && subtree_ratio >= 0.50 {
            return Some(subtree_ratio);
        }
    }

    // 2. Ordered deleted-token LCS fallback (handles parameter / receiver renames on extraction)
    if helper_tokens.len() >= 8 && deleted.deleted_tokens.len() >= 8 {
        let overlap = multiset_overlap(&deleted.deleted_tokens, helper_tokens);
        let overlap_ratio = overlap as f32 / helper_tokens.len() as f32;
        if overlap >= 7
            && overlap_ratio >= 0.70
            && deleted.deleted_tokens.len() <= 2000
            && helper_tokens.len() <= 2000
        {
            let lcs = lcs_len(&deleted.deleted_tokens, helper_tokens);
            let lcs_ratio = lcs as f32 / helper_tokens.len() as f32;
            if lcs >= 7 && lcs_ratio >= 0.70 {
                return Some(lcs_ratio * 0.9);
            }
        }
    }

    None
}

fn collect_tokens_outside_ranges(
    node: Node,
    source: &str,
    excluded_ranges: &[(usize, usize)],
    out: &mut Vec<u64>,
) {
    if is_comment_kind(node.kind()) {
        return;
    }
    if is_contained_in_sorted(excluded_ranges, node.start_byte(), node.end_byte()) {
        return;
    }
    if node.child_count() == 0 {
        if let Some(h) = token_hash(node, source) {
            out.push(h);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tokens_outside_ranges(child, source, excluded_ranges, out);
    }
}

fn multiset_overlap(a: &[u64], b: &[u64]) -> usize {
    let mut counts: HashMap<u64, usize> = HashMap::with_capacity(a.len());
    for &t in a {
        *counts.entry(t).or_default() += 1;
    }
    let mut overlap = 0usize;
    for &t in b {
        if let Some(c) = counts.get_mut(&t)
            && *c > 0
        {
            *c -= 1;
            overlap += 1;
        }
    }
    overlap
}

fn lcs_len(a: &[u64], b: &[u64]) -> usize {
    let (shorter, longer) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let m = shorter.len();
    let mut prev = vec![0usize; m + 1];
    let mut curr = vec![0usize; m + 1];
    for &x in longer {
        for (j, &y) in shorter.iter().enumerate() {
            curr[j + 1] = if x == y {
                prev[j] + 1
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

pub fn diff_symbol_nodes(
    adapter: &dyn LanguageAdapter,
    before_tree: &Tree,
    before_source: &str,
    before_span: &SourceSpan,
    before_body_span: Option<&SourceSpan>,
    before_sig: &str,
    before_hash: u64,
    before_body_hash: Option<u64>,
    after_tree: &Tree,
    after_source: &str,
    after_span: &SourceSpan,
    after_body_span: Option<&SourceSpan>,
    after_sig: &str,
    after_hash: u64,
    after_body_hash: Option<u64>,
    include_projection: bool,
) -> NodeDiffResult {
    let before_text = slice_span(before_source, before_span);
    let after_text = slice_span(after_source, after_span);
    let text_diff = if include_projection {
        unified_diff(
            &before_span.file,
            &after_span.file,
            before_text,
            after_text,
            before_span.start_line,
            after_span.start_line,
        )
    } else {
        String::new()
    };

    // 1. Cosmetic-only fast path (identical normalized AST)
    if before_hash == after_hash {
        return NodeDiffResult {
            ops: vec![EditOp::CosmeticOnly],
            preservation_ratio: 1.0,
            fragmentation: 0,
            recommended_view: RecommendedView::Collapsed,
            structural_hunks: if include_projection {
                vec![StructuralHunk::UnchangedBlock {
                    before_lines: (before_span.start_line, before_span.end_line),
                    after_lines: (after_span.start_line, after_span.end_line),
                    line_count: after_span.end_line.saturating_sub(after_span.start_line) + 1,
                }]
            } else {
                Vec::new()
            },
            text_diff,
        };
    }

    let mut ops = Vec::new();
    if before_sig != after_sig {
        ops.push(EditOp::SignatureChanged);
    }

    // Locate the AST nodes to compare (prefer body spans if both exist, else full symbol spans).
    let b_span = before_body_span.unwrap_or(before_span);
    let a_span = after_body_span.unwrap_or(after_span);

    let b_node = find_node_for_span(before_tree.root_node(), b_span);
    let a_node = find_node_for_span(after_tree.root_node(), a_span);

    let (Some(b_node), Some(a_node)) = (b_node, a_node) else {
        ops.push(EditOp::BodyEdited);
        return NodeDiffResult {
            ops,
            preservation_ratio: 0.5,
            fragmentation: 1,
            recommended_view: RecommendedView::TextDiff,
            structural_hunks: Vec::new(),
            text_diff,
        };
    };

    // If bodies are identical and only signature changed:
    if before_body_span.is_some()
        && after_body_span.is_some()
        && match (before_body_hash, after_body_hash) {
            (Some(bh), Some(ah)) => bh == ah,
            _ => {
                hash_normalized_ast(b_node, before_source)
                    == hash_normalized_ast(a_node, after_source)
            }
        }
    {
        return NodeDiffResult {
            ops,
            preservation_ratio: 1.0,
            fragmentation: 0,
            recommended_view: RecommendedView::TextDiff,
            structural_hunks: Vec::new(),
            text_diff,
        };
    }

    // 2. Check for leaf-literal-only edits (strings, regexes, templates).
    // Literal-only hunks capture body changes only; fall back to text diff when the signature also changed.
    if !ops.contains(&EditOp::SignatureChanged) {
        if let Some(literal_hunks) =
            detect_literal_only_diffs(adapter, b_node, before_source, a_node, after_source)
        {
            ops.push(EditOp::BodyEdited);
            return NodeDiffResult {
                ops,
                preservation_ratio: 0.95,
                fragmentation: literal_hunks.len(),
                recommended_view: RecommendedView::Structural,
                structural_hunks: if include_projection {
                    literal_hunks
                } else {
                    Vec::new()
                },
                text_diff,
            };
        }
    }

    // 3. Check for wrapper / unwrapper transforms
    if let Some((wrapper_hunk, p_ratio)) =
        detect_wrapper(adapter, b_node, before_source, a_node, after_source)
    {
        ops.push(EditOp::Wrapped);
        return NodeDiffResult {
            ops,
            preservation_ratio: p_ratio,
            fragmentation: 1,
            recommended_view: RecommendedView::Structural,
            structural_hunks: if include_projection {
                vec![wrapper_hunk]
            } else {
                Vec::new()
            },
            text_diff,
        };
    }

    if let Some((unwrapper_hunk, p_ratio)) =
        detect_wrapper(adapter, a_node, after_source, b_node, before_source)
    {
        if let StructuralHunk::Wrapper {
            wrapper_kind,
            preserved_before_lines,
            preserved_after_lines,
            preserved_line_count,
            ..
        } = unwrapper_hunk
        {
            ops.push(EditOp::Unwrapped);
            return NodeDiffResult {
                ops,
                preservation_ratio: p_ratio,
                fragmentation: 1,
                recommended_view: RecommendedView::Structural,
                structural_hunks: if include_projection {
                    vec![StructuralHunk::Unwrapper {
                        removed_wrapper_kind: wrapper_kind,
                        preserved_before_lines: preserved_after_lines,
                        preserved_after_lines: preserved_before_lines,
                        preserved_line_count,
                    }]
                } else {
                    Vec::new()
                },
                text_diff,
            };
        }
    }

    // 4. General top-down subtree matching with Minimum Subtree Mass.
    // Direct members of declaration bodies (interface properties, struct fields,
    // enum variants, ...) are always eligible anchors even when they are smaller
    // than MIN_SUBTREE_MASS, so adding/removing one member doesn't make the whole
    // declaration look rewritten.
    let mut before_entries = Vec::new();
    let (before_mass, _) =
        collect_subtrees(adapter, b_node, before_source, false, &mut before_entries);
    let total_before = before_mass.max(1);
    let mut after_entries = Vec::new();
    let (after_mass, _) =
        collect_subtrees(adapter, a_node, after_source, false, &mut after_entries);
    let total_after = after_mass.max(1);

    // Sort descending by mass so we greedily anchor on the largest intact blocks first.
    before_entries.sort_by_key(|x| std::cmp::Reverse(x.mass));
    after_entries.sort_by_key(|x| std::cmp::Reverse(x.mass));

    let mut after_by_hash: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, e) in after_entries.iter().enumerate() {
        after_by_hash.entry(e.hash).or_default().push(idx);
    }

    let mut matched_before_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_after_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_pairs: Vec<(&SubtreeEntry, &SubtreeEntry)> = Vec::new();
    let mut matched_mass = 0usize;

    for b_entry in &before_entries {
        if overlaps_sorted(&matched_before_ranges, b_entry.start_byte, b_entry.end_byte) {
            continue;
        }
        if let Some(candidates) = after_by_hash.get(&b_entry.hash) {
            for &a_idx in candidates {
                let a_entry = &after_entries[a_idx];
                if overlaps_sorted(&matched_after_ranges, a_entry.start_byte, a_entry.end_byte) {
                    continue;
                }
                insert_sorted_range(
                    &mut matched_before_ranges,
                    b_entry.start_byte,
                    b_entry.end_byte,
                );
                insert_sorted_range(
                    &mut matched_after_ranges,
                    a_entry.start_byte,
                    a_entry.end_byte,
                );
                matched_mass += b_entry.mass;
                matched_pairs.push((b_entry, a_entry));
                break;
            }
        }
    }

    let preservation_ratio =
        ((2.0 * matched_mass as f32) / (total_before + total_after) as f32).clamp(0.0, 1.0);

    // Sort matched pairs by `after` position and merge adjacent unchanged blocks
    // separated only by whitespace, braces, or punctuation.
    matched_pairs.sort_by_key(|(_, a)| a.start_byte);
    let merged_blocks = merge_contiguous_matches(after_source, &matched_pairs);

    // Estimate fragmentation: count distinct substantive gaps around merged unchanged blocks.
    let fragmentation = compute_fragmentation(
        after_source,
        a_node.start_byte(),
        a_node.end_byte(),
        &merged_blocks,
    );

    let (body_op, recommended_view) = if preservation_ratio < PRESERVATION_REWRITE_MAX {
        (EditOp::BodyRewritten, RecommendedView::Replacement)
    } else {
        (EditOp::BodyEdited, RecommendedView::TextDiff)
    };

    ops.push(body_op);

    NodeDiffResult {
        ops,
        preservation_ratio,
        fragmentation,
        recommended_view,
        structural_hunks: Vec::new(),
        text_diff,
    }
}

/// Detects when a contiguous high-mass sequence of statements from `before_body`
/// is preserved intact inside a wrapping control-flow node in `after_body`.
fn detect_wrapper(
    adapter: &dyn LanguageAdapter,
    before_body: Node,
    before_source: &str,
    after_body: Node,
    after_source: &str,
) -> Option<(StructuralHunk, f32)> {
    let before_body = adapter.block_contents_node(before_body);
    let after_body = adapter.block_contents_node(after_body);
    let before_stmts = named_non_comment_children(before_body);
    if before_stmts.is_empty() {
        return None;
    }

    let before_stmt_hashes: Vec<u64> = before_stmts
        .iter()
        .map(|n| hash_normalized_ast(*n, before_source))
        .collect();
    let before_mass: usize = before_stmts.iter().map(|n| subtree_mass(*n)).sum();
    if before_mass < MIN_SUBTREE_MASS {
        return None;
    }

    // Search descendant blocks inside `after_body` for a block containing the intact `before_stmts`.
    let mut stack: Vec<(Node, &str, Node)> = Vec::new();
    let mut cursor = after_body.walk();
    for child in after_body.named_children(&mut cursor) {
        stack.push((child, child.kind(), child));
    }

    while let Some((node, wrapper_kind, wrapper_root)) = stack.pop() {
        if adapter.is_block_kind(node.kind()) && node.id() != after_body.id() {
            let inner_stmts = named_non_comment_children(adapter.block_contents_node(node));
            if inner_stmts.len() >= before_stmt_hashes.len() {
                let inner_hashes: Vec<u64> = inner_stmts
                    .iter()
                    .map(|n| hash_normalized_ast(*n, after_source))
                    .collect();
                if let Some(pos) = find_subslice(&inner_hashes, &before_stmt_hashes) {
                    // `before_stmts` is non-empty here (guarded above), but degrade
                    // gracefully instead of panicking if that invariant ever shifts.
                    let first_b = before_stmts.first()?;
                    let last_b = before_stmts.last()?;
                    let first_a = inner_stmts[pos];
                    let last_a = inner_stmts[pos + before_stmt_hashes.len() - 1];
                    let preserved_lines = (last_a.end_position().row + 1)
                        .saturating_sub(first_a.start_position().row);

                    let total_after_mass = subtree_mass(after_body).max(1);
                    let p_ratio = ((2.0 * before_mass as f32)
                        / (before_mass + total_after_mass) as f32)
                        .clamp(0.0, 1.0);

                    return Some((
                        StructuralHunk::Wrapper {
                            wrapper_kind: wrapper_kind.to_string(),
                            outer_lines: (
                                wrapper_root.start_position().row + 1,
                                wrapper_root.end_position().row + 1,
                            ),
                            preserved_before_lines: (
                                first_b.start_position().row + 1,
                                last_b.end_position().row + 1,
                            ),
                            preserved_after_lines: (
                                first_a.start_position().row + 1,
                                last_a.end_position().row + 1,
                            ),
                            preserved_line_count: preserved_lines,
                        },
                        p_ratio,
                    ));
                }
            }
        }

        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            let next_wrapper = if adapter.is_wrapper_kind(child.kind()) {
                (child.kind(), child)
            } else {
                (wrapper_kind, wrapper_root)
            };
            stack.push((child, next_wrapper.0, next_wrapper.1));
        }
    }

    None
}

/// Checks if two ASTs have identical structure except for literal leaf values
/// (strings, template strings, regexes).
fn detect_literal_only_diffs(
    adapter: &dyn LanguageAdapter,
    b: Node,
    b_src: &str,
    a: Node,
    a_src: &str,
) -> Option<Vec<StructuralHunk>> {
    let mut hunks = Vec::new();
    if !compare_literals_only(adapter, b, b_src, a, a_src, &mut hunks) || hunks.is_empty() {
        return None;
    }
    Some(hunks)
}

fn compare_literals_only(
    adapter: &dyn LanguageAdapter,
    b: Node,
    b_src: &str,
    a: Node,
    a_src: &str,
    out: &mut Vec<StructuralHunk>,
) -> bool {
    if b.kind() != a.kind() {
        return false;
    }
    if adapter.is_literal_kind(b.kind()) {
        let bt = node_text(b, b_src);
        let at = node_text(a, a_src);
        if bt != at {
            let before_lines = (b.start_position().row + 1, b.end_position().row + 1);
            let after_lines = (a.start_position().row + 1, a.end_position().row + 1);
            let diff = inline_text_diff(bt, at);
            let before_ctx = slice_enclosing_lines(b_src, before_lines.0, before_lines.1);
            let after_ctx = slice_enclosing_lines(a_src, after_lines.0, after_lines.1);
            let context_diff = unified_diff(
                "",
                "",
                &before_ctx,
                &after_ctx,
                before_lines.0,
                after_lines.0,
            );
            out.push(StructuralHunk::LiteralDiff {
                node_kind: b.kind().to_string(),
                before_lines,
                after_lines,
                diff,
                context_diff: Some(context_diff),
            });
        }
        return true;
    }

    let mut b_cursor = b.walk();
    let mut a_cursor = a.walk();
    let mut b_iter = b
        .children(&mut b_cursor)
        .filter(|c| !is_comment_kind(c.kind()));
    let mut a_iter = a
        .children(&mut a_cursor)
        .filter(|c| !is_comment_kind(c.kind()));
    let mut any_children = false;

    loop {
        match (b_iter.next(), a_iter.next()) {
            (Some(bc), Some(ac)) => {
                any_children = true;
                if !compare_literals_only(adapter, bc, b_src, ac, a_src, out) {
                    return false;
                }
            }
            (None, None) => break,
            _ => return false,
        }
    }
    if !any_children {
        return node_text(b, b_src) == node_text(a, a_src);
    }
    true
}

#[derive(Debug, Clone)]
struct MergedBlock {
    after_start_byte: usize,
    after_end_byte: usize,
}

fn is_trivial_gap(text: &str) -> bool {
    text.lines().all(|line| {
        let code = line.split("//").next().unwrap_or("");
        code.chars()
            .all(|c| c.is_whitespace() || matches!(c, '{' | '}' | '(' | ')' | ';' | ','))
    })
}

fn merge_contiguous_matches(
    after_source: &str,
    matched: &[(&SubtreeEntry, &SubtreeEntry)],
) -> Vec<MergedBlock> {
    let mut blocks: Vec<MergedBlock> = Vec::new();
    for (_b, a) in matched {
        if let Some(last) = blocks.last_mut() {
            if a.start_byte >= last.after_end_byte {
                let between = &after_source[last.after_end_byte..a.start_byte];
                if is_trivial_gap(between) {
                    last.after_end_byte = a.end_byte;
                    continue;
                }
            }
        }
        blocks.push(MergedBlock {
            after_start_byte: a.start_byte,
            after_end_byte: a.end_byte,
        });
    }
    blocks
}

fn compute_fragmentation(
    after_source: &str,
    after_start: usize,
    after_end: usize,
    blocks: &[MergedBlock],
) -> usize {
    if blocks.is_empty() {
        return 1;
    }
    let mut gaps = 0usize;
    let mut cursor = after_start;
    for blk in blocks {
        if blk.after_start_byte > cursor {
            let gap = &after_source[cursor..blk.after_start_byte];
            if !is_trivial_gap(gap) {
                gaps += 1;
            }
        }
        cursor = blk.after_end_byte;
    }
    if after_end > cursor {
        let gap = &after_source[cursor..after_end];
        if !is_trivial_gap(gap) {
            gaps += 1;
        }
    }
    gaps
}

/// Collects named subtrees meeting `MIN_SUBTREE_MASS`, returning `(mass, hash)` for `node`.
/// Direct members of declaration bodies are eligible regardless of mass so that
/// small members (e.g. interface properties) can anchor preservation.
fn collect_subtrees(
    adapter: &dyn LanguageAdapter,
    node: Node,
    source: &str,
    is_direct_member: bool,
    out: &mut Vec<SubtreeEntry>,
) -> (usize, u64) {
    if is_comment_kind(node.kind()) {
        return (0, 0);
    }

    let mut hasher = DefaultHasher::new();
    node.kind().hash(&mut hasher);

    if node.child_count() == 0 {
        node_text(node, source).hash(&mut hasher);
        let mass = if node.is_named() { 1 } else { 0 };
        return (mass, hasher.finish());
    }

    let mut mass = if node.is_named() { 1 } else { 0 };
    let mut cursor = node.walk();
    let mut prev: Option<Node> = None;
    let child_is_member = adapter.is_member_container_kind(node.kind());

    for child in node.children(&mut cursor) {
        if is_comment_kind(child.kind()) {
            continue;
        }
        if let Some(p) = prev {
            // Ignore trailing commas before closing delimiters (purely cosmetic formatting)
            if !(p.kind() == "," && matches!(child.kind(), ")" | "]" | "}" | ">")) {
                let (c_mass, c_hash) = collect_subtrees(adapter, p, source, child_is_member, out);
                mass += c_mass;
                c_hash.hash(&mut hasher);
            }
        }
        prev = Some(child);
    }
    if let Some(p) = prev {
        let (c_mass, c_hash) = collect_subtrees(adapter, p, source, child_is_member, out);
        mass += c_mass;
        c_hash.hash(&mut hasher);
    }

    let hash = hasher.finish();
    if node.is_named() && (mass >= MIN_SUBTREE_MASS || is_direct_member) {
        out.push(SubtreeEntry {
            hash,
            mass,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
        });
    }

    (mass, hash)
}

pub fn subtree_mass(node: Node) -> usize {
    if is_comment_kind(node.kind()) {
        return 0;
    }
    let mut count = if node.is_named() { 1 } else { 0 };
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        count += subtree_mass(child);
    }
    count
}

fn find_node_for_span<'a>(root: Node<'a>, span: &SourceSpan) -> Option<Node<'a>> {
    let mut node = root.descendant_for_byte_range(span.start_byte, span.end_byte)?;
    while let Some(parent) = node.parent() {
        if parent.start_byte() == span.start_byte && parent.end_byte() == span.end_byte {
            node = parent;
        } else {
            break;
        }
    }
    Some(node)
}

fn named_non_comment_children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|c| !is_comment_kind(c.kind()))
        .collect()
}

fn find_subslice(haystack: &[u64], needle: &[u64]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn overlaps_sorted(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    let idx = ranges.partition_point(|&(s, _)| s < end);
    idx > 0 && ranges[idx - 1].1 > start
}

fn is_contained_in_sorted(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    let idx = ranges.partition_point(|&(s, _)| s <= start);
    idx > 0 && ranges[idx - 1].1 >= end
}

fn insert_sorted_range(ranges: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    let idx = ranges.partition_point(|&(s, _)| s < end);
    ranges.insert(idx, (start, end));
}

pub fn slice_span<'a>(source: &'a str, span: &SourceSpan) -> &'a str {
    let start = span.start_byte.min(source.len());
    let end = span.end_byte.min(source.len());
    if start <= end {
        &source[start..end]
    } else {
        ""
    }
}

pub fn unified_diff(
    before_file: &str,
    after_file: &str,
    before: &str,
    after: &str,
    before_start_line: usize,
    after_start_line: usize,
) -> String {
    let raw = TextDiff::from_lines(before, after)
        .unified_diff()
        .header(&format!("a/{before_file}"), &format!("b/{after_file}"))
        .to_string();

    let before_offset = before_start_line.saturating_sub(1);
    let after_offset = after_start_line.saturating_sub(1);
    if before_offset == 0 && after_offset == 0 {
        return raw;
    }

    let mut out = String::with_capacity(raw.len() + 16);
    for segment in raw.split_inclusive('\n') {
        let (line, ending) = match segment.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (segment, ""),
        };
        if let Some(shifted) = shift_hunk_header(
            line,
            before_offset,
            after_offset,
            before.is_empty(),
            after.is_empty(),
        ) {
            out.push_str(&shifted);
        } else {
            out.push_str(line);
        }
        out.push_str(ending);
    }
    out
}

fn shift_hunk_header(
    line: &str,
    before_offset: usize,
    after_offset: usize,
    before_empty: bool,
    after_empty: bool,
) -> Option<String> {
    let inner = line.strip_prefix("@@ ")?.strip_suffix(" @@")?;
    let mut parts = inner.split_whitespace();
    let old_part = parts.next()?;
    let new_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let old_shifted = shift_hunk_range(old_part, '-', before_offset, before_empty)?;
    let new_shifted = shift_hunk_range(new_part, '+', after_offset, after_empty)?;
    Some(format!("@@ {old_shifted} {new_shifted} @@"))
}

fn shift_hunk_range(part: &str, prefix: char, offset: usize, is_empty: bool) -> Option<String> {
    let rest = part.strip_prefix(prefix)?;
    let (start_str, len_opt) = match rest.split_once(',') {
        Some((s, l)) => (s, Some(l)),
        None => (rest, None),
    };
    let start: usize = start_str.parse().ok()?;
    let shifted = if start == 0 && len_opt == Some("0") {
        if is_empty { 0 } else { offset }
    } else {
        start + offset
    };
    match len_opt {
        Some(len) => Some(format!("{prefix}{shifted},{len}")),
        None => Some(format!("{prefix}{shifted}")),
    }
}

fn slice_enclosing_lines(source: &str, start_line: usize, end_line: usize) -> String {
    let start_idx = start_line.saturating_sub(1);
    let end_idx = end_line.saturating_sub(1);
    let mut out = String::new();
    for (idx, line) in source.lines().enumerate() {
        if idx > end_idx {
            break;
        }
        if idx >= start_idx {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn inline_text_diff(before: &str, after: &str) -> String {
    let mut out = String::new();
    for change in TextDiff::from_words(before, after).iter_all_changes() {
        let val = change.value();
        match change.tag() {
            similar::ChangeTag::Delete => {
                out.push_str("[-");
                out.push_str(val);
                out.push(']');
            }
            similar::ChangeTag::Insert => {
                out.push_str("[+");
                out.push_str(val);
                out.push(']');
            }
            similar::ChangeTag::Equal => out.push_str(val),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_applies_start_line_offsets() {
        let added = unified_diff("a.ts", "a.ts", "", "line1\nline2\n", 1, 42);
        assert!(
            added.contains("@@ -0,0 +42,2 @@"),
            "expected shifted added hunk header, got:\n{added}"
        );

        let deleted = unified_diff("a.ts", "a.ts", "line1\nline2\n", "", 105, 1);
        assert!(
            deleted.contains("@@ -105,2 +0,0 @@"),
            "expected shifted deleted hunk header, got:\n{deleted}"
        );

        let modified = unified_diff("a.ts", "a.ts", "a\nb\nc\n", "a\nB\nc\n", 20, 30);
        assert!(
            modified.contains("@@ -20,3 +30,3 @@"),
            "expected shifted modified hunk header, got:\n{modified}"
        );
    }

    #[test]
    fn inline_text_diff_has_no_spurious_newlines() {
        let diff = inline_text_diff("\"both\"", "\"callers\"");
        assert!(
            !diff.contains('\n'),
            "unexpected newline in inline diff: {diff:?}"
        );
        assert_eq!(diff, "[-\"both\"][+\"callers\"]");
    }
}
