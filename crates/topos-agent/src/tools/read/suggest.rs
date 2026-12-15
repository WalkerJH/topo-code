use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

pub(super) fn ambiguity_message(
    symbol: &str,
    selected: &[topos_core::lang::ExtractedSymbol],
) -> String {
    let mut msg = format!(
        "Multiple symbols match `{symbol}` ({} total). Specify a canonical id (`id=sym:<file>:<symbol>`) or `path::symbol` to disambiguate:\n",
        selected.len()
    );
    for s in selected.iter().take(15) {
        let _ = writeln!(
            msg,
            "  - {} ({}:{}-{})  id={}",
            s.qualified_name,
            s.file,
            s.span.start_line,
            s.span.end_line,
            s.canonical_id()
        );
    }
    if selected.len() > 15 {
        let _ = writeln!(msg, "  ... ({} more)", selected.len() - 15);
    }
    msg
}

pub(super) fn symbol_miss_message(
    index: &topos_core::RepoIndex,
    symbol: &str,
    scope: Option<&str>,
) -> String {
    let mut out = format!("Symbol `{symbol}` not found in the repo index.\n");
    if let Some(ff) = scope {
        let mut all: Vec<&topos_core::lang::ExtractedSymbol> = Vec::new();
        let mut ranked: Vec<(f32, &topos_core::lang::ExtractedSymbol)> = Vec::new();
        for file in &index.files {
            if file.path != ff && !file.path.ends_with(ff) {
                continue;
            }
            for s in &file.symbols {
                all.push(s);
                let score = symbol_match_score(symbol, s);
                if score >= 0.35 {
                    ranked.push((score, s));
                }
            }
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.file.cmp(&b.1.file))
                .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
        });
        let candidates: Vec<&topos_core::lang::ExtractedSymbol> = if !ranked.is_empty() {
            let _ = writeln!(
                out,
                " Matching definitions in `{ff}` (disambiguate or refine):"
            );
            ranked.into_iter().take(10).map(|(_, s)| s).collect()
        } else if !all.is_empty() {
            let _ = writeln!(out, " Available definitions in `{ff}`:");
            all.sort_by(|a, b| {
                a.span
                    .start_line
                    .cmp(&b.span.start_line)
                    .then_with(|| a.qualified_name.cmp(&b.qualified_name))
            });
            all.into_iter().take(15).collect()
        } else {
            let _ = writeln!(out, " No indexed definitions in `{ff}`.");
            Vec::new()
        };
        for s in candidates {
            let _ = writeln!(
                out,
                "  - {} ({}:{}-{})  id={}",
                s.qualified_name,
                s.file,
                s.span.start_line,
                s.span.end_line,
                s.canonical_id()
            );
        }
    } else {
        let mut ranked: Vec<(f32, &topos_core::lang::ExtractedSymbol)> = index
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter_map(|s| {
                let score = symbol_match_score(symbol, s);
                (score >= 0.35).then_some((score, s))
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.file.cmp(&b.1.file))
                .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
        });
        if ranked.is_empty() {
            let _ = writeln!(out, " No similar definitions found.");
        } else {
            let _ = writeln!(out, " Did you mean:");
            for (_, s) in ranked.into_iter().take(8) {
                let _ = writeln!(
                    out,
                    "  - {} ({}:{}-{})  id={}",
                    s.qualified_name,
                    s.file,
                    s.span.start_line,
                    s.span.end_line,
                    s.canonical_id()
                );
            }
        }
    }
    let _ = write!(
        out,
        "Use `read_symbol(symbol=\"sym:<file>:<symbol>\")`, `read_text(path=\"<file>\")`, or `grep` for text search."
    );
    out
}

fn symbol_match_score(query: &str, sym: &topos_core::lang::ExtractedSymbol) -> f32 {
    let q = query.to_ascii_lowercase();
    if q.is_empty() {
        return 0.0;
    }
    let name = sym.name.to_ascii_lowercase();
    let qname = sym.qualified_name.to_ascii_lowercase();
    let file = sym.file.to_ascii_lowercase();
    let mut score = string_similarity(&q, &name)
        .max(string_similarity(&q, &qname))
        .max(string_similarity(&q, &file));
    // Compare against the path-stripped file name too.
    if let Some(base) = file.rsplit('/').next() {
        score = score.max(string_similarity(&q, base));
    }
    if name.contains(&q) || qname.contains(&q) {
        score = score.max(0.8);
    }
    score
}

pub(super) fn path_miss_message(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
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
            let _ = writeln!(out, "  - read_text(path=\"{path}\")");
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
