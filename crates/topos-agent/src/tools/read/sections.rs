use super::{READ_MAX_BYTES, READ_MAX_SECTION_SYMBOLS};
use anyhow::Result;
use serde_json::Value;
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub(super) enum ReadSection {
    Signature,
    Body,
    Imports,
    Callers,
    Callees,
    TypeRefs,
}

#[derive(Clone, Copy, Default)]
pub(super) struct SectionSelection {
    pub(super) signature: bool,
    pub(super) body: bool,
    pub(super) imports: bool,
    pub(super) callers: bool,
    pub(super) callees: bool,
    pub(super) type_refs: bool,
}

impl SectionSelection {
    pub(super) fn wants_graph(&self) -> bool {
        self.callers || self.callees || self.type_refs
    }

    fn wants_symbol_sections(&self) -> bool {
        self.signature || self.callers || self.callees || self.type_refs
    }

    /// A path read needs the structured renderer when it asks for anything beyond plain file source.
    pub(super) fn wants_structured_path_read(&self) -> bool {
        self.imports || self.wants_symbol_sections() || !self.body
    }
}

/// Sections in canonical output order, independent of `include` array order.
pub(super) fn canonical_read_sections(selection: &SectionSelection) -> Vec<ReadSection> {
    let mut out = Vec::new();
    if selection.body {
        out.push(ReadSection::Body);
    }
    if selection.signature {
        out.push(ReadSection::Signature);
    }
    if selection.imports {
        out.push(ReadSection::Imports);
    }
    if selection.callers {
        out.push(ReadSection::Callers);
    }
    if selection.callees {
        out.push(ReadSection::Callees);
    }
    if selection.type_refs {
        out.push(ReadSection::TypeRefs);
    }
    out
}

pub(super) fn parse_sections(args: &Value) -> Result<SectionSelection> {
    let mut selection = SectionSelection::default();
    let Some(include) = args.get("include") else {
        selection.body = true;
        return Ok(selection);
    };
    let Some(items) = include.as_array() else {
        anyhow::bail!(
            "`include` must be an array of section names: body, signature, imports, callers, callees, type_refs"
        );
    };
    if items.is_empty() {
        anyhow::bail!(
            "`include` must not be empty; omit `include` for body only, or list the desired sections"
        );
    }
    for item in items {
        let Some(name) = item.as_str() else {
            anyhow::bail!(
                "`include` entries must be strings: body, signature, imports, callers, callees, type_refs"
            );
        };
        match name {
            "body" => selection.body = true,
            "signature" => selection.signature = true,
            "imports" => selection.imports = true,
            "callers" => selection.callers = true,
            "callees" => selection.callees = true,
            "type_refs" => selection.type_refs = true,
            other => anyhow::bail!(
                "unknown `include` section `{other}`; valid sections are: body, signature, imports, callers, callees, type_refs"
            ),
        }
    }
    Ok(selection)
}

pub(super) struct FileSectionSymbol {
    sym: topos_core::lang::ExtractedSymbol,
    neighborhood: Option<NeighborhoodData>,
}

pub(super) struct FileSectionData {
    imports: String,
    pub(super) symbols: Vec<FileSectionSymbol>,
    total_symbols: usize,
}

fn symbol_overlaps_window(
    sym: &topos_core::lang::ExtractedSymbol,
    start_line: usize,
    end_line: usize,
) -> bool {
    let sym_start = sym.span.start_line.max(1);
    let sym_end = sym.span.end_line.max(sym_start);
    start_line <= sym_end && end_line >= sym_start
}

pub(super) fn collect_file_section_data(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    selection: &SectionSelection,
) -> Result<FileSectionData> {
    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let index = cache.get_or_refresh(repo)?;
    let file = index.files.iter().find(|f| f.path == rel_path);
    let imports = file
        .map(|f| {
            f.imports
                .iter()
                .map(|i| i.source.trim())
                .filter(|s| !s.is_empty())
                .take(25)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let mut selected: Vec<topos_core::lang::ExtractedSymbol> = file
        .map(|f| {
            f.symbols
                .iter()
                .filter(|s| symbol_overlaps_window(s, start_line, end_line))
                .filter(|s| !(s.kind == topos_protocol::NodeKind::Module && s.body_span.is_none()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    selected.sort_by(|a, b| {
        a.span
            .start_line
            .cmp(&b.span.start_line)
            .then_with(|| a.span.end_line.cmp(&b.span.end_line))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });
    let total_symbols = selected.len();
    selected.truncate(READ_MAX_SECTION_SYMBOLS);

    let mut symbols = Vec::with_capacity(selected.len());
    for sym in selected {
        let neighborhood = if selection.wants_graph() {
            let raw = index
                .symbol_neighborhood_with_file(&sym.canonical_id(), "both", Some(&sym.file))
                .unwrap_or_default();
            Some(parse_neighborhood(&raw))
        } else {
            None
        };
        symbols.push(FileSectionSymbol { sym, neighborhood });
    }

    Ok(FileSectionData {
        imports,
        symbols,
        total_symbols,
    })
}

pub(super) fn render_structured_path_read(
    display_path: &str,
    start_line: usize,
    end_line: usize,
    body_lines: Option<&str>,
    data: &FileSectionData,
    ordered_sections: &[ReadSection],
) -> String {
    let symbol_sections: Vec<ReadSection> = ordered_sections
        .iter()
        .copied()
        .filter(|s| {
            matches!(
                s,
                ReadSection::Signature
                    | ReadSection::Callers
                    | ReadSection::Callees
                    | ReadSection::TypeRefs
            )
        })
        .collect();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// {}:{}-{} (file read; {} indexed symbol{} in scope)",
        display_path,
        start_line.max(1),
        end_line.max(start_line.max(1)),
        data.total_symbols,
        if data.total_symbols == 1 { "" } else { "s" }
    );

    let mut symbols_emitted = false;
    for section in ordered_sections {
        match section {
            ReadSection::Body => {
                let _ = writeln!(out, "// Body:");
                if let Some(body) = body_lines {
                    out.push_str(body);
                    if !body.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            ReadSection::Imports => {
                out.push_str(&format_imports_line(&data.imports));
            }
            ReadSection::Signature
            | ReadSection::Callers
            | ReadSection::Callees
            | ReadSection::TypeRefs => {
                if symbols_emitted {
                    continue;
                }
                symbols_emitted = true;
                render_file_symbol_blocks(
                    &mut out,
                    &data.symbols,
                    data.total_symbols,
                    &symbol_sections,
                );
            }
        }
    }
    out
}

fn render_file_symbol_blocks(
    out: &mut String,
    symbols: &[FileSectionSymbol],
    total_symbols: usize,
    sections: &[ReadSection],
) {
    if symbols.is_empty() {
        let _ = writeln!(out, "// Topos: symbols in scope (0): none");
        return;
    }
    let mut emitted = 0usize;
    let mut truncated_by_bytes = false;
    for entry in symbols {
        let mut block = String::new();
        let start = entry.sym.span.start_line.max(1);
        let end = entry.sym.span.end_line.max(start);
        let _ = writeln!(
            block,
            "// {}:{}-{} ({})  id={}",
            entry.sym.file,
            start,
            end,
            entry.sym.qualified_name,
            entry.sym.canonical_id()
        );
        for section in sections {
            write_symbol_section(
                &mut block,
                &entry.sym,
                entry.neighborhood.as_ref(),
                *section,
            );
        }
        let block = block.trim_end();
        if emitted > 0 && out.len() + block.len() + 1 > READ_MAX_BYTES {
            truncated_by_bytes = true;
            break;
        }
        out.push_str(block);
        out.push('\n');
        emitted += 1;
    }
    let remaining = total_symbols.saturating_sub(emitted);
    if remaining > 0 {
        let reason = if truncated_by_bytes {
            " (64 KB cap)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "// ... ({remaining} more symbol{} in scope{reason}; narrow with `path:start-end` or `read(symbol=...)`)",
            if remaining == 1 { "" } else { "s" }
        );
    }
}

#[derive(Clone)]
pub(super) struct NeighborEntry {
    edge_kind: String,
    display: String,
}

#[derive(Default)]
pub(super) struct NeighborhoodData {
    callers: Vec<NeighborEntry>,
    callees: Vec<NeighborEntry>,
}

pub(super) fn parse_neighborhood(raw: &str) -> NeighborhoodData {
    enum Section {
        None,
        Callers,
        Callees,
    }
    let mut sec = Section::None;
    let mut out = NeighborhoodData::default();
    for line in raw.lines() {
        if line.starts_with("## Callers / Referencers ") {
            sec = Section::Callers;
            continue;
        }
        if line.starts_with("## Callees / Referenced Types ") {
            sec = Section::Callees;
            continue;
        }
        if let Some(item) = line.strip_prefix("- [")
            && let Some((edge, rest)) = item.split_once("] ")
        {
            let display = rest.trim().replace("  ", " @ ");
            let entry = NeighborEntry {
                edge_kind: edge.to_string(),
                display,
            };
            match sec {
                Section::Callers => out.callers.push(entry),
                Section::Callees => out.callees.push(entry),
                Section::None => {}
            }
        }
    }
    out
}

pub(super) fn write_symbol_section(
    out: &mut String,
    sym: &topos_core::lang::ExtractedSymbol,
    neighborhood: Option<&NeighborhoodData>,
    section: ReadSection,
) {
    match section {
        ReadSection::Signature => {
            let sig = sym.signature_text.trim();
            if sig.is_empty() {
                let _ = writeln!(out, "// Signature: (unavailable)");
            } else {
                let mut sig_lines = sig.lines();
                if let Some(first) = sig_lines.next() {
                    let _ = writeln!(out, "// Signature: {first}");
                }
                for line in sig_lines {
                    let _ = writeln!(out, "//   {line}");
                }
            }
        }
        ReadSection::Callers => {
            let callers = neighborhood.map(|n| n.callers.as_slice()).unwrap_or(&[]);
            out.push_str(&format_neighbor_section("Callers", callers));
            if !callers.is_empty() {
                let _ = writeln!(
                    out,
                    "// Tip: use `find_references({{ symbol: \"{}\" }})` for full caller spans.",
                    sym.name
                );
            }
        }
        ReadSection::Callees => {
            let callees = neighborhood.map(|n| n.callees.as_slice()).unwrap_or(&[]);
            out.push_str(&format_neighbor_section("Callees", callees));
        }
        ReadSection::TypeRefs => {
            let mut refs: Vec<NeighborEntry> = Vec::new();
            if let Some(n) = neighborhood {
                refs.extend(
                    n.callers
                        .iter()
                        .filter(|e| e.edge_kind == "refs_type")
                        .cloned(),
                );
                refs.extend(
                    n.callees
                        .iter()
                        .filter(|e| e.edge_kind == "refs_type")
                        .cloned(),
                );
            }
            out.push_str(&format_neighbor_section("Type refs", &refs));
        }
        ReadSection::Body | ReadSection::Imports => {}
    }
}

pub(super) fn format_imports_line(imports: &str) -> String {
    if imports.is_empty() {
        "// Imports: none\n".to_string()
    } else {
        format!("// Imports: {imports}\n")
    }
}

fn format_neighbor_section(label: &str, entries: &[NeighborEntry]) -> String {
    let mut out = String::new();
    if entries.is_empty() {
        let _ = writeln!(out, "// Topos: {label} (0): none");
        return out;
    }
    let max_shown = 5;
    let shown: Vec<&str> = entries
        .iter()
        .take(max_shown)
        .map(|e| e.display.as_str())
        .collect();
    let mut line = format!(
        "// Topos: {label} ({}): {}",
        entries.len(),
        shown.join(", ")
    );
    if entries.len() > max_shown {
        line.push_str(&format!(", +{} more", entries.len() - max_shown));
    }
    let _ = writeln!(out, "{line}");
    out
}
