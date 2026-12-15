use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub(super) fn tool_find_references(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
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

fn validate_git_ref_arg(name: &str, raw: &str) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        anyhow::bail!("`{name}` cannot be empty");
    }
    if value.starts_with('-') || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        anyhow::bail!("invalid `{name}` git ref: `{value}`");
    }
    Ok(value.to_string())
}

pub(super) fn tool_review_changes(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let base = match args.get("base").and_then(|v| v.as_str()) {
        Some(raw) => validate_git_ref_arg("base", raw)?,
        None => "HEAD".to_string(),
    };
    let head = match args.get("head").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => Some(validate_git_ref_arg("head", raw)?),
        _ => None,
    };
    let node_target = args
        .get("node")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let delta = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        cache.reconcile_for_snapshot_read(repo)?;
        cache.compute_snapshot_delta(repo, &base, head.as_deref())?
    };

    if let Some(target) = node_target {
        let node = topos_core::find_node(&delta, target)
            .ok_or_else(|| anyhow::anyhow!("node '{target}' not found in delta"))?;
        return Ok(topos_protocol::manifest::format_node_diff(node, None));
    }

    Ok(delta.to_manifest())
}

pub(super) fn tool_repo_outline(
    repo: &Path,
    index_cache: &Mutex<topos_core::RepoIndexCache>,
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
