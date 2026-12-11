use crate::lang::{hash_normalized_ast, is_comment_kind, node_text};
use similar::TextDiff;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use topos_protocol::{EditOp, RecommendedView, SourceSpan, StructuralHunk};
use tree_sitter::{Node, Tree};

/// Minimum number of named AST nodes required for a subtree to count as a
/// meaningful preserved structural unit (prevents matching stray `return null`).
pub const MIN_SUBTREE_MASS: usize = 6;

const PRESERVATION_STRUCTURAL_MIN: f32 = 0.65;
const PRESERVATION_REWRITE_MAX: f32 = 0.45;
const MAX_STRUCTURAL_FRAGMENTATION: usize = 3;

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
struct SubtreeEntry {
    hash: u64,
    mass: usize,
    start_byte: usize,
    end_byte: usize,
    start_line: usize,
    end_line: usize,
}

pub fn diff_symbol_nodes(
    before_tree: &Tree,
    before_source: &str,
    before_span: &SourceSpan,
    before_body_span: Option<&SourceSpan>,
    before_sig: &str,
    before_hash: u64,
    after_tree: &Tree,
    after_source: &str,
    after_span: &SourceSpan,
    after_body_span: Option<&SourceSpan>,
    after_sig: &str,
    after_hash: u64,
) -> NodeDiffResult {
    let before_text = slice_span(before_source, before_span);
    let after_text = slice_span(after_source, after_span);
    let text_diff = unified_diff(
        &before_span.file,
        &after_span.file,
        before_text,
        after_text,
        before_span.start_line,
        after_span.start_line,
    );

    // 1. Cosmetic-only fast path (identical normalized AST)
    if before_hash == after_hash {
        return NodeDiffResult {
            ops: vec![EditOp::CosmeticOnly],
            preservation_ratio: 1.0,
            fragmentation: 0,
            recommended_view: RecommendedView::Collapsed,
            structural_hunks: vec![StructuralHunk::UnchangedBlock {
                before_lines: (before_span.start_line, before_span.end_line),
                after_lines: (after_span.start_line, after_span.end_line),
                line_count: after_span.end_line.saturating_sub(after_span.start_line) + 1,
            }],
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
        && hash_normalized_ast(b_node, before_source) == hash_normalized_ast(a_node, after_source)
    {
        return NodeDiffResult {
            ops,
            preservation_ratio: 1.0,
            fragmentation: 0,
            recommended_view: RecommendedView::Structural,
            structural_hunks: vec![StructuralHunk::UnchangedBlock {
                before_lines: (b_span.start_line, b_span.end_line),
                after_lines: (a_span.start_line, a_span.end_line),
                line_count: a_span.end_line.saturating_sub(a_span.start_line) + 1,
            }],
            text_diff,
        };
    }

    // 2. Check for leaf-literal-only edits (strings, regexes, templates)
    if let Some(literal_hunks) = detect_literal_only_diffs(b_node, before_source, a_node, after_source)
    {
        ops.push(EditOp::BodyEdited);
        return NodeDiffResult {
            ops,
            preservation_ratio: 0.95,
            fragmentation: literal_hunks.len(),
            recommended_view: RecommendedView::Structural,
            structural_hunks: literal_hunks,
            text_diff,
        };
    }

    // 3. Check for wrapper / unwrapper transforms
    if let Some((wrapper_hunk, p_ratio)) = detect_wrapper(b_node, before_source, a_node, after_source)
    {
        ops.push(EditOp::Wrapped);
        return NodeDiffResult {
            ops,
            preservation_ratio: p_ratio,
            fragmentation: 1,
            recommended_view: RecommendedView::Structural,
            structural_hunks: vec![wrapper_hunk],
            text_diff,
        };
    }

    if let Some((unwrapper_hunk, p_ratio)) =
        detect_wrapper(a_node, after_source, b_node, before_source)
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
                structural_hunks: vec![StructuralHunk::Unwrapper {
                    removed_wrapper_kind: wrapper_kind,
                    preserved_before_lines: preserved_after_lines,
                    preserved_after_lines: preserved_before_lines,
                    preserved_line_count,
                }],
                text_diff,
            };
        }
    }

    // 4. General top-down subtree matching with Minimum Subtree Mass
    let mut before_entries = Vec::new();
    let total_before = collect_subtrees(b_node, before_source, &mut before_entries).0.max(1);
    let mut after_entries = Vec::new();
    let total_after = collect_subtrees(a_node, after_source, &mut after_entries).0.max(1);

    // Sort descending by mass so we greedily anchor on the largest intact blocks first.
    before_entries.sort_by(|x, y| y.mass.cmp(&x.mass));
    after_entries.sort_by(|x, y| y.mass.cmp(&x.mass));

    let mut after_by_hash: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, e) in after_entries.iter().enumerate() {
        after_by_hash.entry(e.hash).or_default().push(idx);
    }

    let mut matched_before_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_after_ranges: Vec<(usize, usize)> = Vec::new();
    let mut matched_pairs: Vec<(&SubtreeEntry, &SubtreeEntry)> = Vec::new();
    let mut matched_mass = 0usize;

    for b_entry in &before_entries {
        if overlaps_any(&matched_before_ranges, b_entry.start_byte, b_entry.end_byte) {
            continue;
        }
        if let Some(candidates) = after_by_hash.get(&b_entry.hash) {
            for &a_idx in candidates {
                let a_entry = &after_entries[a_idx];
                if overlaps_any(&matched_after_ranges, a_entry.start_byte, a_entry.end_byte) {
                    continue;
                }
                matched_before_ranges.push((b_entry.start_byte, b_entry.end_byte));
                matched_after_ranges.push((a_entry.start_byte, a_entry.end_byte));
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
    let fragmentation =
        compute_fragmentation(after_source, a_node.start_byte(), a_node.end_byte(), &merged_blocks);

    let (body_op, recommended_view, structural_hunks) =
        if preservation_ratio >= PRESERVATION_STRUCTURAL_MIN
            && fragmentation <= MAX_STRUCTURAL_FRAGMENTATION
        {
            let hunks = build_structural_hunks(a_node, after_source, &merged_blocks);
            (EditOp::BodyEdited, RecommendedView::Structural, hunks)
        } else if preservation_ratio < PRESERVATION_REWRITE_MAX {
            (EditOp::BodyRewritten, RecommendedView::Replacement, Vec::new())
        } else {
            (EditOp::BodyEdited, RecommendedView::TextDiff, Vec::new())
        };

    ops.push(body_op);

    NodeDiffResult {
        ops,
        preservation_ratio,
        fragmentation,
        recommended_view,
        structural_hunks,
        text_diff,
    }
}

/// Detects when a contiguous high-mass sequence of statements from `before_body`
/// is preserved intact inside a wrapping control-flow node in `after_body`.
fn detect_wrapper(
    before_body: Node,
    before_source: &str,
    after_body: Node,
    after_source: &str,
) -> Option<(StructuralHunk, f32)> {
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

    let total_after_mass = subtree_mass(after_body).max(1);

    // Search descendant blocks inside `after_body` for a block containing the intact `before_stmts`.
    let mut stack = Vec::new();
    let mut cursor = after_body.walk();
    for child in after_body.named_children(&mut cursor) {
        stack.push((child, child.kind().to_string(), child));
    }

    while let Some((node, wrapper_kind, wrapper_root)) = stack.pop() {
        if is_block_kind(node.kind()) && node.start_byte() != after_body.start_byte() {
            let inner_stmts = named_non_comment_children(node);
            if inner_stmts.len() >= before_stmt_hashes.len() {
                let inner_hashes: Vec<u64> = inner_stmts
                    .iter()
                    .map(|n| hash_normalized_ast(*n, after_source))
                    .collect();
                if let Some(pos) = find_subslice(&inner_hashes, &before_stmt_hashes) {
                    let first_b = before_stmts.first().unwrap();
                    let last_b = before_stmts.last().unwrap();
                    let first_a = inner_stmts[pos];
                    let last_a = inner_stmts[pos + before_stmt_hashes.len() - 1];
                    let preserved_lines =
                        (last_a.end_position().row + 1).saturating_sub(first_a.start_position().row);

                    let p_ratio = ((2.0 * before_mass as f32)
                        / (before_mass + total_after_mass) as f32)
                        .clamp(0.0, 1.0);

                    return Some((
                        StructuralHunk::Wrapper {
                            wrapper_kind,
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
            let next_wrapper = if is_wrapper_kind(child.kind()) {
                (child.kind().to_string(), child)
            } else {
                (wrapper_kind.clone(), wrapper_root)
            };
            stack.push((child, next_wrapper.0, next_wrapper.1));
        }
    }

    None
}

/// Checks if two ASTs have identical structure except for literal leaf values
/// (strings, template strings, regexes).
fn detect_literal_only_diffs(
    b: Node,
    b_src: &str,
    a: Node,
    a_src: &str,
) -> Option<Vec<StructuralHunk>> {
    let mut hunks = Vec::new();
    if !compare_literals_only(b, b_src, a, a_src, &mut hunks) || hunks.is_empty() {
        return None;
    }
    Some(hunks)
}

fn compare_literals_only(
    b: Node,
    b_src: &str,
    a: Node,
    a_src: &str,
    out: &mut Vec<StructuralHunk>,
) -> bool {
    if b.kind() != a.kind() {
        return false;
    }
    if is_literal_kind(b.kind()) {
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

    let b_children = non_comment_children(b);
    let a_children = non_comment_children(a);
    if b_children.len() != a_children.len() {
        return false;
    }
    if b_children.is_empty() {
        return node_text(b, b_src) == node_text(a, a_src);
    }

    for (bc, ac) in b_children.into_iter().zip(a_children.into_iter()) {
        if !compare_literals_only(bc, b_src, ac, a_src, out) {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
struct MergedBlock {
    before_start_line: usize,
    before_end_line: usize,
    after_start_byte: usize,
    after_end_byte: usize,
    after_start_line: usize,
    after_end_line: usize,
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
    for (b, a) in matched {
        if let Some(last) = blocks.last_mut() {
            if a.start_byte >= last.after_end_byte {
                let between = &after_source[last.after_end_byte..a.start_byte];
                if is_trivial_gap(between) {
                    last.before_start_line = last.before_start_line.min(b.start_line);
                    last.before_end_line = last.before_end_line.max(b.end_line);
                    last.after_end_byte = a.end_byte;
                    last.after_end_line = last.after_end_line.max(a.end_line);
                    continue;
                }
            }
        }
        blocks.push(MergedBlock {
            before_start_line: b.start_line,
            before_end_line: b.end_line,
            after_start_byte: a.start_byte,
            after_end_byte: a.end_byte,
            after_start_line: a.start_line,
            after_end_line: a.end_line,
        });
    }
    blocks
}

fn build_structural_hunks(
    after_node: Node,
    after_source: &str,
    blocks: &[MergedBlock],
) -> Vec<StructuralHunk> {
    let mut hunks = Vec::new();
    let mut cursor = after_node.start_byte();

    for blk in blocks {
        if blk.after_start_byte > cursor {
            let gap = after_source[cursor..blk.after_start_byte].trim();
            if !is_trivial_gap(gap) {
                let start_line = line_at_byte(after_source, cursor);
                let end_line = line_at_byte(after_source, blk.after_start_byte.saturating_sub(1));
                hunks.push(StructuralHunk::Inserted {
                    after_lines: (start_line, end_line),
                    snippet: gap.to_string(),
                });
            }
        }
        hunks.push(StructuralHunk::UnchangedBlock {
            before_lines: (blk.before_start_line, blk.before_end_line),
            after_lines: (blk.after_start_line, blk.after_end_line),
            line_count: blk.after_end_line.saturating_sub(blk.after_start_line) + 1,
        });
        cursor = blk.after_end_byte;
    }

    if after_node.end_byte() > cursor {
        let gap = after_source[cursor..after_node.end_byte()].trim();
        if !is_trivial_gap(gap) {
            let start_line = line_at_byte(after_source, cursor);
            let end_line = after_node.end_position().row + 1;
            hunks.push(StructuralHunk::Inserted {
                after_lines: (start_line, end_line),
                snippet: gap.to_string(),
            });
        }
    }

    hunks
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

/// Single-pass bottom-up traversal that computes each subtree's named-node mass
/// and normalized structural hash in O(N) time without per-node heap allocations.
fn collect_subtrees(node: Node, source: &str, out: &mut Vec<SubtreeEntry>) -> (usize, u64) {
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

    for child in node.children(&mut cursor) {
        if is_comment_kind(child.kind()) {
            continue;
        }
        if let Some(p) = prev {
            // Ignore trailing commas before closing delimiters (purely cosmetic formatting)
            if !(p.kind() == "," && matches!(child.kind(), ")" | "]" | "}" | ">")) {
                let (c_mass, c_hash) = collect_subtrees(p, source, out);
                mass += c_mass;
                c_hash.hash(&mut hasher);
            }
        }
        prev = Some(child);
    }
    if let Some(p) = prev {
        let (c_mass, c_hash) = collect_subtrees(p, source, out);
        mass += c_mass;
        c_hash.hash(&mut hasher);
    }

    let hash = hasher.finish();
    if node.is_named() && mass >= MIN_SUBTREE_MASS {
        out.push(SubtreeEntry {
            hash,
            mass,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            start_line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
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

fn non_comment_children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| !is_comment_kind(c.kind()))
        .collect()
}

fn is_block_kind(kind: &str) -> bool {
    matches!(kind, "statement_block" | "block")
}

fn is_wrapper_kind(kind: &str) -> bool {
    matches!(
        kind,
        "try_statement"
            | "if_statement"
            | "if_expression"
            | "for_statement"
            | "for_in_statement"
            | "for_expression"
            | "while_statement"
            | "while_expression"
            | "loop_expression"
            | "match_expression"
            | "switch_statement"
            | "closure_expression"
            | "arrow_function"
    )
}

fn is_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "template_string"
            | "regex"
            | "string_literal"
            | "raw_string_literal"
    )
}

fn find_subslice(haystack: &[u64], needle: &[u64]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn overlaps_any(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges.iter().any(|&(s, e)| start < e && end > s)
}

fn line_at_byte(source: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(source.len());
    source[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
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
        assert!(!diff.contains('\n'), "unexpected newline in inline diff: {diff:?}");
        assert_eq!(diff, "[-\"both\"][+\"callers\"]");
    }
}
