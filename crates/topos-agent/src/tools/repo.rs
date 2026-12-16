use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub(super) fn tool_find_references(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let symbol = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: symbol"))?;
    let file_filter = args.get("path").and_then(|v| v.as_str());
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("callers");
    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    cache.reconcile_for_snapshot_read(repo)?;
    let index = cache
        .get_cached_index(repo)
        .ok_or_else(|| anyhow::anyhow!("working snapshot index is not ready"))?;
    let mut out = index.symbol_neighborhood_with_file(symbol, direction, file_filter)?;
    out.push_str("\n(Import-scoped across all indexed source & test files in the repository.)");
    Ok(out)
}

pub(super) fn tool_review_changes(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    if args.get("base").is_some_and(|v| !v.is_null())
        || args.get("head").is_some_and(|v| !v.is_null())
    {
        anyhow::bail!(
            "`review_changes` compares the indexed working snapshot to current HEAD; `base`/`head` range arguments are not supported"
        );
    }
    let node_target = args
        .get("node")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    cache.reconcile_for_snapshot_read(repo)?;
    let delta = cache.compute_snapshot_delta(repo, "HEAD", None)?;

    if let Some(target) = node_target {
        let mut node = change_analysis::find_node(&delta, target)
            .ok_or_else(|| anyhow::anyhow!("node '{target}' not found in delta"))?
            .clone();
        cache.materialize_node_projection(repo, &mut node)?;
        return Ok(crate::manifest::format_node_diff(&node, None));
    }

    Ok(crate::manifest::render_manifest(&delta))
}

pub(super) fn tool_repo_outline(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let max_syms = args
        .get("max_symbols_per_file")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let max_lines = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let package = args.get("package").and_then(|v| v.as_str());

    let mut cache = index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    cache.reconcile_for_snapshot_read(repo)?;
    let index = cache
        .get_cached_index(repo)
        .ok_or_else(|| anyhow::anyhow!("working snapshot index is not ready"))?;
    Ok(index.repo_outline_with_options(max_syms, max_lines, package))
}
