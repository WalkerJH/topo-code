use anyhow::{Result, bail};
use change_model::{EdgeChange, EdgeKind, Resolution, SourceSpan, SymbolDelta, SystemDelta};
pub use code_analysis::read_span_snippet;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeighborEntry {
    pub direction: String, // "caller" | "callee"
    pub edge_kind: EdgeKind,
    pub edge_change: EdgeChange,
    pub resolution: Resolution,
    pub handle: String,
    pub id: String,
    pub qualified_name: String,
    pub file: String,
    pub span: Option<SourceSpan>,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeighborhoodResponse {
    pub target_handle: String,
    pub target_id: String,
    pub neighbors: Vec<NeighborEntry>,
    /// Lazily materialized target symbol projection (populated by drill-down endpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SymbolDelta>,
}

pub fn find_symbol<'a>(delta: &'a SystemDelta, target: &str) -> Option<&'a SymbolDelta> {
    delta
        .symbols
        .iter()
        .find(|s| s.handle == target || s.id == target || s.qualified_name == target)
}

pub fn get_neighborhood(
    delta: &SystemDelta,
    repo: &Path,
    target: &str,
    direction: &str,
) -> Result<NeighborhoodResponse> {
    let Some(symbol) = find_symbol(delta, target) else {
        bail!("symbol '{target}' not found in delta");
    };

    let by_id: HashMap<&str, &SymbolDelta> =
        delta.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut neighbors = Vec::new();

    let include_callers = matches!(direction, "callers" | "both");
    let include_callees = matches!(direction, "callees" | "both");
    let mut file_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut snippet_for_span = |s: &SourceSpan| -> Option<String> {
        let text = file_cache
            .entry(s.file.clone())
            .or_insert_with(|| std::fs::read_to_string(repo.join(&s.file)).ok())
            .as_deref()?;
        let lines: Vec<&str> = text.lines().collect();
        let start = s.start_line.saturating_sub(1).min(lines.len());
        let end = s.end_line.min(lines.len()).min(start + 12);
        if start >= end {
            return None;
        }
        Some(lines[start..end].join("\n"))
    };

    for edge in &delta.edges {
        if include_callers && edge.to == symbol.id {
            if let Some(other) = by_id.get(edge.from.as_str()) {
                let span = other
                    .after_span
                    .clone()
                    .or_else(|| other.before_span.clone());
                let snippet = span.as_ref().and_then(&mut snippet_for_span);
                neighbors.push(NeighborEntry {
                    direction: "caller".to_string(),
                    edge_kind: edge.kind,
                    edge_change: edge.change,
                    resolution: edge.resolution,
                    handle: other.handle.clone(),
                    id: other.id.clone(),
                    qualified_name: other.qualified_name.clone(),
                    file: span.as_ref().map(|s| s.file.clone()).unwrap_or_default(),
                    span,
                    snippet,
                });
            }
        }
        if include_callees && edge.from == symbol.id {
            if let Some(other) = by_id.get(edge.to.as_str()) {
                let span = other
                    .after_span
                    .clone()
                    .or_else(|| other.before_span.clone());
                let snippet = span.as_ref().and_then(&mut snippet_for_span);
                neighbors.push(NeighborEntry {
                    direction: "callee".to_string(),
                    edge_kind: edge.kind,
                    edge_change: edge.change,
                    resolution: edge.resolution,
                    handle: other.handle.clone(),
                    id: other.id.clone(),
                    qualified_name: other.qualified_name.clone(),
                    file: span.as_ref().map(|s| s.file.clone()).unwrap_or_default(),
                    span,
                    snippet,
                });
            }
        }
    }

    Ok(NeighborhoodResponse {
        target_handle: symbol.handle.clone(),
        target_id: symbol.id.clone(),
        neighbors,
        target: Some(symbol.clone()),
    })
}
