use super::path::{
    is_outside_repo, reject_agent_hidden, reject_dirty_buffer, repo_relative_path, resolve_path,
};
use crate::editor::DirtyBuffers;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub(super) async fn tool_edit(
    repo: &Path,
    dirty_buffers: Option<&Mutex<DirtyBuffers>>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;
    let old_string = args
        .get("old_string")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: old_string"))?;
    let new_string = args
        .get("new_string")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: new_string"))?;
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if old_string == new_string {
        anyhow::bail!("old_string and new_string must differ");
    }

    let path = resolve_path(repo, raw)?;
    reject_agent_hidden(repo, &path)?;
    reject_dirty_buffer(repo, &path, raw, dirty_buffers)?;
    let mut updated = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;

    let matches = updated.matches(old_string).count();
    if matches == 0 {
        anyhow::bail!("old_string not found in {raw} (no changes written)");
    }
    if matches > 1 && !replace_all {
        anyhow::bail!(
            "old_string matched {matches} times in {raw}; provide more context or pass `{{\"replace_all\":true}}` (no changes written)"
        );
    }
    let total_replacements = if replace_all {
        updated = updated.replace(old_string, new_string);
        matches
    } else {
        updated = updated.replacen(old_string, new_string, 1);
        1
    };

    tokio::fs::write(&path, updated)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    let mut result = format!(
        "Edited {raw} ({total_replacements} replacement{}).",
        if total_replacements == 1 { "" } else { "s" }
    );
    let outside_repo = is_outside_repo(repo, &path);
    if outside_repo {
        result.insert_str(0, &format!("Warning: writing outside repository: {raw}\n"));
    }
    let touched = if outside_repo {
        Vec::new()
    } else {
        vec![repo_relative_path(repo, &path)]
    };
    Ok((result, touched))
}

pub(super) async fn tool_write(
    repo: &Path,
    dirty_buffers: Option<&Mutex<DirtyBuffers>>,
    args: &Value,
) -> Result<(String, Vec<String>)> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;
    let content = args
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: content"))?;

    let path = resolve_path(repo, raw)?;
    reject_agent_hidden(repo, &path)?;
    reject_dirty_buffer(repo, &path, raw, dirty_buffers)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, content)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    let mut result = format!("Wrote {} bytes to {raw}.", content.len());
    let outside_repo = is_outside_repo(repo, &path);
    if outside_repo {
        result.insert_str(0, &format!("Warning: writing outside repository: {raw}\n"));
    }
    let touched = if outside_repo {
        Vec::new()
    } else {
        vec![repo_relative_path(repo, &path)]
    };
    Ok((result, touched))
}
