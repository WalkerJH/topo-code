use crate::lang::ExtractedSymbol;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub enum MatchedEntity {
    /// Same symbol matched in `before` and `after` (possibly moved or renamed).
    Matched {
        before_idx: usize,
        after_idx: usize,
        moved: bool,
        renamed: bool,
    },
    /// Brand-new symbol (optionally detected as extracted from an existing symbol).
    Created {
        after_idx: usize,
        extracted_from: Option<usize>,
    },
    /// Deleted symbol.
    Deleted { before_idx: usize },
}

/// Deterministic entity-identity matcher across `before` and `after` symbols.
///
/// Pass 1: Exact `(file, qualified_name, kind)` match.
/// Pass 2: Same-file rename (matching `body_ast_hash` or `normalized_ast_hash`).
/// Pass 3: Cross-file move or move+rename (matching `body_ast_hash` or `normalized_ast_hash`).
pub fn match_entities(
    before: &[ExtractedSymbol],
    after: &[ExtractedSymbol],
    renamed_files: &HashMap<String, String>,
) -> Vec<MatchedEntity> {
    let mut matched_before = HashSet::new();
    let mut matched_after = HashSet::new();
    let mut results = Vec::new();

    // Pass 1: Exact identity (accounting for git-detected file renames)
    let mut after_exact: HashMap<(String, String, topos_protocol::NodeKind), Vec<usize>> =
        HashMap::new();
    for (a_idx, a) in after.iter().enumerate() {
        after_exact
            .entry((a.file.clone(), a.qualified_name.clone(), a.kind))
            .or_default()
            .push(a_idx);
    }

    for (b_idx, b) in before.iter().enumerate() {
        let target_file = renamed_files.get(&b.file).cloned().unwrap_or_else(|| b.file.clone());
        if let Some(candidates) = after_exact.get(&(target_file.clone(), b.qualified_name.clone(), b.kind)) {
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

    // Pass 2: Same-file rename by identical body AST hash
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let Some(b_body_hash) = b.body_ast_hash else {
            continue;
        };
        let target_file = renamed_files.get(&b.file).cloned().unwrap_or_else(|| b.file.clone());
        if let Some((a_idx, _)) = after.iter().enumerate().find(|(a_idx, a)| {
            !matched_after.contains(a_idx)
                && a.file == target_file
                && a.kind == b.kind
                && a.body_ast_hash == Some(b_body_hash)
        }) {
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

    // Pass 3: Cross-file move (or move+rename) by identical body AST hash or normalized AST hash
    for (b_idx, b) in before.iter().enumerate() {
        if matched_before.contains(&b_idx) {
            continue;
        }
        let found = after.iter().enumerate().find(|(a_idx, a)| {
            if matched_after.contains(a_idx) || a.kind != b.kind {
                return false;
            }
            if let (Some(bh), Some(ah)) = (b.body_ast_hash, a.body_ast_hash) {
                if bh == ah {
                    return true;
                }
            }
            a.normalized_ast_hash == b.normalized_ast_hash
        });

        if let Some((a_idx, a)) = found {
            matched_before.insert(b_idx);
            matched_after.insert(a_idx);
            results.push(MatchedEntity::Matched {
                before_idx: b_idx,
                after_idx: a_idx,
                moved: b.file != a.file,
                renamed: b.qualified_name != a.qualified_name,
            });
        }
    }

    // Remaining unmatched: Deleted & Created
    for b_idx in 0..before.len() {
        if !matched_before.contains(&b_idx) {
            results.push(MatchedEntity::Deleted { before_idx: b_idx });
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
