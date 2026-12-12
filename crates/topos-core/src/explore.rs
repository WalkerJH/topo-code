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
    /// Generates a compact, token-efficient structural outline of the repository
    /// grouped by package/crate root, suitable for spawn-time context injection.
    pub fn repo_outline(&self, max_symbols_per_file: Option<usize>) -> String {
        let max_syms = max_symbols_per_file.unwrap_or(10);
        let total_files = self.files.len();
        let total_symbols: usize = self.files.iter().map(|f| f.symbols.len()).sum();

        // Group files by package root (or "root" if not under a discovered package).
        let mut by_pkg: BTreeMap<String, Vec<&IndexedFile>> = BTreeMap::new();
        for file in &self.files {
            let pkg = match_package_root(&file.path, &self.package_roots)
                .map(|(root, _, _)| root.to_string())
                .unwrap_or_else(|| ".".to_string());
            by_pkg.entry(pkg).or_default().push(file);
        }

        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Repo Outline ({total_files} files, {total_symbols} symbols, {} packages)",
            by_pkg.len()
        );

        for (pkg, mut files) in by_pkg {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let _ = writeln!(out, "\n## {pkg}");
            for file in files {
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
        for (idx, line) in snippet.lines().enumerate() {
            let line_no = sym.span.start_line + idx;
            let _ = writeln!(out, "{line_no:>4}: {line}");
        }
        Ok(out)
    }

    /// Returns callers and/or callees for any symbol in the repo index.
    pub fn symbol_neighborhood(&self, target: &str, direction: &str) -> Result<String> {
        let sym = self.resolve_symbol(target)?;
        let target_id = sym.canonical_id();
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

        let mut callers: Vec<(&str, &ExtractedSymbol)> = Vec::new();
        let mut seen_callers: HashSet<String> = HashSet::new();

        if include_callers {
            for file in &self.files {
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
                if !same_file && !imported {
                    continue;
                }

                for call in &file.calls {
                    if call.callee != sym.name {
                        continue;
                    }
                    let Some(caller_id) = &call.enclosing_symbol else {
                        continue;
                    };
                    if caller_id == &target_id {
                        continue;
                    }
                    if let Some(caller_sym) = sym_by_id.get(caller_id) {
                        if seen_callers.insert(caller_id.clone()) {
                            callers.push(("calls", caller_sym));
                        }
                    }
                }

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
                    if let Some(caller_sym) = sym_by_id.get(caller_id) {
                        if seen_callers.insert(caller_id.clone()) {
                            callers.push(("refs_type", caller_sym));
                        }
                    }
                }
            }
        }

        let mut callees: Vec<(&str, &ExtractedSymbol)> = Vec::new();
        let mut seen_callees: HashSet<String> = HashSet::new();

        if include_callees {
            if let Some(target_file) = file_by_path.get(sym.file.as_str()) {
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
                        "- [{edge_kind}] {} {}  {}:{}-{}  id={}",
                        kind_label(s.kind, s.subkind.as_deref()),
                        s.qualified_name,
                        s.file,
                        s.span.start_line,
                        s.span.end_line,
                        s.canonical_id()
                    );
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
                        "- [{edge_kind}] {} {}  {}:{}-{}  id={}",
                        kind_label(s.kind, s.subkind.as_deref()),
                        s.qualified_name,
                        s.file,
                        s.span.start_line,
                        s.span.end_line,
                        s.canonical_id()
                    );
                }
            }
        }

        Ok(out)
    }

    fn resolve_symbol(&self, target: &str) -> Result<&ExtractedSymbol> {
        // 1. Exact canonical ID match.
        for file in &self.files {
            for sym in &file.symbols {
                if sym.canonical_id() == target {
                    return Ok(sym);
                }
            }
        }

        // 2. Qualified name match (unique or disambiguate).
        let q_matches: Vec<&ExtractedSymbol> = self
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter(|s| s.qualified_name == target)
            .collect();
        if q_matches.len() == 1 {
            return Ok(q_matches[0]);
        } else if q_matches.len() > 1 {
            return Err(ambiguous_error(target, &q_matches));
        }

        // 3. Short name match (unique or disambiguate).
        let n_matches: Vec<&ExtractedSymbol> = self
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter(|s| s.name == target)
            .collect();
        if n_matches.len() == 1 {
            return Ok(n_matches[0]);
        } else if n_matches.len() > 1 {
            return Err(ambiguous_error(target, &n_matches));
        }

        bail!("symbol '{target}' not found in repo index (try find_symbol first)")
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
                        byte_offset: 10,
                        enclosing_symbol: Some("sym:crates/app/src/main.rs#run".to_string()),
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
    }
}

