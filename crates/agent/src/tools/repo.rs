use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) async fn tool_review_changes(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    lsp: Option<&Arc<analysis_cache::lsp::LspManager>>,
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
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (mut delta, request) = {
        let mut cache = index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        cache.reconcile_for_snapshot_read(repo)?;
        let delta = cache.compute_snapshot_delta(repo, "HEAD", None)?;
        let request = if lsp.is_some() {
            cache
                .get_cached_index(repo)
                .map(|index| analysis_cache::lsp::build_semantic_request(repo, index, &delta))
        } else {
            None
        };
        (delta, request)
    };

    let mut lsp_note = None;
    if let (Some(manager), Some(request)) = (lsp, request) {
        let outcome = manager
            .semantic_enrichment(repo, &request, Duration::from_millis(250))
            .await;
        lsp_note = outcome.note.clone();
        outcome.apply_to_delta(&mut delta);
    }

    if let Some(target) = node_target {
        let mut node = change_analysis::find_node(&delta, &target)
            .ok_or_else(|| anyhow::anyhow!("node '{target}' not found in delta"))?
            .clone();
        {
            let mut cache = index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            cache.materialize_node_projection(repo, &mut node)?;
        }
        let mut out = crate::manifest::format_node_diff(&node, None);
        if let Some(note) = lsp_note {
            out.push_str(&format!("\n\n[note: {note}]"));
        }
        return Ok(out);
    }

    let mut out = crate::manifest::render_manifest(&delta);
    if let Some(note) = lsp_note {
        out.push_str(&format!("\n\n[note: {note}]"));
    }
    Ok(out)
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
