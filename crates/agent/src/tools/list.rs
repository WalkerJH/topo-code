use super::path::{reject_agent_hidden, repo_relative_path, resolve_path};
use super::suggest::{PathMissCaller, path_miss_message};
use anyhow::{Context, Result};
use code_analysis::FileClassifier;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

const LIST_DEFAULT_LIMIT: usize = 200;
const LIST_MAX_LIMIT: usize = 2000;

/// Directory lister with optional `path` (defaults to the repository root),
/// `include_ignored`, and `limit`.
pub(super) async fn tool_list(
    repo: &Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    args: &Value,
) -> Result<String> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolved = resolve_path(repo, raw_path.unwrap_or("."))?;
    reject_agent_hidden(repo, &resolved)?;
    if !resolved.exists() {
        return Ok(path_miss_message(
            repo,
            index_cache,
            raw_path.unwrap_or("."),
            PathMissCaller::List,
        ));
    }
    if !resolved.is_dir() {
        let display = display_path(repo, &resolved);
        anyhow::bail!("`list` only lists directories; `{display}` is a file. Use `read`.");
    }
    list_directory(repo, &resolved, args).await
}

async fn list_directory(repo: &Path, path: &Path, args: &Value) -> Result<String> {
    let display = display_path(repo, path);
    let include_ignored = args
        .get("include_ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| (v as usize).clamp(1, LIST_MAX_LIMIT))
        .unwrap_or(LIST_DEFAULT_LIMIT);

    let classifier = FileClassifier::new(repo);
    let root_rel = repo_relative_path(repo, path);
    let include_gitignored =
        include_ignored || (!root_rel.is_empty() && classifier.is_gitignored_dir(&root_rel));
    let mut entries = Vec::new();
    let mut rd = tokio::fs::read_dir(path)
        .await
        .with_context(|| format!("failed to list directory `{display}`"))?;
    while let Some(entry) = rd.next_entry().await? {
        let name_os = entry.file_name();
        let name_str = name_os.to_string_lossy();
        if name_str == ".git" {
            continue;
        }
        let entry_path = entry.path();
        let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
        let rel = repo_relative_path(repo, &entry_path);
        let hidden = if is_dir {
            classifier.is_agent_hidden_dir(&rel)
        } else {
            classifier.is_agent_hidden(&rel)
        };
        if hidden {
            continue;
        }
        if !include_gitignored {
            let ignored = if is_dir {
                classifier.is_gitignored_dir(&rel)
            } else {
                classifier.is_gitignored(&rel)
            };
            if ignored {
                continue;
            }
        }
        let mut name = name_str.to_string();
        if is_dir {
            name.push('/');
        }
        entries.push(name);
    }
    if entries.is_empty() {
        return Ok(format!("Directory `{display}` is empty."));
    }
    entries.sort();
    let total = entries.len();
    if total > limit {
        entries.truncate(limit);
    }
    let mut out = entries.join("\n");
    if total > limit {
        out.push_str(&format!(
            "\n\n[truncated: showing first {limit} of {total} entries; pass a narrower `path` or increase `limit`]"
        ));
    }
    Ok(out)
}

fn display_path(repo: &Path, path: &Path) -> String {
    let rel = repo_relative_path(repo, path);
    if rel.is_empty() { ".".to_string() } else { rel }
}
