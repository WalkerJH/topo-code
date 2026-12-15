use anyhow::Result;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use topos_protocol::{EdgeChange, EdgeKind, EditOp, NodeDelta, NodeRole, SystemDelta, Visibility};

pub struct PostEditHookResult {
    pub delta: SystemDelta,
    pub boundary_warnings: Vec<String>,
}

/// Runs the post-edit structural check and extracts compact Boundary warnings *only* when a
/// changed `Boundary` node has unchanged `Context` callers.
///
/// When the repository index is warm, known touched paths are synchronized individually and
/// enrichment uses the cached index without a repository-wide scan or lookup rebuild. New or
/// untracked files cannot have unchanged callers, so adding them skips index work entirely.
pub fn run_post_edit_hook(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
) -> Result<PostEditHookResult> {
    run_post_edit_hook_with_paths(repo, index_cache, &[])
}

/// Same as [`run_post_edit_hook`], with the repo-relative paths mutated by the tool call.
pub fn run_post_edit_hook_with_paths(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    touched_paths: &[String],
) -> Result<PostEditHookResult> {
    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    let mut delta = cache.compute_delta_unriched_cached(repo, "HEAD", None)?;
    if topos_core::delta_needs_enrichment(&delta) {
        let warm = cache.is_warm(repo) || cache.hydrate_from_disk(repo);
        if warm {
            if !touched_paths.is_empty() {
                cache.sync_paths(repo, touched_paths)?;
            }
            let index = cache
                .get_cached_index(repo)
                .ok_or_else(|| anyhow::anyhow!("warm index cache missing for repository"))?;
            index.enrich_cached_delta(&mut delta);
        } else {
            // First touch before the background index exists: build it once so boundary
            // warnings and future edits have unchanged-caller context.
            let index = cache.get_or_refresh(repo)?;
            index.enrich_cached_delta(&mut delta);
        }
    }
    drop(cache);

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
                && n.before_span.is_some()
                && n.ops.iter().any(|op| {
                    matches!(
                        op,
                        EditOp::Deleted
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
                "Boundary node `{}` ({}) changed with {} unchanged caller{} (`find_references` can inspect them if needed).",
                node.qualified_name, file_path, n, plural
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
