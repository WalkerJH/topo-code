use super::path::{is_outside_repo, reject_agent_hidden, repo_relative_path, resolve_path};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

pub(super) async fn tool_edit(repo: &Path, args: &Value) -> Result<(String, Vec<String>)> {
    let raw = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: path"))?;

    let mut hunks: Vec<(&str, &str, bool)> = Vec::new();
    if let Some(edits_arr) = args.get("edits").and_then(|v| v.as_array()) {
        if edits_arr.is_empty() {
            anyhow::bail!("`edits` array must not be empty");
        }
        for (idx, item) in edits_arr.iter().enumerate() {
            let old_s = item
                .get("old_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("edits[{idx}] missing required field: old_string")
                })?;
            let new_s = item
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("edits[{idx}] missing required field: new_string")
                })?;
            let rep_all = item
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if old_s == new_s {
                anyhow::bail!("edits[{idx}]: old_string and new_string must differ");
            }
            hunks.push((old_s, new_s, rep_all));
        }
    } else {
        let old_string = args
            .get("old_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow::anyhow!("missing required parameter: old_string (or provide `edits`)")
            })?;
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
        hunks.push((old_string, new_string, replace_all));
    }

    let path = resolve_path(repo, raw)?;
    reject_agent_hidden(repo, &path)?;
    let mut updated = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read {}", path.display()))?;

    let multi = hunks.len() > 1;
    let mut total_replacements = 0usize;
    for (idx, (old_string, new_string, replace_all)) in hunks.iter().enumerate() {
        let matches = updated.matches(old_string).count();
        let prefix = if multi {
            format!("edits[{idx}]: ")
        } else {
            String::new()
        };
        if matches == 0 {
            anyhow::bail!("{prefix}old_string not found in {raw} (no changes written)");
        }
        if matches > 1 && !*replace_all {
            anyhow::bail!(
                "{prefix}old_string matched {matches} times in {raw}; provide more context or set replace_all=true (no changes written)"
            );
        }
        if *replace_all {
            updated = updated.replace(old_string, new_string);
            total_replacements += matches;
        } else {
            updated = updated.replacen(old_string, new_string, 1);
            total_replacements += 1;
        }
    }

    tokio::fs::write(&path, updated)
        .await
        .with_context(|| format!("failed to write {}", path.display()))?;

    let mut result = if multi {
        format!(
            "Edited {raw} ({} edits, {total_replacements} replacement{}).",
            hunks.len(),
            if total_replacements == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "Edited {raw} ({total_replacements} replacement{}).",
            if total_replacements == 1 { "" } else { "s" }
        )
    };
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

pub(super) async fn tool_write(repo: &Path, args: &Value) -> Result<(String, Vec<String>)> {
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
