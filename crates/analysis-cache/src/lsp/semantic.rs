//! Lightweight mapping between LSP position results and Topo Code nodes.
//!
//! LSP is used as an on-demand query source. Semantic results are returned as a
//! per-position payload and never mutate the structural `SystemDelta`.

use super::manager::{LspPositionResult, LspServerState};
use super::protocol::{LspLocation, lsp_position_to_byte};
use code_analysis::index::{IndexedFile, RepoIndex};
use code_analysis::lang::ExtractedSymbol;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticRange {
    pub start_line: usize,
    pub start_character: usize,
    pub end_line: usize,
    pub end_character: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticLocation {
    pub file: String,
    pub range: SemanticRange,
    pub symbol: String,
    pub display_name: Option<String>,
    pub canonical_id: Option<String>,
    pub line: usize,
    pub column: usize,
}

pub(crate) fn byte_to_lsp_position(source: &str, byte: usize, utf8: bool) -> (u32, u32) {
    source_line_and_char(source, byte, utf8)
}

fn source_line_and_char(source: &str, byte: usize, utf8: bool) -> (u32, u32) {
    let mut clamped = byte.min(source.len());
    while clamped > 0 && !source.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let before = &source[..clamped];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let line_slice = &source[line_start..clamped];
    let character = if utf8 {
        line_slice.len() as u32
    } else {
        line_slice.chars().map(|c| c.len_utf16() as u32).sum()
    };
    (line, character)
}

fn symbol_at_location<'a>(
    file: &'a IndexedFile,
    source: &str,
    location: &LspLocation,
    utf8: bool,
) -> Option<&'a ExtractedSymbol> {
    let byte = lsp_position_to_byte(
        source,
        location.range.start_line,
        location.range.start_character,
        utf8,
    );
    let line = location.range.start_line as usize + 1;
    let mut candidates: Vec<&ExtractedSymbol> = file
        .symbols
        .iter()
        .filter(|sym| {
            sym.span.start_byte <= byte && byte < sym.span.end_byte.max(sym.span.start_byte + 1)
        })
        .collect();
    candidates.sort_by_key(|sym| sym.span.end_byte.saturating_sub(sym.span.start_byte));
    candidates.first().copied().or_else(|| {
        file.symbols
            .iter()
            .filter(|sym| sym.span.start_line <= line && line <= sym.span.end_line)
            .min_by_key(|sym| sym.span.end_line.saturating_sub(sym.span.start_line))
    })
}

fn map_locations(
    repo: &Path,
    index: &RepoIndex,
    locations: &[LspLocation],
    utf8: bool,
) -> Vec<SemanticLocation> {
    if locations.is_empty() {
        return Vec::new();
    }
    let files: HashMap<&str, &IndexedFile> = index
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let unique_files: HashSet<&str> = locations.iter().map(|loc| loc.file.as_str()).collect();
    let sources: HashMap<&str, String> = unique_files
        .into_iter()
        .filter_map(|file| {
            std::fs::read_to_string(repo.join(file))
                .ok()
                .map(|text| (file, text))
        })
        .collect();

    locations
        .iter()
        .map(|loc| {
            let symbol = files
                .get(loc.file.as_str())
                .zip(sources.get(loc.file.as_str()))
                .and_then(|(file, source)| symbol_at_location(file, source, loc, utf8));
            SemanticLocation {
                file: loc.file.clone(),
                range: SemanticRange {
                    start_line: loc.range.start_line as usize,
                    start_character: loc.range.start_character as usize,
                    end_line: loc.range.end_line as usize,
                    end_character: loc.range.end_character as usize,
                },
                symbol: symbol
                    .map(|sym| sym.qualified_name.clone())
                    .unwrap_or_default(),
                display_name: symbol.map(|sym| sym.name.clone()),
                canonical_id: symbol.map(|sym| sym.canonical_id()),
                line: loc.range.start_line as usize + 1,
                column: loc.range.start_character as usize,
            }
        })
        .collect()
}

pub fn map_position_result_with_index(
    repo: &Path,
    file: &str,
    line: usize,
    column: usize,
    mut result: LspPositionResult,
    utf8: bool,
    index: &RepoIndex,
) -> serde_json::Value {
    let definitions = map_locations(repo, index, &std::mem::take(&mut result.definitions), utf8);
    let references = map_locations(repo, index, &std::mem::take(&mut result.references), utf8);
    let ready = matches!(result.state, LspServerState::Ready | LspServerState::Idle);
    json!({
        "file": file,
        "line": line,
        "column": column,
        "state": result.state,
        "fidelity": if ready { "semantic" } else { "syntax" },
        "definitions": definitions,
        "references": references,
        "hover": result.hover,
        "stale_files": [],
        "error": result.error,
    })
}
