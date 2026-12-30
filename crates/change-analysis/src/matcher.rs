use change_model::NodeKind;
use code_analysis::lang::{ExtractedSymbol, ParsedFile, ensure_symbol_fingerprints};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum MatchedEntity {
    /// Same symbol matched in `before` and `after` (possibly moved or renamed).
    Matched {
        before_idx: usize,
        after_idx: usize,
        moved: bool,
        renamed: bool,
    },
    /// Brand-new symbol (optionally detected as extracted from a modified caller in `after`).
    Created {
        after_idx: usize,
        /// Index into `after_symbols` of the modified caller this symbol was extracted from.
        extracted_from: Option<usize>,
    },
    /// Deleted symbol (optionally consolidated into an existing/moved symbol).
    Deleted {
        before_idx: usize,
        consolidated_into: Option<usize>,
    },
}

/// Deterministic entity-identity matcher across `before` and `after` symbols.
///
/// Pass 1: Exact `(file, qualified_name, kind)` match.
/// Pass 2: Same-file rename (identical body hash or high AST token Dice similarity).
/// Pass 3: Cross-file move / move+rename (identical body hash, same-name + high similarity,
///         or compatible-kind + high AST token similarity >= 0.72, including Function <-> Method).
/// Pass 4: Detect duplicate deletions consolidated into a moved/created symbol.
pub fn match_entities_lazy(
    before: &mut [ExtractedSymbol],
    after: &mut [ExtractedSymbol],
    renamed_files: &HashMap<String, String>,
    before_parsed: &HashMap<String, Arc<ParsedFile>>,
    after_parsed: &HashMap<String, Arc<ParsedFile>>,
) -> Vec<MatchedEntity> {
    match_entities_inner(
        before,
        after,
        renamed_files,
        Some((before_parsed, after_parsed)),
    )
}

fn match_entities_inner(
    before: &mut [ExtractedSymbol],
    after: &mut [ExtractedSymbol],
    renamed_files: &HashMap<String, String>,
    parsed: Option<(
        &HashMap<String, Arc<ParsedFile>>,
        &HashMap<String, Arc<ParsedFile>>,
    )>,
) -> Vec<MatchedEntity> {
    let mut matched_before = HashSet::new();
    let mut matched_after = HashSet::new();
    let mut results = Vec::new();

    // Pass 1: Exact identity (accounting for git-detected file renames)
    let mut after_exact: HashMap<(String, String, NodeKind), Vec<usize>> = HashMap::new();
    for (a_idx, a) in after.iter().enumerate() {
        after_exact
            .entry((a.file.clone(), a.qualified_name.clone(), a.kind))
            .or_default()
            .push(a_idx);
    }

    for (b_idx, b) in before.iter().enumerate() {
        let target_file = renamed_files
            .get(&b.file)
            .cloned()
            .unwrap_or_else(|| b.file.clone());
        if let Some(candidates) =
            after_exact.get(&(target_file.clone(), b.qualified_name.clone(), b.kind))
        {
            if let Some(&a_idx) = candidates.iter().find(|&&i| !matched_after.contains(&i)) {
                matched_before.insert(b_idx);
                matched_after.insert(a_idx);
                let moved = b.file != after[a_idx].file;
                results.push(MatchedEntity::Matched {
                    before_idx: b_idx,
                    after_idx: a_idx,
                    moved,
                    renamed: false,
                });
            }
        }
    }

    // Lazily compute AST fingerprints only for symbols that survived Pass 1 without an exact match.
    if let Some((before_parsed, after_parsed)) = parsed {
        for (b_idx, b) in before.iter_mut().enumerate() {
            if !matched_before.contains(&b_idx)
                && let Some(pf) = before_parsed.get(&b.file)
            {
                ensure_symbol_fingerprints(pf, b);
            }
        }
        for (a_idx, a) in after.iter_mut().enumerate() {
            if !matched_after.contains(&a_idx)
                && let Some(pf) = after_parsed.get(&a.file)
            {
                ensure_symbol_fingerprints(pf, a);
            }
        }
    }

    // Lazily populated sorted token multisets so similarity checks need zero HashMap allocations.
    let mut before_sorted: Vec<Option<Vec<u64>>> = vec![None; before.len()];
    let mut after_sorted: Vec<Option<Vec<u64>>> = vec![None; after.len()];

    // Pass 2: Same-file rename (bucket unmatched `after` symbols by file to avoid scanning all files)
    let mut unmatched_after_by_file: HashMap<&str, Vec<usize>> = HashMap::new();
    for (a_idx, a) in after.iter().enumerate() {
        if !matched_after.contains(&a_idx) {
            unmatched_after_by_file
                .entry(a.file.as_str())
                .or_default()
                .push(a_idx);
        }
    }

    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let target_file = renamed_files
            .get(&b.file)
            .map(String::as_str)
            .unwrap_or(b.file.as_str());

        let Some(file_candidates) = unmatched_after_by_file.get(target_file) else {
            continue;
        };

        let mut best: Option<(usize, f32)> = None;
        for &a_idx in file_candidates {
            if matched_after.contains(&a_idx) {
                continue;
            }
            let a = &after[a_idx];
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let score = symbol_similarity_cached(
                b,
                a,
                0.72,
                &mut before_sorted[b_idx],
                &mut after_sorted[a_idx],
            );
            if score >= 0.72 && best.is_none_or(|(_, bs)| score > bs) {
                best = Some((a_idx, score));
            }
        }

        if let Some((a_idx, _)) = best {
            matched_before.insert(b_idx);
            matched_after.insert(a_idx);
            results.push(MatchedEntity::Matched {
                before_idx: b_idx,
                after_idx: a_idx,
                moved: b.file != after[a_idx].file,
                renamed: b.qualified_name != after[a_idx].qualified_name,
            });
        }
    }

    // Pass 3: Cross-file move (or move+rename, including Function <-> Method)
    let unmatched_before: Vec<usize> = (0..before.len())
        .filter(|i| !matched_before.contains(i))
        .collect();
    let unmatched_after: Vec<usize> = (0..after.len())
        .filter(|i| !matched_after.contains(i))
        .collect();

    let mut candidates: Vec<(usize, usize, f32)> = Vec::new();
    for &b_idx in &unmatched_before {
        let b = &before[b_idx];
        for &a_idx in &unmatched_after {
            let a = &after[a_idx];
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let threshold = if b.name == a.name { 0.60 } else { 0.72 };
            let score = symbol_similarity_cached(
                b,
                a,
                threshold,
                &mut before_sorted[b_idx],
                &mut after_sorted[a_idx],
            );
            if score >= threshold {
                candidates.push((b_idx, a_idx, score));
            }
        }
    }

    // Greedily pick highest-similarity cross-file pairs
    candidates.sort_by(|x, y| y.2.total_cmp(&x.2));
    for (b_idx, a_idx, _) in candidates {
        if matched_before.contains(&b_idx) || matched_after.contains(&a_idx) {
            continue;
        }
        matched_before.insert(b_idx);
        matched_after.insert(a_idx);
        let b = &before[b_idx];
        let a = &after[a_idx];
        results.push(MatchedEntity::Matched {
            before_idx: b_idx,
            after_idx: a_idx,
            moved: b.file != a.file,
            renamed: b.qualified_name != a.qualified_name,
        });
    }

    // Pass 4: Remaining unmatched - check if a deleted symbol was consolidated into an after symbol
    let after_pass4_candidates: Vec<usize> = after
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| {
            if a.body_tokens.len() >= 4 || a.body_ast_hash.is_some() {
                Some(idx)
            } else {
                None
            }
        })
        .collect();

    for &b_idx in &unmatched_before {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let b = &before[b_idx];
        let mut best: Option<(usize, f32)> = None;
        for &a_idx in &after_pass4_candidates {
            let a = &after[a_idx];
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let threshold = if b.name == a.name { 0.60 } else { 0.75 };
            let score = symbol_similarity_cached(
                b,
                a,
                threshold,
                &mut before_sorted[b_idx],
                &mut after_sorted[a_idx],
            );
            if score >= threshold && best.is_none_or(|(_, bs)| score > bs) {
                best = Some((a_idx, score));
            }
        }

        results.push(MatchedEntity::Deleted {
            before_idx: b_idx,
            consolidated_into: best.map(|(a_idx, _)| a_idx),
        });
    }
    for &a_idx in &unmatched_after {
        if !matched_after.contains(&a_idx) {
            results.push(MatchedEntity::Created {
                after_idx: a_idx,
                extracted_from: None,
            });
        }
    }

    results
}

/// Result of matching symbols within a single changed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalMatch {
    pub before_idx: usize,
    pub after_idx: usize,
    pub moved: bool,
    pub renamed: bool,
    pub pass1: bool,
}

/// Matches before/after symbols belonging to one changed file using the same Pass 1
/// (exact identity) and Pass 2 (same-file rename) rules as [`match_entities_lazy`].
/// Leftover symbols are left unmatched for the later cross-file pass.
pub(crate) fn match_local_symbols(
    before: &mut [ExtractedSymbol],
    after: &mut [ExtractedSymbol],
    renamed_file: bool,
    target_path: &str,
    before_parsed: Option<&ParsedFile>,
    after_parsed: Option<&ParsedFile>,
) -> Vec<LocalMatch> {
    let mut matched_before = HashSet::new();
    let mut matched_after = HashSet::new();
    let mut results = Vec::new();

    // Pass 1: exact identity. For a renamed file, before symbols are matched against the
    // new path's after symbols.
    let mut after_exact: HashMap<(String, String, NodeKind), Vec<usize>> = HashMap::new();
    for (a_idx, a) in after.iter().enumerate() {
        after_exact
            .entry((a.file.clone(), a.qualified_name.clone(), a.kind))
            .or_default()
            .push(a_idx);
    }
    for (b_idx, b) in before.iter().enumerate() {
        let mapped_file = if renamed_file {
            target_path
        } else {
            b.file.as_str()
        };
        if let Some(candidates) =
            after_exact.get(&(mapped_file.to_string(), b.qualified_name.clone(), b.kind))
        {
            if let Some(&a_idx) = candidates.iter().find(|&&i| !matched_after.contains(&i)) {
                matched_before.insert(b_idx);
                matched_after.insert(a_idx);
                let moved = b.file != after[a_idx].file;
                results.push(LocalMatch {
                    before_idx: b_idx,
                    after_idx: a_idx,
                    moved,
                    renamed: false,
                    pass1: true,
                });
            }
        }
    }

    // Compute fingerprints lazily for symbols surviving Pass 1, matching the full matcher.
    if let Some(pf) = before_parsed {
        for b_idx in 0..before.len() {
            if !matched_before.contains(&b_idx) {
                ensure_symbol_fingerprints(pf, &mut before[b_idx]);
            }
        }
    }
    if let Some(pf) = after_parsed {
        for a_idx in 0..after.len() {
            if !matched_after.contains(&a_idx) {
                ensure_symbol_fingerprints(pf, &mut after[a_idx]);
            }
        }
    }

    let mut before_sorted: Vec<Option<Vec<u64>>> = vec![None; before.len()];
    let mut after_sorted: Vec<Option<Vec<u64>>> = vec![None; after.len()];

    // Pass 2: same-file rename.
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let mut best: Option<(usize, f32)> = None;
        for a_idx in 0..after.len() {
            if matched_after.contains(&a_idx) {
                continue;
            }
            let a = &after[a_idx];
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let score = symbol_similarity_cached(
                b,
                a,
                0.72,
                &mut before_sorted[b_idx],
                &mut after_sorted[a_idx],
            );
            if score >= 0.72 && best.is_none_or(|(_, bs)| score > bs) {
                best = Some((a_idx, score));
            }
        }

        if let Some((a_idx, _)) = best {
            matched_before.insert(b_idx);
            matched_after.insert(a_idx);
            results.push(LocalMatch {
                before_idx: b_idx,
                after_idx: a_idx,
                moved: b.file != after[a_idx].file,
                renamed: b.qualified_name != after[a_idx].qualified_name,
                pass1: false,
            });
        }
    }

    results
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CrossMatch {
    pub before_idx: usize,
    pub after_idx: usize,
    pub moved: bool,
    pub renamed: bool,
}

#[derive(Debug, Default)]
pub(crate) struct CrossFileMatches {
    pub matched: Vec<CrossMatch>,
    pub deleted: Vec<(usize, Option<String>)>,
    pub created: Vec<usize>,
}

/// Matches leftover symbols across files using the full matcher's Pass 3 (cross-file move /
/// rename) and Pass 4 (duplicate deletion consolidation) rules.
pub(crate) fn match_cross_file_symbols(
    before: &[ExtractedSymbol],
    after_unmatched: &[ExtractedSymbol],
    consolidation_candidates: &[&ExtractedSymbol],
) -> CrossFileMatches {
    let mut matched_before = HashSet::new();
    let mut matched_after = HashSet::new();
    let mut results = CrossFileMatches::default();
    let mut before_sorted: Vec<Option<Vec<u64>>> = vec![None; before.len()];
    let mut after_sorted: Vec<Option<Vec<u64>>> = vec![None; after_unmatched.len()];

    // Pass 3: cross-file move / move+rename.
    let mut candidates: Vec<(usize, usize, f32)> = Vec::new();
    for (b_idx, b) in before.iter().enumerate() {
        for (a_idx, a) in after_unmatched.iter().enumerate() {
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let threshold = if b.name == a.name { 0.60 } else { 0.72 };
            let score = symbol_similarity_cached(
                b,
                a,
                threshold,
                &mut before_sorted[b_idx],
                &mut after_sorted[a_idx],
            );
            if score >= threshold {
                candidates.push((b_idx, a_idx, score));
            }
        }
    }
    candidates.sort_by(|x, y| y.2.total_cmp(&x.2));
    for (b_idx, a_idx, _) in candidates {
        if matched_before.contains(&b_idx) || matched_after.contains(&a_idx) {
            continue;
        }
        matched_before.insert(b_idx);
        matched_after.insert(a_idx);
        let b = &before[b_idx];
        let a = &after_unmatched[a_idx];
        results.matched.push(CrossMatch {
            before_idx: b_idx,
            after_idx: a_idx,
            moved: b.file != a.file,
            renamed: b.qualified_name != a.qualified_name,
        });
    }

    // Pass 4: deleted symbol consolidation candidates.
    let pass4_candidates: Vec<&ExtractedSymbol> = consolidation_candidates
        .iter()
        .copied()
        .filter(|a| a.body_tokens.len() >= 4 || a.body_ast_hash.is_some())
        .collect();
    let mut pass4_sorted: Vec<Option<Vec<u64>>> = vec![None; pass4_candidates.len()];
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let mut best: Option<(usize, f32)> = None;
        for (c_idx, a) in pass4_candidates.iter().enumerate() {
            if !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let threshold = if b.name == a.name { 0.60 } else { 0.75 };
            let score = symbol_similarity_cached(
                b,
                a,
                threshold,
                &mut before_sorted[b_idx],
                &mut pass4_sorted[c_idx],
            );
            if score >= threshold && best.is_none_or(|(_, bs)| score > bs) {
                best = Some((c_idx, score));
            }
        }
        results.deleted.push((
            b_idx,
            best.map(|(c_idx, _)| pass4_candidates[c_idx].canonical_id()),
        ));
    }

    for (a_idx, _) in after_unmatched.iter().enumerate() {
        if !matched_after.contains(&a_idx) {
            results.created.push(a_idx);
        }
    }

    results
}

fn kinds_compatible(a: NodeKind, b: NodeKind) -> bool {
    a == b
        || matches!(
            (a, b),
            (NodeKind::Function, NodeKind::Method) | (NodeKind::Method, NodeKind::Function)
        )
}

fn symbol_similarity_cached(
    b: &ExtractedSymbol,
    a: &ExtractedSymbol,
    min_threshold: f32,
    b_sorted_slot: &mut Option<Vec<u64>>,
    a_sorted_slot: &mut Option<Vec<u64>>,
) -> f32 {
    if let (Some(bh), Some(ah)) = (b.body_ast_hash, a.body_ast_hash) {
        if bh == ah {
            return 1.0;
        }
    }
    if b.normalized_ast_hash == a.normalized_ast_hash {
        return 1.0;
    }
    let b_len = b.body_tokens.len();
    let a_len = a.body_tokens.len();
    if b_len < 4 || a_len < 4 {
        return 0.0;
    }
    // O(1) upper bound: Dice(A, B) <= 2 * min(|A|, |B|) / (|A| + |B|).
    let max_possible = (2.0 * b_len.min(a_len) as f32) / (b_len + a_len) as f32;
    if max_possible < min_threshold {
        return 0.0;
    }

    let b_sorted = b_sorted_slot.get_or_insert_with(|| {
        let mut v = b.body_tokens.clone();
        v.sort_unstable();
        v
    });
    let a_sorted = a_sorted_slot.get_or_insert_with(|| {
        let mut v = a.body_tokens.clone();
        v.sort_unstable();
        v
    });

    token_dice_sorted(b_sorted, a_sorted)
}

fn token_dice_sorted(a: &[u64], b: &[u64]) -> f32 {
    let (mut i, mut j, mut overlap) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Equal => {
                overlap += 1;
                i += 1;
                j += 1;
            }
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
        }
    }
    (2.0 * overlap as f32) / (a.len() + b.len()) as f32
}
