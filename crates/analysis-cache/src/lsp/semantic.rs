//! Lightweight mapping between LSP position results and Topo Code nodes.
//!
//! LSP is used as an on-demand query source. Semantic results are returned as a
//! per-node detail payload and never mutate the structural `SystemDelta`.

use super::manager::{LspManager, LspPositionResult, LspServerState};
use super::protocol::{LspDiagnostic, LspLocation, lsp_position_to_byte};
use change_model::{Diagnostic, DiagnosticSeverity, Fidelity};
use code_analysis::index::{IndexedFile, RepoIndex};
use code_analysis::lang::ExtractedSymbol;
use code_analysis::search::{SearchDiagnostic, SearchReport};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeSemanticDetail {
    pub node_id: String,
    pub file: String,
    pub state: LspServerState,
    pub fidelity: Fidelity,
    pub definitions: Vec<SemanticLocation>,
    pub references: Vec<SemanticLocation>,
    pub hover: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub note: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSymbolSite {
    pub file: String,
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

/// Resolves a node id to the declaration-name position of its symbol in the working index.
pub fn node_symbol_position(
    repo: &Path,
    index: &RepoIndex,
    node_id: &str,
) -> Option<NodeSymbolSite> {
    let (file, symbol) = index.symbol_by_canonical_id(node_id)?;
    let source = std::fs::read_to_string(repo.join(&file.path)).ok()?;
    let byte = symbol.name_span.start_byte.min(source.len());
    let (line, column) = source_line_and_char(&source, byte, false);
    Some(NodeSymbolSite {
        file: file.path.clone(),
        line: line as usize + 1,
        column: column as usize,
    })
}

pub fn diagnostics_to_model(diagnostics: &[LspDiagnostic]) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = diagnostics
        .iter()
        .map(|diag| {
            let start_line = diag.range.start_line as usize + 1;
            let end_line = diag.range.end_line as usize + 1;
            Diagnostic {
                file: diag.file.clone(),
                start_line,
                start_column: diag.range.start_character as usize,
                end_line,
                end_column: diag.range.end_character as usize,
                severity: match diag.severity {
                    2 => DiagnosticSeverity::Warning,
                    3 => DiagnosticSeverity::Information,
                    4 => DiagnosticSeverity::Hint,
                    _ => DiagnosticSeverity::Error,
                },
                message: diag.message.clone(),
                source: diag.source.clone(),
                code: diag.code.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.start_column.cmp(&b.start_column))
            .then_with(|| a.message.cmp(&b.message))
    });
    out.dedup_by(|a, b| a == b);
    out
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
        .filter_map(|file| std::fs::read_to_string(repo.join(file)).ok().map(|text| (file, text)))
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

pub fn node_semantic_detail_from_result(
    repo: &Path,
    index: &RepoIndex,
    node_id: &str,
    file: &str,
    file_hash: Option<String>,
    result: LspPositionResult,
    utf8: bool,
    diagnostics: &[LspDiagnostic],
) -> NodeSemanticDetail {
    let definitions = map_locations(repo, index, &result.definitions, utf8);
    let references = map_locations(repo, index, &result.references, utf8);
    let ready = matches!(result.state, LspServerState::Ready | LspServerState::Idle);
    let note = if ready {
        None
    } else {
        match result.state {
            LspServerState::Stopped => {
                Some("Language server is not available; showing syntax-only details".to_string())
            }
            LspServerState::Starting | LspServerState::Indexing => {
                Some("Language server is starting; showing syntax-only details".to_string())
            }
            LspServerState::Error => None,
            LspServerState::Ready | LspServerState::Idle => None,
        }
    };
    NodeSemanticDetail {
        node_id: node_id.to_string(),
        file: file.to_string(),
        state: result.state,
        fidelity: if ready {
            Fidelity::Semantic
        } else {
            Fidelity::Syntax
        },
        definitions,
        references,
        hover: result.hover,
        diagnostics: diagnostics_to_model(diagnostics),
        note,
        error: result.error,
        file_hash,
    }
}

/// Builds a fallback detail payload when the node's symbol is not present in the working index
/// (for example, the symbol was deleted).
pub fn unavailable_node_semantic_detail(
    manager: &LspManager,
    repo: &Path,
    node_id: &str,
    file: &str,
    file_hash: Option<String>,
    note: &str,
) -> NodeSemanticDetail {
    let (state, error) = manager.repo_readiness(repo);
    NodeSemanticDetail {
        node_id: node_id.to_string(),
        file: file.to_string(),
        state,
        fidelity: Fidelity::Syntax,
        definitions: Vec::new(),
        references: Vec::new(),
        hover: None,
        diagnostics: diagnostics_to_model(&manager.diagnostics_for_file(repo, file)),
        note: Some(note.to_string()),
        error,
        file_hash,
    }
}

impl LspManager {
    /// Stamps already-published error diagnostics onto matching search hits (no LSP RPCs).
    pub fn annotate_search_diagnostics(&self, repo: &Path, report: &mut SearchReport) {
        if report.hits.is_empty() {
            return;
        }
        let mut by_path: HashMap<String, Vec<(usize, usize, SearchDiagnostic)>> = HashMap::new();
        for hit in &report.hits {
            let path = &hit.hit.path;
            if by_path.contains_key(path) {
                continue;
            }
            let entries = self
                .error_diagnostics_for_file(repo, path)
                .into_iter()
                .map(|diag| {
                    let start_line = diag.range.start_line as usize + 1;
                    let end_line = (diag.range.end_line as usize + 1).max(start_line);
                    (
                        start_line,
                        end_line,
                        SearchDiagnostic {
                            severity: diag.severity,
                            message: diag.message,
                        },
                    )
                })
                .collect();
            by_path.insert(path.clone(), entries);
        }
        for annotated in &mut report.hits {
            let Some(entries) = by_path.get(&annotated.hit.path) else {
                continue;
            };
            for (start, end, diag) in entries {
                if *start <= annotated.hit.line
                    && annotated.hit.line <= *end
                    && !annotated.diagnostics.iter().any(|existing| {
                        existing.message == diag.message && existing.severity == diag.severity
                    })
                {
                    annotated.diagnostics.push(diag.clone());
                }
            }
        }
    }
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
