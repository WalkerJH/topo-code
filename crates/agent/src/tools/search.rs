use super::path::resolve_path;
use anyhow::{Context, Result};
use globset::Glob;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use analysis_cache::{HitSyncOutcome, RepoIndexCache};
use code_analysis::search::{SearchHit, SearchReport};
use code_analysis::{ContentHash, FileClassifier, MAX_INDEX_FILE_BYTES};

/// Maximum number of stale hit files refreshed inline by `grep`. Above this cap (bulk external
/// change or branch switch) stale files fall back to raw/unindexed lines instead of parsing a
/// large batch under the cache lock.
const MAX_STALE_HIT_PATHS: usize = 8;
const MAX_SEARCH_LIMIT: usize = 2000;

fn build_filtered_walker(root: &Path, include_ignored: bool) -> ignore::Walk {
    let root_owned = root.to_path_buf();
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false);
    if include_ignored {
        builder
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .ignore(false)
            .parents(false)
            .add_custom_ignore_filename(".topoagentignore");
    } else {
        builder.add_custom_ignore_filename(".topoagentignore");
    }
    builder
        .filter_entry(move |entry| {
            if entry.path() == root_owned {
                return true;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                && entry.file_name().to_string_lossy() == ".git"
            {
                return false;
            }
            true
        })
        .build()
}

fn search_visible(
    classifier: &FileClassifier,
    repo: &Path,
    path: &Path,
    include_ignored: bool,
) -> bool {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let rel = path
        .strip_prefix(&repo_canon)
        .or_else(|_| path.strip_prefix(repo))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    if !rel.is_empty() && classifier.is_agent_hidden(&rel) {
        return false;
    }
    if !include_ignored && !rel.is_empty() && classifier.is_gitignored(&rel) {
        return false;
    }
    true
}

fn format_raw_hits(hits: &[SearchHit]) -> String {
    hits.iter()
        .map(|hit| {
            let preview: String = hit.line_text.chars().take(200).collect();
            format!("{}:{}: {preview}", hit.path, hit.line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn tool_grep(
    repo: &Path,
    index_cache: &Mutex<RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;

    let literal = args
        .get("literal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, MAX_SEARCH_LIMIT))
        .unwrap_or(100);
    let include = args
        .get("include")
        .and_then(|v| v.as_str())
        .map(|s| Glob::new(s).map(|g| g.compile_matcher()))
        .transpose()?;

    let regex_pat = if literal {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    let re = RegexBuilder::new(&regex_pat)
        .case_insensitive(!case_sensitive)
        .build()
        .context("invalid regex pattern")?;

    let root = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => resolve_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let classifier = FileClassifier::new(repo);
    let cache_warm = index_cache
        .lock()
        .map(|cache| cache.is_warm(repo))
        .unwrap_or(false);

    let mut hits: Vec<SearchHit> = Vec::new();
    let mut hit_hashes: Vec<(String, ContentHash)> = Vec::new();
    let mut truncated = false;
    'walk: for entry in build_filtered_walker(&root, include_ignored).flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if !search_visible(&classifier, repo, path, include_ignored) {
            continue;
        }
        if let Some(ref matcher) = include {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !matcher.is_match(file_name) && !matcher.is_match(path) {
                continue;
            }
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let rel_in_repo = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .ok();
        let rel = rel_in_repo
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let indexable_rel = if cache_warm {
            rel_in_repo
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .filter(|rel| {
                    bytes.len() as u64 <= MAX_INDEX_FILE_BYTES && classifier.is_supported(rel)
                })
        } else {
            None
        };
        let mut hash_recorded = false;
        let mut offset = 0usize;
        for (idx, chunk) in text.split_inclusive('\n').enumerate() {
            let line_start = offset;
            offset += chunk.len();
            let line_end = offset;
            let line = chunk.strip_suffix('\n').unwrap_or(chunk);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if re.is_match(line) {
                if hits.len() >= limit {
                    truncated = true;
                    break 'walk;
                }
                if !hash_recorded && let Some(indexable_rel) = indexable_rel.as_ref() {
                    hit_hashes.push((indexable_rel.clone(), ContentHash::hash_bytes(&bytes)));
                    hash_recorded = true;
                }
                hits.push(SearchHit {
                    path: rel.clone(),
                    line: idx + 1,
                    line_byte_start: line_start,
                    line_byte_end: line_end,
                    line_text: line.to_string(),
                });
            }
        }
    }

    if hits.is_empty() {
        return Ok("No matches found.".to_string());
    }

    let report: Option<SearchReport> = if cache_warm {
        match index_cache.lock() {
            Ok(mut cache) => {
                match cache.sync_stale_hit_paths(repo, &hit_hashes, MAX_STALE_HIT_PATHS) {
                    Ok(HitSyncOutcome::Ready { stale_paths }) => {
                        cache.get_cached_index(repo).map(|index| {
                            let stale_set: HashSet<String> = stale_paths.into_iter().collect();
                            index.annotate_search_hits_with_stale(&hits, &stale_set)
                        })
                    }
                    Ok(HitSyncOutcome::NotReady) | Err(_) => None,
                }
            }
            Err(_) => None,
        }
    } else {
        None
    };

    let mut out = match report {
        Some(report) if report.has_indexed_hits() => report.render(pattern),
        _ => format_raw_hits(&hits),
    };
    if truncated {
        out.push_str(&format!(
            "\n\n[truncated: showing first {limit} matches (limit reached); narrow with `{{\"path\":\"...\"}}` or `{{\"include\":\"...\"}}`, or increase `{{\"limit\":200}}`]"
        ));
    }
    Ok(out)
}

pub(super) fn tool_glob(repo: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, MAX_SEARCH_LIMIT))
        .unwrap_or(100);
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let matcher = Glob::new(pattern)
        .context("invalid glob pattern")?
        .compile_matcher();

    let root = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => resolve_path(repo, p)?,
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let classifier = FileClassifier::new(repo);

    let collect_cap = limit.max(1000);
    let mut matches: Vec<(usize, String)> = Vec::new();
    let mut hit_collect_cap = false;
    for entry in build_filtered_walker(&root, include_ignored).flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if !search_visible(&classifier, repo, path, include_ignored) {
            continue;
        }
        let rel = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .unwrap_or(path);
        if matcher.is_match(rel) {
            if matches.len() >= collect_cap {
                hit_collect_cap = true;
                break;
            }
            let depth = rel.components().count();
            matches.push((depth, rel.to_string_lossy().to_string()));
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let total_found = matches.len();
    matches.truncate(limit);
    let out_paths: Vec<String> = matches.into_iter().map(|(_, p)| p).collect();
    if out_paths.is_empty() {
        Ok("No files matched.".to_string())
    } else {
        let mut out = out_paths.join("\n");
        if total_found > limit || hit_collect_cap {
            let plus = if hit_collect_cap { "+" } else { "" };
            out.push_str(&format!(
                "\n\n[truncated: showing {} of {total_found}{plus} matched files; narrow with `{{\"path\":\"...\"}}` or `{{\"pattern\":\"...\"}}`, or increase `{{\"limit\":200}}`]",
                out_paths.len()
            ));
        }
        Ok(out)
    }
}
