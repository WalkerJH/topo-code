use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

const MIN_SUGGESTION_SCORE: f32 = 0.65;

pub(super) enum PathMissCaller<'a> {
    Read,
    List,
    Grep { pattern: &'a str },
}

pub(super) fn path_miss_message(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    raw_path: &str,
    caller: PathMissCaller<'_>,
) -> String {
    let mut candidates: Vec<(f32, bool, String)> = Vec::new();
    if let Ok(mut cache) = index_cache.lock()
        && let Ok(index) = cache.get_or_refresh(repo)
    {
        let mut dirs: BTreeSet<String> = BTreeSet::new();
        for file in &index.files {
            let mut cur = file.path.as_str();
            while let Some((parent, _)) = cur.rsplit_once('/') {
                if parent.is_empty() || !dirs.insert(parent.to_string()) {
                    break;
                }
                cur = parent;
            }
        }
        for file in &index.files {
            let score = path_match_score(raw_path, &file.path);
            if score >= MIN_SUGGESTION_SCORE {
                candidates.push((score, false, file.path.clone()));
            }
        }
        for dir in &dirs {
            let score = path_match_score(raw_path, dir);
            if score >= MIN_SUGGESTION_SCORE {
                candidates.push((score, true, dir.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.len().cmp(&b.2.len()))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut chosen: Vec<(bool, String)> = Vec::new();
    for (_, is_dir, path) in candidates {
        if chosen.len() >= 5 {
            break;
        }
        if chosen.iter().any(|(chosen_is_dir, chosen_path)| {
            *chosen_is_dir && path.starts_with(&format!("{chosen_path}/"))
        }) {
            continue;
        }
        chosen.push((is_dir, path));
    }

    let mut out = format!("Path `{raw_path}` not found.\n");
    if chosen.is_empty() {
        if raw_path.trim_start().starts_with('~') {
            let _ = writeln!(
                out,
                "`~` is not expanded; pass a repo-relative or absolute path."
            );
        }
        let _ = writeln!(
            out,
            "Use `list` for directories, or `glob`/`grep` to locate files in the repo."
        );
    } else {
        let _ = writeln!(out, "Did you mean:");
        for (is_dir, path) in chosen {
            let path_json = serde_json::to_string(&path).unwrap_or_else(|_| format!("\"{path}\""));
            let suffix = if is_dir { " (directory)" } else { "" };
            match caller {
                PathMissCaller::Read | PathMissCaller::List => {
                    let tool = if is_dir { "list" } else { "read" };
                    let _ = writeln!(
                        out,
                        "  - call `{tool}` with `{{\"path\":{path_json}}}`{suffix}"
                    );
                }
                PathMissCaller::Grep { pattern } => {
                    let pattern_json = serde_json::to_string(pattern)
                        .unwrap_or_else(|_| format!("\"{pattern}\""));
                    let _ = writeln!(
                        out,
                        "  - call `grep` with `{{\"pattern\":{pattern_json},\"path\":{path_json}}}`{suffix}"
                    );
                }
            }
        }
    }
    out
}

fn path_match_score(query: &str, candidate: &str) -> f32 {
    let q = query
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase();
    let c = candidate.to_ascii_lowercase();
    let q_base = q.rsplit('/').next().unwrap_or(&q);
    let c_base = c.rsplit('/').next().unwrap_or(&c);
    let mut score = string_similarity(&q, &c).max(string_similarity(q_base, c_base));
    if q.chars().count() >= 3 && c.contains(&q) {
        score = score.max(0.8);
    }
    score
}

fn string_similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let max_len = a_chars.len().max(b_chars.len());
    if max_len == 0 {
        return 1.0;
    }
    let dist = levenshtein_chars(&a_chars, &b_chars);
    1.0 - (dist as f32 / max_len as f32)
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}
