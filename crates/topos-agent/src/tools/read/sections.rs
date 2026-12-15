use anyhow::Result;
use serde_json::Value;
use std::fmt::Write;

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
        let _ = writeln!(out, "// {label} (0): none");
        return out;
    }
    let max_shown = 5;
    let shown: Vec<&str> = entries
        .iter()
        .take(max_shown)
        .map(|e| e.display.as_str())
        .collect();
    let mut line = format!("// {label} ({}): {}", entries.len(), shown.join(", "));
    if entries.len() > max_shown {
        line.push_str(&format!(", +{} more", entries.len() - max_shown));
    }
    let _ = writeln!(out, "{line}");
    out
}

pub(super) fn format_reference_summary(
    neighborhood: Option<&NeighborhoodData>,
    selection: &SectionSelection,
) -> Option<String> {
    let n = neighborhood?;
    let callers_count = n.callers.len();
    let callees_count = n.callees.len();
    let type_refs_count = n
        .callers
        .iter()
        .chain(n.callees.iter())
        .filter(|e| e.edge_kind == "refs_type")
        .count();

    let mut unexpanded_hints: Vec<&str> = Vec::new();
    if !selection.callers && callers_count > 0 {
        unexpanded_hints.push("\"callers\"");
    }
    if !selection.callees && callees_count > 0 {
        unexpanded_hints.push("\"callees\"");
    }
    if !selection.type_refs && type_refs_count > 0 {
        unexpanded_hints.push("\"type_refs\"");
    }

    if selection.callers && selection.callees && (selection.type_refs || type_refs_count == 0) {
        return None;
    }

    let caller_word = if callers_count == 1 { "caller" } else { "callers" };
    let callee_word = if callees_count == 1 { "callee" } else { "callees" };
    let mut parts = vec![
        format!("{callers_count} {caller_word}"),
        format!("{callees_count} {callee_word}"),
    ];
    if type_refs_count > 0 {
        let tr_word = if type_refs_count == 1 { "type_ref" } else { "type_refs" };
        parts.push(format!("{type_refs_count} {tr_word}"));
    }

    if unexpanded_hints.is_empty() {
        Some(format!("// References: {}\n", parts.join(", ")))
    } else {
        Some(format!(
            "// References: {} — pass include=[{}] to inspect.\n",
            parts.join(", "),
            unexpanded_hints.join(",")
        ))
    }
}
