use super::path::{reject_outside_repo, resolve_path};
use super::suggest::{PathMissCaller, path_miss_message};
use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use analysis_cache::{HitSyncOutcome, RepoIndexCache};
use code_analysis::search::{SearchHit, SearchReport};
use code_analysis::{ContentHash, FileClassifier, MAX_INDEX_FILE_BYTES};

/// Maximum number of stale hit files refreshed inline by `grep`. Above this cap (bulk external
/// change or branch switch) stale files are left unenriched instead of parsing a large batch
/// under the cache lock.
const MAX_STALE_HIT_PATHS: usize = 8;
const MAX_SEARCH_LIMIT: usize = 2000;
const GREP_COUNT_CAP: usize = 5000;
const MAX_GREP_FILE_BYTES: u64 = 16 * 1024 * 1024;

struct GlobRule {
    matcher: GlobMatcher,
    match_full_path: bool,
    repo_anchored: bool,
}

struct GlobFilter {
    rules: Vec<GlobRule>,
}

impl GlobFilter {
    fn compile(raw: &str) -> Result<Self> {
        let mut parts = split_glob_patterns(raw);
        if parts.is_empty() {
            parts.push(raw.trim());
        }
        let mut rules = Vec::with_capacity(parts.len());
        for part in parts {
            let (repo_anchored, rest) = match part.strip_prefix('/') {
                Some(rest) => (true, rest.trim_start_matches('/')),
                None => (false, part),
            };
            let trimmed_part = rest.trim_start_matches("./");
            if trimmed_part.is_empty() {
                anyhow::bail!("invalid glob pattern `{part}`: pattern must not be empty");
            }
            let normalized: Cow<'_, str> = if trimmed_part.ends_with('/') {
                let dir = trimmed_part.trim_end_matches('/');
                if dir.is_empty() {
                    Cow::Borrowed("**")
                } else if dir == "**" || dir.ends_with("/**") {
                    Cow::Borrowed(dir)
                } else {
                    Cow::Owned(format!("{dir}/**"))
                }
            } else {
                Cow::Borrowed(trimmed_part)
            };
            let match_full_path = normalized.contains('/');
            let matcher = GlobBuilder::new(&normalized)
                .literal_separator(true)
                .build()
                .with_context(|| format!("invalid glob pattern `{part}`"))?
                .compile_matcher();
            rules.push(GlobRule {
                matcher,
                match_full_path,
                repo_anchored,
            });
        }
        Ok(Self { rules })
    }

    fn is_match(&self, file_name: &str, repo_rel: &str, root_rel: Option<&str>) -> bool {
        self.rules.iter().any(|rule| {
            if rule.repo_anchored {
                rule.matcher.is_match(repo_rel)
            } else if !rule.match_full_path {
                rule.matcher.is_match(file_name)
            } else {
                rule.matcher.is_match(repo_rel)
                    || root_rel.is_some_and(|rr| rule.matcher.is_match(rr))
            }
        })
    }
}

fn split_glob_patterns(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let seg = raw[start..idx].trim();
                if !seg.is_empty() {
                    parts.push(seg);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_search_limit(args: &Value) -> Result<usize> {
    let Some(val) = args.get("limit") else {
        return Ok(100);
    };
    if val.is_null() {
        return Ok(100);
    }
    let Some(n) = val.as_u64() else {
        anyhow::bail!("invalid `limit`: expected an integer between 1 and {MAX_SEARCH_LIMIT}");
    };
    if n < 1 || n > MAX_SEARCH_LIMIT as u64 {
        anyhow::bail!("invalid `limit` {n}: must be between 1 and {MAX_SEARCH_LIMIT}");
    }
    Ok(n as usize)
}

fn is_inside_dot_git(rel: &str) -> bool {
    rel.split('/').any(|seg| seg == ".git")
}

fn truncation_limit_hint(limit: usize) -> String {
    if limit < MAX_SEARCH_LIMIT {
        let next = (limit * 2).min(MAX_SEARCH_LIMIT);
        format!(", or increase `{{\"limit\":{next}}}`")
    } else {
        String::new()
    }
}

fn pattern_targets_newlines(pattern: &str, literal: bool) -> bool {
    if literal {
        return pattern.contains('\n') || pattern.contains('\r');
    }
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return true,
            b'\\' => {
                if i + 1 < bytes.len() && matches!(bytes[i + 1], b'n' | b'r') {
                    return true;
                }
                i += 2;
                continue;
            }
            b'(' if i + 1 < bytes.len() && bytes[i + 1] == b'?' => {
                let mut j = i + 2;
                let mut negated = false;
                while j < bytes.len() && !matches!(bytes[j], b')' | b':') {
                    match bytes[j] {
                        b'-' => negated = true,
                        b's' if !negated => return true,
                        b'a'..=b'z' | b'A'..=b'Z' => {}
                        _ => break,
                    }
                    j += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchVisibility {
    Visible,
    AgentHidden,
    GitIgnored,
}

fn search_visibility(
    classifier: &FileClassifier,
    rel: &str,
    include_gitignored: bool,
) -> SearchVisibility {
    if !rel.is_empty() && classifier.is_agent_hidden(rel) {
        return SearchVisibility::AgentHidden;
    }
    if !include_gitignored && !rel.is_empty() && classifier.is_gitignored(rel) {
        return SearchVisibility::GitIgnored;
    }
    SearchVisibility::Visible
}

fn build_filtered_walker(
    repo: &Path,
    repo_canon: &Path,
    root: &Path,
    classifier: &FileClassifier,
    include_gitignored: bool,
    skipped_gitignored: Arc<AtomicBool>,
) -> ignore::Walk {
    let repo_owned = repo.to_path_buf();
    let repo_canon_owned = repo_canon.to_path_buf();
    let root_owned = root.to_path_buf();
    let can_prune = !classifier.has_whitelists();
    let classifier = classifier.clone();
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |entry| {
            let path = entry.path();
            if path == root_owned {
                return true;
            }
            let Some(rel) = repo_rel_str(&repo_owned, &repo_canon_owned, path) else {
                return true;
            };
            if rel.is_empty() {
                return true;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir && entry.file_name().to_string_lossy() == ".git" {
                return false;
            }
            if can_prune {
                if is_dir {
                    if classifier.is_agent_hidden_dir(&rel) {
                        return false;
                    }
                    if !include_gitignored && classifier.is_gitignored_dir(&rel) {
                        skipped_gitignored.store(true, Ordering::Relaxed);
                        return false;
                    }
                } else {
                    if classifier.is_agent_hidden(&rel) {
                        return false;
                    }
                    if !include_gitignored && classifier.is_gitignored(&rel) {
                        skipped_gitignored.store(true, Ordering::Relaxed);
                        return false;
                    }
                }
            }
            true
        })
        .build()
}

fn repo_rel_str(repo: &Path, repo_canon: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(repo_canon)
        .or_else(|_| path.strip_prefix(repo))
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

fn skipped_gitignored_hint() -> &'static str {
    "\n\n[gitignored files were skipped; pass `{\"include_ignored\":true}` or target an ignored file/directory with `path` to include them]"
}

fn path_filter_miss_hint(
    label: &str,
    filter: &str,
    raw_path: Option<&str>,
    root_is_dir: bool,
    files_seen: usize,
    first_candidate: Option<&(String, Option<String>)>,
) -> Option<String> {
    if !root_is_dir {
        let target = raw_path.unwrap_or(".");
        return Some(format!(
            "\n\n[path `{target}` was excluded by {label} `{filter}`]"
        ));
    }
    if files_seen == 0 {
        return None;
    }
    let scope = match raw_path {
        Some(p) => format!("under path `{p}`"),
        None => "in the repository".to_string(),
    };
    let file_noun = if files_seen == 1 { "file" } else { "files" };
    let slash_rule = if filter.contains('/') {
        match first_candidate {
            Some((repo_rel, Some(root_rel))) if root_rel != repo_rel => format!(
                "; patterns containing `/` match the path-relative path (e.g. `{root_rel}`) or the repo-relative path (e.g. `{repo_rel}`)"
            ),
            Some((repo_rel, _)) => {
                format!("; patterns containing `/` match repo-relative paths (e.g. `{repo_rel}`)")
            }
            None => {
                "; patterns containing `/` match path-relative or repo-relative paths".to_string()
            }
        }
    } else {
        String::new()
    };
    Some(format!(
        "\n\n[{label} `{filter}` matched 0 of {files_seen} {file_noun} {scope}{slash_rule}]"
    ))
}

pub(super) fn tool_grep(
    repo: &Path,
    index_cache: &Mutex<RepoIndexCache>,
    lsp: Option<&Arc<analysis_cache::lsp::LspManager>>,
    args: &Value,
) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;
    if pattern.is_empty() {
        anyhow::bail!("`pattern` must not be empty");
    }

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
    let limit = parse_search_limit(args)?;
    let include = args
        .get("include")
        .and_then(|v| v.as_str())
        .map(GlobFilter::compile)
        .transpose()?;

    let multiline = pattern_targets_newlines(pattern, literal);
    let regex_pat = if literal {
        let escaped = regex::escape(pattern);
        if multiline && !pattern.contains('\r') {
            escaped.replace('\n', r"\r?\n")
        } else {
            escaped
        }
    } else {
        pattern.to_string()
    };
    let re = RegexBuilder::new(&regex_pat)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .build()
        .with_context(|| {
            if literal {
                "invalid regex pattern"
            } else {
                "invalid regex pattern (pass `{\"literal\":true}` to search for literal text)"
            }
        })?;

    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty());
    let root = match raw_path {
        Some(p) => {
            let resolved = resolve_path(repo, p)?;
            reject_outside_repo(repo, &resolved)?;
            resolved
        }
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let classifier = FileClassifier::new(repo);
    let cache_warm = index_cache
        .lock()
        .map(|cache| cache.is_warm(repo))
        .unwrap_or(false);

    if !root.exists() {
        let raw_display = raw_path.unwrap_or(".");
        if cache_warm {
            anyhow::bail!(
                "{}",
                path_miss_message(
                    repo,
                    index_cache,
                    raw_display,
                    PathMissCaller::Grep { pattern }
                )
            );
        }
        anyhow::bail!(
            "Path `{raw_display}` not found. Use `list` for directories, or `glob`/`grep` to locate files in the repo."
        );
    }

    let root_rel_in_repo = repo_rel_str(repo, &repo_canon, &root);
    let mut explicit_root_gitignored = false;
    if let Some(ref rel) = root_rel_in_repo
        && !rel.is_empty()
    {
        if !include_ignored && is_inside_dot_git(rel) {
            anyhow::bail!(
                "path `{rel}` is inside `.git`; pass `{{\"include_ignored\":true}}` to search it"
            );
        }
        if root.is_file() {
            if classifier.is_agent_hidden(rel) {
                anyhow::bail!(
                    "path is hidden by `.topoagentignore` and cannot be accessed by agent tools: {rel}"
                );
            }
            if classifier.is_gitignored(rel) {
                explicit_root_gitignored = true;
            }
        } else if root.is_dir() {
            if classifier.is_agent_hidden_dir(rel) {
                anyhow::bail!(
                    "path is hidden by `.topoagentignore` and cannot be accessed by agent tools: {rel}"
                );
            }
            if classifier.is_gitignored_dir(rel) {
                explicit_root_gitignored = true;
            }
        }
    }
    let include_gitignored = include_ignored || explicit_root_gitignored;

    let root_is_dir = root.is_dir();
    let skipped_gitignored = Arc::new(AtomicBool::new(false));
    let mut files_seen = 0usize;
    let mut files_passing_include = 0usize;
    let mut first_candidate: Option<(String, Option<String>)> = None;
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut hit_hashes: Vec<(String, ContentHash)> = Vec::new();
    let mut truncated = false;
    let mut total_matches = 0usize;
    let mut total_files = 0usize;
    let mut count_capped = false;
    let count_cap = GREP_COUNT_CAP.max(limit);
    'walk: for entry in build_filtered_walker(
        repo,
        &repo_canon,
        &root,
        &classifier,
        include_gitignored,
        Arc::clone(&skipped_gitignored),
    )
    .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel_in_repo = repo_rel_str(repo, &repo_canon, path);
        let rel = rel_in_repo
            .clone()
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        match search_visibility(&classifier, &rel, include_gitignored) {
            SearchVisibility::Visible => {}
            SearchVisibility::GitIgnored => {
                skipped_gitignored.store(true, Ordering::Relaxed);
                continue;
            }
            SearchVisibility::AgentHidden => continue,
        }
        if let Some(ref filter) = include {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let root_rel = if root_is_dir {
                path.strip_prefix(&root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
            } else {
                None
            };
            files_seen += 1;
            if first_candidate.is_none() {
                first_candidate = Some((rel.clone(), root_rel.clone()));
            }
            if !filter.is_match(file_name, rel.as_str(), root_rel.as_deref()) {
                continue;
            }
            files_passing_include += 1;
        }
        if let Ok(meta) = entry.metadata()
            && meta.len() > MAX_GREP_FILE_BYTES
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.len() as u64 > MAX_GREP_FILE_BYTES || bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let indexable_rel = if cache_warm && hits.len() < limit {
            rel_in_repo.filter(|rel| {
                bytes.len() as u64 <= MAX_INDEX_FILE_BYTES && classifier.is_supported(rel)
            })
        } else {
            None
        };
        let mut hash_recorded = false;
        let mut file_counted = false;
        let mut last_counted_line: Option<usize> = None;
        let file_hits_start = hits.len();

        if multiline {
            let mut line_starts: Option<Vec<usize>> = None;
            for m in re.find_iter(text) {
                let m_start = m.start();
                if m_start >= text.len() && !text.is_empty() {
                    continue;
                }
                let starts = line_starts.get_or_insert_with(|| {
                    let mut v = vec![0usize];
                    for (idx, &b) in text.as_bytes().iter().enumerate() {
                        if b == b'\n' && idx + 1 < text.len() {
                            v.push(idx + 1);
                        }
                    }
                    v
                });
                let line_idx = starts.partition_point(|&s| s <= m_start).saturating_sub(1);
                let line_num = line_idx + 1;
                if last_counted_line == Some(line_num) {
                    if let Some(last) = hits[file_hits_start..].last_mut()
                        && last.line == line_num
                    {
                        last.match_ranges.push((m_start, m.end()));
                    }
                    continue;
                }
                last_counted_line = Some(line_num);
                if hits.len() >= limit {
                    truncated = true;
                    if total_matches >= count_cap {
                        count_capped = true;
                        break 'walk;
                    }
                    total_matches += 1;
                    if !file_counted {
                        total_files += 1;
                        file_counted = true;
                    }
                    continue;
                }
                total_matches += 1;
                if !file_counted {
                    total_files += 1;
                    file_counted = true;
                }
                if !hash_recorded && let Some(indexable_rel) = indexable_rel.as_ref() {
                    hit_hashes.push((indexable_rel.clone(), ContentHash::hash_bytes(&bytes)));
                    hash_recorded = true;
                }
                let line_start = starts[line_idx];
                let line_end = starts.get(line_idx + 1).copied().unwrap_or(text.len());
                let raw_line = &text[line_start..line_end];
                let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
                let line = line.strip_suffix('\r').unwrap_or(line);
                hits.push(SearchHit {
                    path: rel.clone(),
                    line: line_num,
                    line_byte_start: line_start,
                    line_byte_end: line_end,
                    line_text: line.to_string(),
                    match_ranges: vec![(m_start, m.end())],
                });
            }
        } else {
            let mut offset = 0usize;
            for (idx, chunk) in text.split_inclusive('\n').enumerate() {
                let line_start = offset;
                offset += chunk.len();
                let line_end = offset;
                let line = chunk.strip_suffix('\n').unwrap_or(chunk);
                let line = line.strip_suffix('\r').unwrap_or(line);
                if hits.len() >= limit {
                    if re.is_match(line) {
                        truncated = true;
                        if total_matches >= count_cap {
                            count_capped = true;
                            break 'walk;
                        }
                        total_matches += 1;
                        if !file_counted {
                            total_files += 1;
                            file_counted = true;
                        }
                    }
                    continue;
                }
                let mut match_ranges = Vec::new();
                for m in re.find_iter(line) {
                    match_ranges.push((line_start + m.start(), line_start + m.end()));
                }
                if !match_ranges.is_empty() {
                    total_matches += 1;
                    if !file_counted {
                        total_files += 1;
                        file_counted = true;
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
                        match_ranges,
                    });
                }
            }
        }
    }

    if hits.is_empty() {
        let mut filters = Vec::new();
        if let Some(p) = raw_path {
            filters.push(format!("path: \"{p}\""));
        }
        if let Some(inc) = args.get("include").and_then(|v| v.as_str()) {
            filters.push(format!("include: \"{inc}\""));
        }
        if literal {
            filters.push("literal: true".to_string());
        }
        if !case_sensitive {
            filters.push("case_sensitive: false".to_string());
        }
        if include_ignored {
            filters.push("include_ignored: true".to_string());
        }
        let mut out = if filters.is_empty() {
            format!("grep \"{pattern}\" — 0 matches")
        } else {
            format!("grep \"{pattern}\" — 0 matches ({})", filters.join(", "))
        };
        if let Some(inc) = args.get("include").and_then(|v| v.as_str())
            && files_seen > 0
            && files_passing_include == 0
            && let Some(hint) = path_filter_miss_hint(
                "include",
                inc,
                raw_path,
                root_is_dir,
                files_seen,
                first_candidate.as_ref(),
            )
        {
            out.push_str(&hint);
        }
        if !include_gitignored && skipped_gitignored.load(Ordering::Relaxed) {
            out.push_str(skipped_gitignored_hint());
        }
        return Ok(out);
    }

    let mut enrichment_note: Option<String> = None;
    let report: Option<SearchReport> = if cache_warm {
        match index_cache.lock() {
            Ok(mut cache) => {
                match cache.sync_stale_hit_paths(repo, &hit_hashes, MAX_STALE_HIT_PATHS) {
                    Ok(HitSyncOutcome::Ready { stale_paths }) => {
                        if !stale_paths.is_empty() {
                            let noun = if stale_paths.len() == 1 {
                                "file"
                            } else {
                                "files"
                            };
                            enrichment_note = Some(format!(
                                "  (unannotated: {} stale {noun} skipped)",
                                stale_paths.len()
                            ));
                        }
                        cache.get_cached_index(repo).map(|index| {
                            let stale_set: HashSet<String> = stale_paths.into_iter().collect();
                            index.annotate_search_hits_with_stale(&hits, &stale_set)
                        })
                    }
                    Ok(HitSyncOutcome::NotReady) => {
                        enrichment_note = Some("  (unannotated: index cold)".to_string());
                        None
                    }
                    Err(_) => None,
                }
            }
            Err(_) => None,
        }
    } else {
        enrichment_note = Some("  (unannotated: index cold)".to_string());
        None
    };

    let mut report = match report {
        Some(annotated) => annotated,
        None => SearchReport::unannotated(&hits),
    };
    report.classify_syntax_in_dir(repo);
    if let Some(manager) = lsp {
        manager.annotate_search_diagnostics(repo, &mut report);
    }
    let mut out = report.render_with_summary(
        pattern,
        truncated,
        truncated.then_some((total_matches, total_files, count_capped)),
    );
    if let Some(note) = enrichment_note {
        if let Some(pos) = out.find('\n') {
            out.insert_str(pos, &format!("\n{note}"));
        } else {
            out.push('\n');
            out.push_str(&note);
        }
    }
    if truncated {
        let limit_hint = truncation_limit_hint(limit);
        out.push_str(&format!(
            "\n\n[truncated: limit reached; narrow with `{{\"path\":\"...\"}}` or `{{\"include\":\"...\"}}`{limit_hint}]"
        ));
    }
    Ok(out)
}

pub(super) fn tool_glob(repo: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: pattern"))?;
    if pattern.trim().is_empty() {
        anyhow::bail!("`pattern` must not be empty");
    }
    let limit = parse_search_limit(args)?;
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let filter = GlobFilter::compile(pattern)?;

    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty());
    let root = match raw_path {
        Some(p) => {
            let resolved = resolve_path(repo, p)?;
            reject_outside_repo(repo, &resolved)?;
            resolved
        }
        None => repo.to_path_buf(),
    };
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let classifier = FileClassifier::new(repo);

    if !root.exists() {
        let raw_display = raw_path.unwrap_or(".");
        anyhow::bail!(
            "Path `{raw_display}` not found. Use `list` for directories, or `glob` from the repo root."
        );
    }

    let root_rel_in_repo = repo_rel_str(repo, &repo_canon, &root);
    let mut explicit_root_gitignored = false;
    if let Some(ref rel) = root_rel_in_repo
        && !rel.is_empty()
    {
        if !include_ignored && is_inside_dot_git(rel) {
            anyhow::bail!(
                "path `{rel}` is inside `.git`; pass `{{\"include_ignored\":true}}` to search it"
            );
        }
        if root.is_file() {
            if classifier.is_agent_hidden(rel) {
                anyhow::bail!(
                    "path is hidden by `.topoagentignore` and cannot be accessed by agent tools: {rel}"
                );
            }
            if classifier.is_gitignored(rel) {
                explicit_root_gitignored = true;
            }
        } else if root.is_dir() {
            if classifier.is_agent_hidden_dir(rel) {
                anyhow::bail!(
                    "path is hidden by `.topoagentignore` and cannot be accessed by agent tools: {rel}"
                );
            }
            if classifier.is_gitignored_dir(rel) {
                explicit_root_gitignored = true;
            }
        }
    }
    let include_gitignored = include_ignored || explicit_root_gitignored;

    let root_is_dir = root.is_dir();
    let skipped_gitignored = Arc::new(AtomicBool::new(false));
    let mut files_seen = 0usize;
    let mut first_candidate: Option<(String, Option<String>)> = None;
    let collect_cap = limit.max(1000);
    let mut matches: Vec<(usize, String)> = Vec::new();
    let mut hit_collect_cap = false;
    for entry in build_filtered_walker(
        repo,
        &repo_canon,
        &root,
        &classifier,
        include_gitignored,
        Arc::clone(&skipped_gitignored),
    )
    .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel_path = path
            .strip_prefix(&repo_canon)
            .or_else(|_| path.strip_prefix(repo))
            .unwrap_or(path);
        let rel_str = rel_path.to_string_lossy().replace('\\', "/");
        match search_visibility(&classifier, &rel_str, include_gitignored) {
            SearchVisibility::Visible => {}
            SearchVisibility::GitIgnored => {
                skipped_gitignored.store(true, Ordering::Relaxed);
                continue;
            }
            SearchVisibility::AgentHidden => continue,
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let root_rel = if root_is_dir {
            path.strip_prefix(&root)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
        } else {
            None
        };
        files_seen += 1;
        if first_candidate.is_none() {
            first_candidate = Some((rel_str.clone(), root_rel.clone()));
        }
        if filter.is_match(file_name, rel_str.as_str(), root_rel.as_deref()) {
            if matches.len() >= collect_cap {
                hit_collect_cap = true;
                break;
            }
            let depth = rel_path.components().count();
            matches.push((depth, rel_str));
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let total_found = matches.len();
    matches.truncate(limit);
    let out_paths: Vec<String> = matches.into_iter().map(|(_, p)| p).collect();
    if out_paths.is_empty() {
        let mut out = "No files matched.".to_string();
        if files_seen > 0
            && let Some(hint) = path_filter_miss_hint(
                "pattern",
                pattern,
                raw_path,
                root_is_dir,
                files_seen,
                first_candidate.as_ref(),
            )
        {
            out.push_str(&hint);
        }
        if !include_gitignored && skipped_gitignored.load(Ordering::Relaxed) {
            out.push_str(skipped_gitignored_hint());
        }
        Ok(out)
    } else {
        let mut out = out_paths.join("\n");
        if total_found > limit || hit_collect_cap {
            let plus = if hit_collect_cap { "+" } else { "" };
            let limit_hint = truncation_limit_hint(limit);
            out.push_str(&format!(
                "\n\n[truncated: showing {} of {total_found}{plus} matched files; narrow with `{{\"path\":\"...\"}}` or `{{\"pattern\":\"...\"}}`{limit_hint}]",
                out_paths.len()
            ));
        }
        Ok(out)
    }
}
