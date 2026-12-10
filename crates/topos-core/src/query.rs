use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use topos_protocol::{EdgeChange, EdgeKind, NodeDelta, Resolution, SourceSpan, SystemDelta};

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
}

pub fn find_node<'a>(delta: &'a SystemDelta, target: &str) -> Option<&'a NodeDelta> {
    delta
        .nodes
        .iter()
        .find(|n| n.handle == target || n.id == target || n.qualified_name == target)
}

pub fn get_neighborhood(
    delta: &SystemDelta,
    repo: &Path,
    target: &str,
    direction: &str,
) -> Result<NeighborhoodResponse> {
    let Some(node) = find_node(delta, target) else {
        bail!("node '{target}' not found in delta");
    };

    let by_id: HashMap<&str, &NodeDelta> = delta.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut neighbors = Vec::new();

    let include_callers = matches!(direction, "callers" | "both");
    let include_callees = matches!(direction, "callees" | "both");

    for edge in &delta.edges {
        if include_callers && edge.to == node.id {
            if let Some(other) = by_id.get(edge.from.as_str()) {
                let span = other.after_span.clone().or_else(|| other.before_span.clone());
                let snippet = span.as_ref().and_then(|s| read_span_snippet(repo, s));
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
        if include_callees && edge.from == node.id {
            if let Some(other) = by_id.get(edge.to.as_str()) {
                let span = other.after_span.clone().or_else(|| other.before_span.clone());
                let snippet = span.as_ref().and_then(|s| read_span_snippet(repo, s));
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
        target_handle: node.handle.clone(),
        target_id: node.id.clone(),
        neighbors,
    })
}

pub fn read_span_snippet(repo: &Path, span: &SourceSpan) -> Option<String> {
    let text = std::fs::read_to_string(repo.join(&span.file)).ok()?;
    let start = span.start_byte.min(text.len());
    let end = span.end_byte.min(text.len());
    if start <= end {
        Some(text[start..end].to_string())
    } else {
        None
    }
}

/// Lists available git refs (HEAD + local branches) for a repository.
pub fn list_branches(repo: &Path) -> Result<Vec<String>> {
    let mut refs = vec!["HEAD".to_string()];
    let out = Command::new("git")
        .current_dir(repo)
        .args(["branch", "--format=%(refname:short)"])
        .output()?;
    if out.status.success() {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !refs.iter().any(|r| r == trimmed) {
                refs.push(trimmed.to_string());
            }
        }
    }
    Ok(refs)
}
