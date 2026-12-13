use crate::index::{IndexedFile, RepoIndex};
use crate::lang::ExtractedSymbol;
use crate::query::read_span_snippet;
use crate::workspace::match_package_root;
use anyhow::{Result, bail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use topos_protocol::{NodeKind, Visibility};

fn kind_label(kind: NodeKind, subkind: Option<&str>) -> &str {
    if let Some(sk) = subkind {
        return sk;
    }
    match kind {
        NodeKind::Function => "fn",
        NodeKind::Method => "method",
        NodeKind::Class => "class",
        NodeKind::Type => "type",
        NodeKind::Variable => "var",
        NodeKind::Macro => "macro",
        NodeKind::Module => "mod",
        NodeKind::File => "file",
    }
}

fn vis_label(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Public => "pub",
        Visibility::Internal => "pub(crate)",
        Visibility::Private => "priv",
    }
}

fn extract_query_tokens(task: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "when", "where", "what",
        "how", "add", "fix", "implement", "update", "test", "tests", "using", "across", "only",
        "file", "files", "code", "need", "should", "make", "work", "verify", "check",
    ];
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for raw in task.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        if raw.len() < 3 {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if !STOP.contains(&lower.as_str()) && seen.insert(lower.clone()) {
            out.push(lower);
        }
        // Split snake_case / kebab-case / camelCase sub-tokens
        for part in raw.split(['_', '-']) {
            let mut start = 0;
            let bytes = part.as_bytes();
            for i in 1..bytes.len() {
                if bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase() {
                    let sub = part[start..i].to_ascii_lowercase();
                    if sub.len() >= 3 && !STOP.contains(&sub.as_str()) && seen.insert(sub.clone()) {
                        out.push(sub);
                    }
                    start = i;
                }
            }
            let tail = part[start..].to_ascii_lowercase();
            if tail.len() >= 3 && !STOP.contains(&tail.as_str()) && seen.insert(tail.clone()) {
                out.push(tail);
            }
        }
    }
    out
}

fn matches_kind_filter(sym: &ExtractedSymbol, filter: &str) -> bool {
    let f = filter.trim().to_ascii_lowercase();
    if let Some(sk) = &sym.subkind {
        if sk.to_ascii_lowercase() == f {
            return true;
        }
    }
    let kind_matches = match f.as_str() {
        "fn" | "function" => sym.kind == NodeKind::Function,
        "method" => sym.kind == NodeKind::Method,
        "class" => sym.kind == NodeKind::Class,
        "type" | "struct" | "interface" | "trait" | "enum" | "type_alias" => {
            sym.kind == NodeKind::Type && f == "type"
        }
        "var" | "variable" | "const" => sym.kind == NodeKind::Variable,
        "macro" => sym.kind == NodeKind::Macro,
        "mod" | "module" => sym.kind == NodeKind::Module,
        "file" => sym.kind == NodeKind::File,
        _ => false,
    };
    kind_matches
}

impl RepoIndex {
    /// Generates a compact structural outline of the repository grouped by package/crate root.
    pub fn repo_outline(&self, max_symbols_per_file: Option<usize>) -> String {
        self.repo_outline_with_options(max_symbols_per_file, None, None)
    }

    /// Generates a structural outline with optional line budget (using graph-centrality ranking
    /// when the full outline exceeds `max_lines`) and optional package root filter.
    pub fn repo_outline_with_options(
        &self,
        max_symbols_per_file: Option<usize>,
        max_lines: Option<usize>,
        package_filter: Option<&str>,
    ) -> String {
        let max_syms = max_symbols_per_file.unwrap_or(10);
        let pkg_filter = package_filter.map(str::trim).filter(|s| !s.is_empty());

        // Group files by package root, using "." for files outside any discovered package.
        let mut by_pkg: BTreeMap<String, Vec<&IndexedFile>> = BTreeMap::new();
        for file in &self.files {
            let pkg = match_package_root(&file.path, &self.package_roots)
                .map(|(root, _, _)| root.to_string())
                .unwrap_or_else(|| ".".to_string());
            if let Some(filter) = pkg_filter
                && pkg != filter
                && !pkg.starts_with(&format!("{filter}/"))
            {
                continue;
            }
            by_pkg.entry(pkg).or_default().push(file);
        }

        let total_files: usize = by_pkg.values().map(|v| v.len()).sum();
        let total_symbols: usize = by_pkg
            .values()
            .flat_map(|v| v.iter())
            .map(|f| f.symbols.len())
            .sum();

        let flat = Self::render_flat_outline(&by_pkg, total_files, total_symbols, max_syms);
        let Some(budget) = max_lines else {
            return flat;
        };
        if flat.lines().count() <= budget {
            return flat;
        }

        self.render_ranked_outline(&by_pkg, total_files, total_symbols, max_syms, budget)
    }

    fn render_flat_outline(
        by_pkg: &BTreeMap<String, Vec<&IndexedFile>>,
        total_files: usize,
        total_symbols: usize,
        max_syms: usize,
    ) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Repo Outline ({total_files} files, {total_symbols} symbols, {} packages)",
            by_pkg.len()
        );

        for (pkg, files) in by_pkg {
            let mut sorted_files = files.clone();
            sorted_files.sort_by(|a, b| a.path.cmp(&b.path));
            let _ = writeln!(out, "\n## {pkg}");
            for file in sorted_files {
                let _ = writeln!(out, "- {} ({} syms)", file.path, file.symbols.len());
                if file.symbols.is_empty() || max_syms == 0 {
                    continue;
                }

                // Prefer public/exported symbols first, preserving source order within each tier.
                let mut prioritized: Vec<&ExtractedSymbol> = file.symbols.iter().collect();
                prioritized.sort_by_key(|s| {
                    let vis_rank = match s.visibility {
                        Visibility::Public => 0,
                        Visibility::Internal => 1,
                        Visibility::Private => 2,
                    };
                    (vis_rank, s.span.start_line)
                });

                let shown = prioritized.len().min(max_syms);
                for sym in &prioritized[..shown] {
                    let vis = vis_label(sym.visibility);
                    let _ = writeln!(
                        out,
                        "    {vis} {} {} [L{}-{}]",
                        kind_label(sym.kind, sym.subkind.as_deref()),
                        sym.qualified_name,
                        sym.span.start_line,
                        sym.span.end_line
                    );
                }
                if prioritized.len() > shown {
                    let _ = writeln!(out, "    ... (+{} more)", prioritized.len() - shown);
                }
            }
        }

        out
    }

    fn render_ranked_outline(
        &self,
        by_pkg: &BTreeMap<String, Vec<&IndexedFile>>,
        total_files: usize,
        total_symbols: usize,
        max_syms: usize,
        budget: usize,
    ) -> String {
        // Build symbol-name -> defining file indices for fast PageRank + reference scoring.
        let mut file_idx_by_path: HashMap<&str, usize> = HashMap::with_capacity(self.files.len());
        let mut name_to_files: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, f) in self.files.iter().enumerate() {
            file_idx_by_path.insert(f.path.as_str(), idx);
            for s in &f.symbols {
                if matches!(s.visibility, Visibility::Public | Visibility::Internal) {
                    name_to_files.entry(s.name.as_str()).or_default().push(idx);
                }
            }
        }

        // Count per-symbol incoming references and file-to-file adjacency for PageRank.
        let n = self.files.len().max(1);
        let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut sym_refs: HashMap<(&str, &str), usize> = HashMap::new();

        for (src_idx, file) in self.files.iter().enumerate() {
            let mut targets: HashSet<usize> = HashSet::new();
            for call in &file.calls {
                sym_refs
                    .entry((call.callee.as_str(), ""))
                    .and_modify(|c| *c += 1)
                    .or_insert(1);
                if let Some(defs) = name_to_files.get(call.callee.as_str())
                    && defs.len() <= 5
                {
                    for &dst_idx in defs {
                        if dst_idx != src_idx {
                            targets.insert(dst_idx);
                        }
                    }
                }
            }
            for tref in &file.type_refs {
                sym_refs
                    .entry((tref.type_name.as_str(), ""))
                    .and_modify(|c| *c += 1)
                    .or_insert(1);
                if let Some(defs) = name_to_files.get(tref.type_name.as_str())
                    && defs.len() <= 5
                {
                    for &dst_idx in defs {
                        if dst_idx != src_idx {
                            targets.insert(dst_idx);
                        }
                    }
                }
            }
            out_edges[src_idx] = targets.into_iter().collect();
        }

        // 5-iteration PageRank (d = 0.85)
        let mut rank = vec![1.0_f64 / n as f64; n];
        let damping = 0.85_f64;
        for _ in 0..5 {
            let mut next = vec![(1.0 - damping) / n as f64; n];
            for (src, edges) in out_edges.iter().enumerate() {
                if edges.is_empty() {
                    continue;
                }
                let share = damping * rank[src] / edges.len() as f64;
                for &dst in edges {
                    next[dst] += share;
                }
            }
            rank = next;
        }

        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Repo Outline ({total_files} files, {total_symbols} symbols, {} packages, budget={budget} lines)",
            by_pkg.len()
        );
        let mut lines_used = 1usize;

        // 1. Package summary map (always emitted so the agent sees the full monorepo layout)
        let _ = writeln!(out, "\n## Packages");
        lines_used += 2;
        let mut pkg_rows: Vec<(&str, usize, usize)> = by_pkg
            .iter()
            .map(|(pkg, files)| {
                let syms: usize = files.iter().map(|f| f.symbols.len()).sum();
                (pkg.as_str(), files.len(), syms)
            })
            .collect();
        pkg_rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));

        let pkg_budget = (budget / 2).max(15);
        for (idx, (pkg, fcount, scount)) in pkg_rows.iter().enumerate() {
            if idx >= pkg_budget {
                let _ = writeln!(out, "- ... (+{} more packages)", pkg_rows.len() - idx);
                lines_used += 1;
                break;
            }
            let file_names: Vec<&str> = by_pkg
                .get(*pkg)
                .map(|files| {
                    let mut names: Vec<&str> = files
                        .iter()
                        .map(|f| {
                            f.path
                                .strip_prefix(&format!("{pkg}/"))
                                .unwrap_or(f.path.as_str())
                        })
                        .collect();
                    names.sort();
                    names
                })
                .unwrap_or_default();
            let preview: String = if file_names.len() <= 14 {
                file_names.join(", ")
            } else {
                format!(
                    "{}, ... (+{} more)",
                    file_names[..12].join(", "),
                    file_names.len() - 12
                )
            };
            let _ = writeln!(out, "- {pkg} ({fcount} files, {scount} syms): {preview}");
            lines_used += 1;
        }

        // 2. Rank candidate files per package by PageRank + public symbol count,
        // then interleave round-robin across packages so no single crate crowds out UI/app packages.
        let mut per_pkg_ranked: Vec<Vec<(f64, &IndexedFile)>> = Vec::new();
        let mut total_non_empty = 0usize;
        for (pkg, _, _) in &pkg_rows {
            if let Some(files) = by_pkg.get(*pkg) {
                let mut v: Vec<(f64, &IndexedFile)> = Vec::new();
                for &file in files {
                    if file.symbols.is_empty() {
                        continue;
                    }
                    let idx = file_idx_by_path.get(file.path.as_str()).copied().unwrap_or(0);
                    let pub_bonus = file
                        .symbols
                        .iter()
                        .filter(|s| matches!(s.visibility, Visibility::Public))
                        .count() as f64
                        * 1e-4;
                    v.push((rank[idx] + pub_bonus, file));
                }
                v.sort_by(|a, b| {
                    b.0.partial_cmp(&a.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.1.path.cmp(&b.1.path))
                });
                total_non_empty += v.len();
                if !v.is_empty() {
                    per_pkg_ranked.push(v);
                }
            }
        }
        let mut ranked_files: Vec<(f64, &IndexedFile)> = Vec::with_capacity(total_non_empty);
        let mut round = 0usize;
        loop {
            let mut pushed = false;
            for bucket in &per_pkg_ranked {
                if let Some(&item) = bucket.get(round) {
                    ranked_files.push(item);
                    pushed = true;
                }
            }
            if !pushed {
                break;
            }
            round += 1;
        }
        let effective_max_syms = if by_pkg.len() > 2 && max_syms > 5 {
            5
        } else {
            max_syms
        };

        let _ = writeln!(out, "\n## Top Central Files & Symbols");
        lines_used += 2;

        let mut shown_files = 0usize;
        for (_, file) in &ranked_files {
            if lines_used + 2 > budget.saturating_sub(1) {
                break;
            }
            let _ = writeln!(out, "- {} ({} syms)", file.path, file.symbols.len());
            lines_used += 1;
            shown_files += 1;

            if effective_max_syms == 0 {
                continue;
            }

            let mut prioritized: Vec<(usize, u8, usize, &ExtractedSymbol)> = file
                .symbols
                .iter()
                .map(|s| {
                    let refs = sym_refs.get(&(s.name.as_str(), "")).copied().unwrap_or(0);
                    let vis_rank = match s.visibility {
                        Visibility::Public => 0,
                        Visibility::Internal => 1,
                        Visibility::Private => 2,
                    };
                    (refs, vis_rank, s.span.start_line, s)
                })
                .collect();
            prioritized.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });

            let available = budget.saturating_sub(1).saturating_sub(lines_used);
            let shown = prioritized.len().min(effective_max_syms).min(available);
            for (refs, _, _, sym) in &prioritized[..shown] {
                let vis = vis_label(sym.visibility);
                let ref_tag = if *refs > 0 {
                    format!(" (refs: {refs})")
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "    {vis} {} {} [L{}-{}]{ref_tag}",
                    kind_label(sym.kind, sym.subkind.as_deref()),
                    sym.qualified_name,
                    sym.span.start_line,
                    sym.span.end_line
                );
                lines_used += 1;
            }
        }

        if shown_files < ranked_files.len() {
            let _ = writeln!(
                out,
                "... (showing {shown_files} of {} non-empty files; call `repo_outline(package=\"<pkg>\")` to drill into a specific package)",
                ranked_files.len()
            );
        }

        out
    }

    /// Generates a task-seeded cold-start context packet using Personalized PageRank over
    /// the repo's reference graph, combining a compact package map with source snippets and
    /// 1-hop neighborhood info for the most task-relevant symbols.
    pub fn prime(&self, repo: &Path, task: &str, max_lines: Option<usize>) -> String {
        let budget = max_lines.unwrap_or(220).max(40);
        let query_tokens = extract_query_tokens(task);

        let n = self.files.len();
        if n == 0 {
            return "# Topos Prime (empty repository)\n".to_string();
        }

        // Build file & symbol indices + adjacency list
        let mut name_to_files: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, f) in self.files.iter().enumerate() {
            for s in &f.symbols {
                if matches!(s.visibility, Visibility::Public | Visibility::Internal) {
                    name_to_files.entry(s.name.as_str()).or_default().push(idx);
                }
            }
        }

        let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut sym_refs: HashMap<&str, usize> = HashMap::new();
        for (src_idx, file) in self.files.iter().enumerate() {
            let mut targets: HashSet<usize> = HashSet::new();
            for call in &file.calls {
                *sym_refs.entry(call.callee.as_str()).or_insert(0) += 1;
                if let Some(defs) = name_to_files.get(call.callee.as_str())
                    && defs.len() <= 5
                {
                    for &dst in defs {
                        if dst != src_idx {
                            targets.insert(dst);
                        }
                    }
                }
            }
            for tref in &file.type_refs {
                *sym_refs.entry(tref.type_name.as_str()).or_insert(0) += 1;
                if let Some(defs) = name_to_files.get(tref.type_name.as_str())
                    && defs.len() <= 5
                {
                    for &dst in defs {
                        if dst != src_idx {
                            targets.insert(dst);
                        }
                    }
                }
            }
            out_edges[src_idx] = targets.into_iter().collect();
        }

        // Score seed relevance per symbol and per file from task tokens
        let mut file_seed = vec![0.0_f64; n];
        let mut sym_scores: Vec<(f64, usize, &ExtractedSymbol)> = Vec::new();
        for (f_idx, file) in self.files.iter().enumerate() {
            let path_lower = file.path.to_ascii_lowercase();
            let mut path_bonus = 0.0;
            for tok in &query_tokens {
                if path_lower.contains(tok.as_str()) {
                    path_bonus += 3.0;
                }
            }
            file_seed[f_idx] += path_bonus;

            for sym in &file.symbols {
                let name_lower = sym.name.to_ascii_lowercase();
                let qname_lower = sym.qualified_name.to_ascii_lowercase();
                let mut score = path_bonus * 0.5;
                for tok in &query_tokens {
                    if name_lower == *tok {
                        score += 12.0;
                    } else if qname_lower.contains(tok.as_str()) {
                        score += 5.0;
                    }
                }
                let refs = sym_refs.get(sym.name.as_str()).copied().unwrap_or(0) as f64;
                score += (refs + 1.0).ln() * 0.5;
                file_seed[f_idx] += score;
                sym_scores.push((score, f_idx, sym));
            }
        }

        let seed_sum: f64 = file_seed.iter().sum();
        let teleport: Vec<f64> = if seed_sum > 0.0 {
            file_seed.iter().map(|s| s / seed_sum).collect()
        } else {
            vec![1.0 / n as f64; n]
        };

        // 6-iteration Personalized PageRank
        let mut ppr = teleport.clone();
        let damping = 0.85_f64;
        for _ in 0..6 {
            let mut next: Vec<f64> = teleport.iter().map(|t| (1.0 - damping) * t).collect();
            for (src, edges) in out_edges.iter().enumerate() {
                if edges.is_empty() {
                    continue;
                }
                let share = damping * ppr[src] / edges.len() as f64;
                for &dst in edges {
                    next[dst] += share;
                }
            }
            ppr = next;
        }

        // Re-rank symbols combining direct lexical match + file PPR
        for (score, f_idx, _) in &mut sym_scores {
            *score += ppr[*f_idx] * 50.0;
        }
        sym_scores.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.2.file.cmp(&b.2.file))
                .then_with(|| a.2.span.start_line.cmp(&b.2.span.start_line))
        });

        let mut out = String::new();
        let total_symbols: usize = self.files.iter().map(|f| f.symbols.len()).sum();
        let _ = writeln!(
            out,
            "# Topos Prime ({n} files, {total_symbols} symbols, budget={budget} lines)"
        );
        let mut lines_used = 1usize;

        // 1. Compact Package Map
        let mut by_pkg: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for file in &self.files {
            let pkg = match_package_root(&file.path, &self.package_roots)
                .map(|(root, _, _)| root.to_string())
                .unwrap_or_else(|| ".".to_string());
            let entry = by_pkg.entry(pkg).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += file.symbols.len();
        }
        let _ = writeln!(out, "\n## Packages ({})", by_pkg.len());
        lines_used += 2;
        let mut pkg_rows: Vec<(String, usize, usize)> = by_pkg
            .into_iter()
            .map(|(p, (f, s))| (p, f, s))
            .collect();
        pkg_rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let pkg_cap = (budget / 5).max(8);
        for (idx, (pkg, fc, sc)) in pkg_rows.iter().enumerate() {
            if idx >= pkg_cap {
                let _ = writeln!(out, "- ... (+{} more)", pkg_rows.len() - idx);
                lines_used += 1;
                break;
            }
            let _ = writeln!(out, "- {pkg} ({fc} files, {sc} syms)");
            lines_used += 1;
        }

        // 2. Top Task-Relevant Files (by PPR)
        let mut ranked_files: Vec<(f64, usize)> = ppr
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.files[*i].symbols.is_empty())
            .map(|(i, &score)| (score, i))
            .collect();
        ranked_files.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        let _ = writeln!(out, "\n## Top Relevant Files");
        lines_used += 2;
        for &(_, f_idx) in ranked_files.iter().take(8) {
            if lines_used + 4 >= budget {
                break;
            }
            let f = &self.files[f_idx];
            let _ = writeln!(out, "- {} ({} syms)", f.path, f.symbols.len());
            lines_used += 1;
        }

        // 3. Working Set Snippets (top task-relevant symbols with source slices)
        let _ = writeln!(out, "\n## Task Working Set");
        lines_used += 2;
        let mut seen_sym_ids: HashSet<String> = HashSet::new();
        for (_, f_idx, sym) in sym_scores.iter().take(12) {
            if lines_used + 4 >= budget {
                break;
            }
            let cid = sym.canonical_id();
            if !seen_sym_ids.insert(cid.clone()) {
                continue;
            }
            let _ = writeln!(
                out,
                "\n### {} {} ({}:{}-{}) id={}",
                kind_label(sym.kind, sym.subkind.as_deref()),
                sym.qualified_name,
                sym.file,
                sym.span.start_line,
                sym.span.end_line,
                cid
            );
            lines_used += 2;

            let file_entry = &self.files[*f_idx];
            if !file_entry.imports.is_empty() && lines_used + 2 < budget {
                let imps: Vec<&str> = file_entry
                    .imports
                    .iter()
                    .map(|i| i.source.trim())
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .collect();
                if !imps.is_empty() {
                    let _ = writeln!(out, "// Imports: {}", imps.join(", "));
                    lines_used += 1;
                }
            }

            if let Some(snippet) = read_span_snippet(repo, &sym.span) {
                let remaining = budget.saturating_sub(lines_used);
                let slice_cap = remaining.min(28);
                let mut lines = snippet.lines().enumerate();
                for (offset, line) in (&mut lines).take(slice_cap) {
                    let line_no = sym.span.start_line + offset;
                    let _ = writeln!(out, "{line_no:>4}: {line}");
                    lines_used += 1;
                }
                if lines.next().is_some() && lines_used < budget {
                    let _ = writeln!(
                        out,
                        "    ... (truncated; read {}:{}-{} for full body, or call topos_symbol_neighborhood(\"{cid}\") for callers/callees)",
                        sym.file, sym.span.start_line, sym.span.end_line
                    );
                    lines_used += 1;
                }
            }
        }

        let _ = writeln!(
            out,
            "\nNext: use topos_symbol_neighborhood(\"sym:<file>:<name>\") for import-scoped callers of common names, or topos_repo_outline(package=\"<pkg>\", max_lines=150) to inspect a package."
        );

        out
    }

    /// Searches symbols across the repo by name, qualified name, or file path.
    pub fn find_symbol(
        &self,
        query: &str,
        kind_filter: Option<&str>,
        limit: Option<usize>,
    ) -> String {
        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();
        let max_results = limit.unwrap_or(25).max(1);

        let mut matches: Vec<(u8, &ExtractedSymbol)> = Vec::new();
        for file in &self.files {
            for sym in &file.symbols {
                if let Some(kf) = kind_filter {
                    if !matches_kind_filter(sym, kf) {
                        continue;
                    }
                }
                if q_lower.is_empty() {
                    matches.push((3, sym));
                    continue;
                }

                let name_lower = sym.name.to_ascii_lowercase();
                let qname_lower = sym.qualified_name.to_ascii_lowercase();
                let file_lower = sym.file.to_ascii_lowercase();

                let rank = if name_lower == q_lower || qname_lower == q_lower {
                    0
                } else if name_lower.starts_with(&q_lower) || qname_lower.starts_with(&q_lower) {
                    1
                } else if name_lower.contains(&q_lower) || qname_lower.contains(&q_lower) {
                    2
                } else if file_lower.contains(&q_lower) {
                    3
                } else {
                    continue;
                };
                matches.push((rank, sym));
            }
        }

        matches.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.file.cmp(&b.1.file))
                .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
        });

        let total = matches.len();
        if total == 0 {
            return format!("No symbols found matching '{query}'.");
        }

        let mut out = String::new();
        let _ = writeln!(out, "Found {total} symbol(s) matching '{query}':");
        for (_, sym) in matches.into_iter().take(max_results) {
            let vis = vis_label(sym.visibility);
            let vis_tag = if vis.is_empty() {
                String::new()
            } else {
                format!(" [{vis}]")
            };
            let _ = writeln!(
                out,
                "- {} {}  {}:{}-{}{}  id={}",
                kind_label(sym.kind, sym.subkind.as_deref()),
                sym.qualified_name,
                sym.file,
                sym.span.start_line,
                sym.span.end_line,
                vis_tag,
                sym.canonical_id()
            );
            let sig = sym.signature_text.trim();
            if !sig.is_empty() {
                let first_line = sig.lines().next().unwrap_or(sig);
                let _ = writeln!(out, "    {first_line}");
            }
        }
        if total > max_results {
            let _ = writeln!(
                out,
                "... ({} more omitted; refine query or increase limit)",
                total - max_results
            );
        }
        out
    }

    /// Reads the exact source code span for a symbol by canonical id, qualified_name, or name.
    pub fn read_symbol(&self, repo: &Path, target: &str) -> Result<String> {
        let sym = self.resolve_symbol(target)?;
        let snippet = read_span_snippet(repo, &sym.span).ok_or_else(|| {
            anyhow::anyhow!(
                "failed to read span {}:{}-{}",
                sym.file,
                sym.span.start_line,
                sym.span.end_line
            )
        })?;

        let mut out = String::new();
        let _ = writeln!(
            out,
            "// {}:{}-{} ({} {}) id={}",
            sym.file,
            sym.span.start_line,
            sym.span.end_line,
            kind_label(sym.kind, sym.subkind.as_deref()),
            sym.qualified_name,
            sym.canonical_id()
        );
        if let Some(file_entry) = self.files.iter().find(|f| f.path == sym.file)
            && !file_entry.imports.is_empty()
        {
            let imports: Vec<&str> = file_entry
                .imports
                .iter()
                .map(|i| i.source.trim())
                .filter(|s| !s.is_empty())
                .take(25)
                .collect();
            if !imports.is_empty() {
                let _ = writeln!(out, "// Imports: {}", imports.join(", "));
            }
        }
        for (idx, line) in snippet.lines().enumerate() {
            let line_no = sym.span.start_line + idx;
            let _ = writeln!(out, "{line_no:>4}: {line}");
        }
        Ok(out)
    }

    /// Returns callers and/or callees for any symbol in the repo index.
    pub fn symbol_neighborhood(&self, target: &str, direction: &str) -> Result<String> {
        self.symbol_neighborhood_with_file(target, direction, None)
    }

    /// Returns callers and/or callees for a symbol, optionally narrowed by a file path filter.
    /// When `target` matches 2-3 symbols and no `file_filter` narrows it further, renders all
    /// matching neighborhoods inline to avoid an extra disambiguation round-trip.
    pub fn symbol_neighborhood_with_file(
        &self,
        target: &str,
        direction: &str,
        file_filter: Option<&str>,
    ) -> Result<String> {
        let targets = self.resolve_symbols(target, file_filter)?;
        let include_callers = matches!(direction, "callers" | "both");
        let include_callees = matches!(direction, "callees" | "both");

        let mut sym_by_id: HashMap<String, &ExtractedSymbol> = HashMap::new();
        let mut syms_by_name: HashMap<&str, Vec<&ExtractedSymbol>> = HashMap::new();
        let mut file_by_path: HashMap<&str, &IndexedFile> = HashMap::new();
        for file in &self.files {
            file_by_path.insert(file.path.as_str(), file);
            for s in &file.symbols {
                sym_by_id.insert(s.canonical_id(), s);
                syms_by_name.entry(s.name.as_str()).or_default().push(s);
            }
        }

        let mut sections = Vec::with_capacity(targets.len());
        for sym in targets {
            let target_id = sym.canonical_id();
            let target_lang = file_by_path.get(sym.file.as_str()).map(|f| f.lang);

            let mut callers: Vec<(&str, &ExtractedSymbol)> = Vec::new();
            let mut seen_callers: HashSet<String> = HashSet::new();

            if include_callers {
                for file in &self.files {
                    if target_lang.is_some_and(|tl| !file.lang.is_compatible_with(tl)) {
                        continue;
                    }
                    let import_strings: Vec<&str> =
                        file.imports.iter().map(|i| i.source.as_str()).collect();
                    let same_file = file.path == sym.file;
                    let imported = !same_file
                        && file.lang.adapter().import_matches_file(
                            &sym.file,
                            &sym.name,
                            &import_strings,
                            &self.package_roots,
                        );

                    for call in &file.calls {
                        if call.callee != sym.name {
                            continue;
                        }
                        let qual_matched = !same_file
                            && !imported
                            && call.qualifier.as_deref().is_some_and(|q| {
                                file.lang.adapter().import_matches_file(
                                    &sym.file,
                                    &sym.name,
                                    &[q],
                                    &self.package_roots,
                                )
                            });
                        if !same_file && !imported && !qual_matched {
                            continue;
                        }
                        let Some(caller_id) = &call.enclosing_symbol else {
                            continue;
                        };
                        if caller_id == &target_id {
                            continue;
                        }
                        if let Some(caller_sym) = sym_by_id.get(caller_id)
                            && seen_callers.insert(caller_id.clone())
                        {
                            callers.push(("calls", caller_sym));
                        }
                    }

                    if same_file || imported {
                        for tref in &file.type_refs {
                            if tref.type_name != sym.name {
                                continue;
                            }
                            let Some(caller_id) = &tref.enclosing_symbol else {
                                continue;
                            };
                            if caller_id == &target_id {
                                continue;
                            }
                            if let Some(caller_sym) = sym_by_id.get(caller_id)
                                && seen_callers.insert(caller_id.clone())
                            {
                                callers.push(("refs_type", caller_sym));
                            }
                        }
                    }
                }
            }

            let mut callees: Vec<(&str, &ExtractedSymbol)> = Vec::new();
            let mut seen_callees: HashSet<String> = HashSet::new();

            if include_callees
                && let Some(target_file) = file_by_path.get(sym.file.as_str())
            {
                let import_strings: Vec<&str> = target_file
                    .imports
                    .iter()
                    .map(|i| i.source.as_str())
                    .collect();

                for call in &target_file.calls {
                    if call.enclosing_symbol.as_deref() != Some(target_id.as_str()) {
                        continue;
                    }
                    let Some(candidates) = syms_by_name.get(call.callee.as_str()) else {
                        continue;
                    };
                    for cand in candidates {
                        if file_by_path
                            .get(cand.file.as_str())
                            .is_some_and(|cf| !cf.lang.is_compatible_with(target_file.lang))
                        {
                            continue;
                        }
                        let cand_id = cand.canonical_id();
                        if cand_id == target_id {
                            continue;
                        }
                        let same_file = cand.file == target_file.path;
                        let imported = !same_file
                            && target_file.lang.adapter().import_matches_file(
                                &cand.file,
                                &cand.name,
                                &import_strings,
                                &self.package_roots,
                            );
                        let qual_matched = !same_file
                            && !imported
                            && call.qualifier.as_deref().is_some_and(|q| {
                                target_file.lang.adapter().import_matches_file(
                                    &cand.file,
                                    &cand.name,
                                    &[q],
                                    &self.package_roots,
                                )
                            });
                        if (same_file || imported || qual_matched)
                            && seen_callees.insert(cand_id)
                        {
                            callees.push(("calls", cand));
                        }
                    }
                }

                for tref in &target_file.type_refs {
                    if tref.enclosing_symbol.as_deref() != Some(target_id.as_str()) {
                        continue;
                    }
                    let Some(candidates) = syms_by_name.get(tref.type_name.as_str()) else {
                        continue;
                    };
                    for cand in candidates {
                        if file_by_path
                            .get(cand.file.as_str())
                            .is_some_and(|cf| !cf.lang.is_compatible_with(target_file.lang))
                        {
                            continue;
                        }
                        let cand_id = cand.canonical_id();
                        if cand_id == target_id {
                            continue;
                        }
                        let same_file = cand.file == target_file.path;
                        let imported = !same_file
                            && target_file.lang.adapter().import_matches_file(
                                &cand.file,
                                &cand.name,
                                &import_strings,
                                &self.package_roots,
                            );
                        if (same_file || imported) && seen_callees.insert(cand_id) {
                            callees.push(("refs_type", cand));
                        }
                    }
                }
            }

            callers.sort_by(|a, b| {
                a.1.file
                    .cmp(&b.1.file)
                    .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
            });
            callees.sort_by(|a, b| {
                a.1.file
                    .cmp(&b.1.file)
                    .then_with(|| a.1.span.start_line.cmp(&b.1.span.start_line))
            });

            let mut out = String::new();
            let _ = writeln!(
                out,
                "# Neighborhood for {} {} ({}:{}-{})  id={}",
                kind_label(sym.kind, sym.subkind.as_deref()),
                sym.qualified_name,
                sym.file,
                sym.span.start_line,
                sym.span.end_line,
                target_id
            );

            if include_callers {
                let _ = writeln!(out, "\n## Callers / Referencers ({})", callers.len());
                if callers.is_empty() {
                    let _ = writeln!(out, "  (none)");
                } else {
                    for (edge_kind, s) in &callers {
                        let _ = writeln!(
                            out,
                            "- [{edge_kind}] {} {}  {}:{}-{}",
                            kind_label(s.kind, s.subkind.as_deref()),
                            s.qualified_name,
                            s.file,
                            s.span.start_line,
                            s.span.end_line,
                        );
                        let sig = s.signature_text.trim();
                        if !sig.is_empty() {
                            let first_line = sig.lines().next().unwrap_or(sig);
                            let _ = writeln!(out, "    {first_line}");
                        }
                    }
                }
            }

            if include_callees {
                let _ = writeln!(out, "\n## Callees / Referenced Types ({})", callees.len());
                if callees.is_empty() {
                    let _ = writeln!(out, "  (none)");
                } else {
                    for (edge_kind, s) in &callees {
                        let _ = writeln!(
                            out,
                            "- [{edge_kind}] {} {}  {}:{}-{}",
                            kind_label(s.kind, s.subkind.as_deref()),
                            s.qualified_name,
                            s.file,
                            s.span.start_line,
                            s.span.end_line,
                        );
                        let sig = s.signature_text.trim();
                        if !sig.is_empty() {
                            let first_line = sig.lines().next().unwrap_or(sig);
                            let _ = writeln!(out, "    {first_line}");
                        }
                    }
                }
            }

            sections.push(out);
        }

        Ok(sections.join("\n---\n\n"))
    }

    fn resolve_symbol(&self, target: &str) -> Result<&ExtractedSymbol> {
        let matches = self.resolve_symbols(target, None)?;
        if matches.len() == 1 {
            Ok(matches[0])
        } else {
            Err(ambiguous_error(target, &matches))
        }
    }

    fn resolve_symbols(
        &self,
        target: &str,
        file_filter: Option<&str>,
    ) -> Result<Vec<&ExtractedSymbol>> {
        let normalized_target: std::borrow::Cow<'_, str> = if let Some(rest) = target.strip_prefix("sym:")
            && let Some((file, sym)) = rest.split_once('#')
        {
            std::borrow::Cow::Owned(format!("sym:{file}:{sym}"))
        } else {
            std::borrow::Cow::Borrowed(target)
        };

        // 1. Exact canonical ID match (accepts both `sym:file:name` and legacy `sym:file#name`).
        for file in &self.files {
            for sym in &file.symbols {
                if sym.canonical_id() == normalized_target.as_ref() {
                    return Ok(vec![sym]);
                }
            }
        }

        let file_filter = file_filter.map(str::trim).filter(|s| !s.is_empty());

        // 2. Qualified name match (accepts both `Type.method` and `Type::method`).
        let dotted_target = target.replace("::", ".");
        let q_matches: Vec<&ExtractedSymbol> = self
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter(|s| s.qualified_name == target || s.qualified_name == dotted_target)
            .filter(|s| file_filter.is_none_or(|f| s.file == f || s.file.ends_with(f) || s.file.contains(f)))
            .collect();
        if !q_matches.is_empty() {
            if q_matches.len() <= 3 {
                return Ok(q_matches);
            }
            return Err(ambiguous_error(target, &q_matches));
        }

        // 3. Short name match.
        let n_matches: Vec<&ExtractedSymbol> = self
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter(|s| s.name == target)
            .filter(|s| file_filter.is_none_or(|f| s.file == f || s.file.ends_with(f) || s.file.contains(f)))
            .collect();
        if !n_matches.is_empty() {
            if n_matches.len() <= 3 {
                return Ok(n_matches);
            }
            return Err(ambiguous_error(target, &n_matches));
        }

        bail!("symbol '{target}' not found in repo index")
    }
}

fn ambiguous_error(target: &str, matches: &[&ExtractedSymbol]) -> anyhow::Error {
    let mut msg = format!(
        "symbol '{target}' is ambiguous ({} matches); specify canonical id:\n",
        matches.len()
    );
    for s in matches.iter().take(10) {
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
    anyhow::anyhow!(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{ExtractedCall, ExtractedImport, ExtractedSymbol, LanguageId};
    use topos_protocol::SourceSpan;

    fn sample_sym(file: &str, name: &str, kind: NodeKind, start: usize, end: usize) -> ExtractedSymbol {
        ExtractedSymbol {
            file: file.to_string(),
            kind,
            subkind: None,
            name: name.to_string(),
            qualified_name: name.to_string(),
            owner_name: None,
            visibility: Visibility::Public,
            span: SourceSpan {
                file: file.to_string(),
                start_line: start,
                end_line: end,
                start_byte: 0,
                end_byte: 0,
            },
            signature_text: format!("pub fn {name}()"),
            body_span: None,
            normalized_ast_hash: 0,
            body_ast_hash: None,
            body_tokens: Vec::new(),
        }
    }

    #[test]
    fn outline_find_and_neighborhood_work() {
        let idx = RepoIndex {
            package_roots: vec!["crates/app".to_string()],
            files: vec![
                IndexedFile {
                    path: "crates/app/src/main.rs".to_string(),
                    lang: LanguageId::Rust,
                    symbols: vec![sample_sym("crates/app/src/main.rs", "run", NodeKind::Function, 1, 5)],
                    imports: vec![ExtractedImport {
                        source: "crate::util::helper".to_string(),
                        span: SourceSpan {
                            file: "crates/app/src/main.rs".to_string(),
                            start_line: 1,
                            end_line: 1,
                            start_byte: 0,
                            end_byte: 0,
                        },
                    }],
                    calls: vec![ExtractedCall {
                        callee: "helper".to_string(),
                        qualifier: None,
                        byte_offset: 10,
                        enclosing_symbol: Some("sym:crates/app/src/main.rs:run".to_string()),
                    }],
                    type_refs: Vec::new(),
                },
                IndexedFile {
                    path: "crates/app/src/util.rs".to_string(),
                    lang: LanguageId::Rust,
                    symbols: vec![sample_sym("crates/app/src/util.rs", "helper", NodeKind::Function, 1, 3)],
                    imports: Vec::new(),
                    calls: Vec::new(),
                    type_refs: Vec::new(),
                },
            ],
        };

        let outline = idx.repo_outline(Some(5));
        assert!(outline.contains("## crates/app"));
        assert!(outline.contains("pub fn run [L1-5]"));

        let found = idx.find_symbol("helper", Some("fn"), Some(10));
        assert!(found.contains("crates/app/src/util.rs:1-3"));

        let hood = idx.symbol_neighborhood("helper", "both").unwrap();
        assert!(hood.contains("[calls] fn run"));
        assert!(idx.symbol_neighborhood("sym:crates/app/src/util.rs:helper", "both").is_ok());
        assert!(idx.symbol_neighborhood("sym:crates/app/src/util.rs#helper", "both").is_ok());

        // Ranked/budgeted outline & package filter
        let ranked = idx.repo_outline_with_options(Some(5), Some(5), None);
        assert!(ranked.contains("## Packages"));
        assert!(ranked.contains("## Top Central Files & Symbols"));

        let filtered = idx.repo_outline_with_options(Some(5), None, Some("crates/app"));
        assert!(filtered.contains("crates/app/src/util.rs"));
    }

    #[test]
    fn symbol_neighborhood_handles_qualified_calls_cross_lang_and_ambiguity() {
        use crate::lang::parse_file;

        let core_src = "pub struct SystemDelta { pub x: i32 }\npub fn compute_delta() -> SystemDelta { SystemDelta { x: 1 } }\n";
        let cli_src = "fn dispatch() { let _ = topos_core::compute_delta(); }\n";
        let ts_src = "export interface SystemDelta { x: number }\nexport function compute_delta(): SystemDelta { return { x: 1 }; }\n";

        let core_parsed = parse_file("crates/topos-core/src/engine.rs", LanguageId::Rust, core_src).unwrap();
        let cli_parsed = parse_file("crates/topos-cli/src/mcp.rs", LanguageId::Rust, cli_src).unwrap();
        let ts_parsed = parse_file("packages/topos-ui/src/types.ts", LanguageId::TypeScript, ts_src).unwrap();

        let to_indexed = |p: crate::lang::ParsedFile| IndexedFile {
            path: p.path,
            lang: p.lang,
            symbols: p.symbols,
            imports: p.imports,
            calls: p.calls,
            type_refs: p.type_refs,
        };

        let idx = RepoIndex {
            package_roots: vec![
                "crates/topos-core".to_string(),
                "crates/topos-cli".to_string(),
                "packages/topos-ui".to_string(),
            ],
            files: vec![to_indexed(core_parsed), to_indexed(cli_parsed), to_indexed(ts_parsed)],
        };

        // 1. Ambiguous name (2 matches) renders inline without erroring
        let both = idx.symbol_neighborhood("compute_delta", "both").unwrap();
        assert!(both.contains("crates/topos-core/src/engine.rs"));
        assert!(both.contains("packages/topos-ui/src/types.ts"));

        // 2. Qualified Rust call without `use` is found, and TS SystemDelta is NOT leaked as a callee
        let rust_only = idx
            .symbol_neighborhood_with_file("compute_delta", "both", Some("engine.rs"))
            .unwrap();
        assert!(rust_only.contains("[calls] fn dispatch  crates/topos-cli/src/mcp.rs"));
        assert!(!rust_only.contains("packages/topos-ui/src/types.ts"));
        assert!(!rust_only.contains("  id=sym:crates/topos-cli"));
    }
}

