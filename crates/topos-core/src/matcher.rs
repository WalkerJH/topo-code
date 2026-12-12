use crate::lang::ExtractedSymbol;
use std::collections::{HashMap, HashSet};
use topos_protocol::NodeKind;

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
pub fn match_entities(
    before: &[ExtractedSymbol],
    after: &[ExtractedSymbol],
    renamed_files: &HashMap<String, String>,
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

    // Pass 2: Same-file rename
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let target_file = renamed_files
            .get(&b.file)
            .cloned()
            .unwrap_or_else(|| b.file.clone());

        let best = after
            .iter()
            .enumerate()
            .filter(|(a_idx, a)| {
                !matched_after.contains(a_idx)
                    && a.file == target_file
                    && kinds_compatible(b.kind, a.kind)
            })
            .filter_map(|(a_idx, a)| {
                let score = symbol_similarity(b, a);
                (score >= 0.72).then_some((a_idx, score))
            })
            .max_by(|x, y| x.1.total_cmp(&y.1));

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
    let mut candidates: Vec<(usize, usize, f32)> = Vec::new();
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        for (a_idx, a) in after.iter().enumerate() {
            if matched_after.contains(&a_idx) || !kinds_compatible(b.kind, a.kind) {
                continue;
            }
            let score = symbol_similarity(b, a);
            let threshold = if b.name == a.name { 0.60 } else { 0.72 };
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

    // Pass 4: Remaining unmatched — check if a deleted symbol was consolidated into an after symbol
    for b_idx in 0..before.len() {
        if !matched_before.contains(&b_idx) {
            let b = &before[b_idx];
            let consolidated_into = after
                .iter()
                .enumerate()
                .filter(|(_, a)| kinds_compatible(b.kind, a.kind))
                .filter_map(|(a_idx, a)| {
                    let score = symbol_similarity(b, a);
                    let threshold = if b.name == a.name { 0.60 } else { 0.75 };
                    (score >= threshold).then_some((a_idx, score))
                })
                .max_by(|x, y| x.1.total_cmp(&y.1))
                .map(|(a_idx, _)| a_idx);

            results.push(MatchedEntity::Deleted {
                before_idx: b_idx,
                consolidated_into,
            });
        }
    }
    for a_idx in 0..after.len() {
        if !matched_after.contains(&a_idx) {
            results.push(MatchedEntity::Created {
                after_idx: a_idx,
                extracted_from: None,
            });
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

fn symbol_similarity(b: &ExtractedSymbol, a: &ExtractedSymbol) -> f32 {
    if let (Some(bh), Some(ah)) = (b.body_ast_hash, a.body_ast_hash) {
        if bh == ah {
            return 1.0;
        }
    }
    if b.normalized_ast_hash == a.normalized_ast_hash {
        return 1.0;
    }
    token_dice(&b.body_tokens, &a.body_tokens)
}

fn token_dice(a: &[u64], b: &[u64]) -> f32 {
    if a.len() < 4 || b.len() < 4 {
        return 0.0;
    }
    let mut counts: HashMap<u64, usize> = HashMap::with_capacity(a.len());
    for &t in a {
        *counts.entry(t).or_default() += 1;
    }
    let mut overlap = 0usize;
    for &t in b {
        if let Some(c) = counts.get_mut(&t) {
            if *c > 0 {
                *c -= 1;
                overlap += 1;
            }
        }
    }
    (2.0 * overlap as f32) / (a.len() + b.len()) as f32
}
