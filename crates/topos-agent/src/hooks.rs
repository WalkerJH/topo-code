use anyhow::Result;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use topos_protocol::{EdgeChange, EdgeKind, EditOp, NodeDelta, NodeRole, SystemDelta, Visibility};

pub struct PostEditHookResult {
    pub delta: SystemDelta,
    pub boundary_warnings: Vec<String>,
}

/// Runs `compute_delta_with_index` after file edits and extracts compact Boundary warnings
/// *only* when a changed `Boundary` node has unchanged `Context` callers.
pub fn run_post_edit_hook(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
) -> Result<PostEditHookResult> {
    let delta = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let index = cache.get_or_refresh(repo)?;
        topos_core::compute_delta_with_index(repo, "HEAD", None, index)?
    };

    let boundary_warnings = extract_boundary_warnings(&delta);
    Ok(PostEditHookResult {
        delta,
        boundary_warnings,
    })
}

pub fn extract_boundary_warnings(delta: &SystemDelta) -> Vec<String> {
    let context_caller_ids: HashSet<&str> = delta
        .nodes
        .iter()
        .filter(|n| n.role == NodeRole::Context)
        .map(|n| n.id.as_str())
        .collect();

    if context_caller_ids.is_empty() {
        return Vec::new();
    }

    let boundary_nodes: Vec<&NodeDelta> = delta
        .nodes
        .iter()
        .filter(|n| {
            n.role == NodeRole::Changed
                && n.visibility == Visibility::Public
                && n.ops.iter().any(|op| {
                    matches!(
                        op,
                        EditOp::Created
                            | EditOp::Deleted
                            | EditOp::SignatureChanged
                            | EditOp::VisibilityChanged
                    )
                })
        })
        .collect();

    let mut warnings = Vec::new();
    for node in boundary_nodes {
        let callers: HashSet<&str> = delta
            .edges
            .iter()
            .filter(|e| {
                e.to == node.id
                    && e.change == EdgeChange::UnchangedImpacted
                    && matches!(e.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
                    && context_caller_ids.contains(e.from.as_str())
            })
            .map(|e| e.from.as_str())
            .collect();

        if !callers.is_empty() {
            let file_path = node
                .after_span
                .as_ref()
                .or(node.before_span.as_ref())
                .map(|s| s.file.as_str())
                .unwrap_or("");
            let n = callers.len();
            let plural = if n == 1 { "" } else { "s" };
            warnings.push(format!(
                "Boundary node `{}` ({}) changed with {} unchanged caller{} — call symbol_neighborhood(symbol=\"{}\", file=\"{}\") to verify.",
                node.qualified_name, file_path, n, plural, node.qualified_name, file_path
            ));
        }
    }

    warnings
}

pub fn format_boundary_warning_block(warnings: &[String]) -> Option<String> {
    if warnings.is_empty() {
        return None;
    }
    let mut out = String::from("\n<boundary_warning>\n");
    for w in warnings {
        out.push_str("- ");
        out.push_str(w);
        out.push('\n');
    }
    out.push_str("</boundary_warning>");
    Some(out)
}
