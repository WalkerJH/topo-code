use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

pub(super) fn path_miss_message(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    raw_path: &str,
) -> String {
    let mut candidates: Vec<(f32, String)> = Vec::new();
    if let Ok(mut cache) = index_cache.lock()
        && let Ok(index) = cache.get_or_refresh(repo)
    {
        for file in &index.files {
            let score = path_match_score(raw_path, &file.path);
            if score >= 0.35 {
                candidates.push((score, file.path.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    let mut out = format!("Path `{raw_path}` not found.\n");
    if candidates.is_empty() {
        let _ = writeln!(out, "Use `glob` or `grep` to locate files in the repo.");
    } else {
        let _ = writeln!(out, "Did you mean:");
        for (_, path) in candidates.into_iter().take(5) {
            let _ = writeln!(out, "  - read(path=\"{path}\")");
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
    if c.contains(&q) || q.contains(&c) {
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
