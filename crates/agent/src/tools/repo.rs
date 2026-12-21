use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub(super) async fn tool_review_changes(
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
    let symbol_target = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let delta = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        cache.reconcile_for_snapshot_read(repo)?;
        cache.compute_snapshot_delta(repo, "HEAD", None)?
    };

    if let Some(target) = symbol_target {
        let mut symbol = change_analysis::find_symbol(&delta, &target)
            .ok_or_else(|| anyhow::anyhow!("symbol '{target}' not found in delta"))?
            .clone();
        {
            let mut cache = index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            cache.materialize_symbol_projection(repo, &mut symbol)?;
        }
        return Ok(crate::manifest::format_symbol_diff(&symbol, None));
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
        .map(|v| (v as usize).clamp(1, 1000));
    let max_lines = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, 2000));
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
