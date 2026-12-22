use anyhow::Result;
use std::path::{Component, Path, PathBuf};
use code_analysis::FileClassifier;

/// Resolve a path string against the repository root. Relative paths
/// are anchored to the repo; absolute paths are used as-is. No boundary
/// check is applied - callers that mutate should check `is_outside_repo`
/// if they want to surface a warning.
pub(super) fn resolve_path(repo: &Path, raw: &str) -> Result<PathBuf> {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        repo_canon.join(raw)
    };
    Ok(lexical_normalize(&candidate))
}

pub(super) fn is_outside_repo(repo: &Path, path: &Path) -> bool {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    !path.starts_with(&repo_canon)
}

/// Reject paths that resolve outside the repository. Search tools root a recursive
/// walk at `path`, so allowing an outside absolute path would scan host files and
/// bypass `.gitignore`/`.topoagentignore` classification.
pub(super) fn reject_outside_repo(repo: &Path, path: &Path) -> Result<()> {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let path_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !path_canon.starts_with(&repo_canon) {
        anyhow::bail!(
            "path is outside the repository and cannot be searched: {}",
            path.display()
        );
    }
    Ok(())
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

pub(super) fn repo_relative_path(repo: &Path, path: &Path) -> String {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let file_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    file_canon
        .strip_prefix(&repo_canon)
        .or_else(|_| path.strip_prefix(&repo_canon))
        .or_else(|_| file_canon.strip_prefix(repo))
        .or_else(|_| path.strip_prefix(repo))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn reject_dirty_buffer(
    repo: &Path,
    path: &Path,
    raw: &str,
    dirty_buffers: Option<&std::sync::Mutex<crate::editor::DirtyBuffers>>,
) -> Result<()> {
    let Some(buffers) = dirty_buffers else {
        return Ok(());
    };
    let rel = repo_relative_path(repo, path);
    let rel = if rel.is_empty() { raw.to_string() } else { rel };
    let is_dirty = buffers
        .lock()
        .map(|guard| guard.is_dirty(repo, &rel))
        .unwrap_or(false);
    if is_dirty {
        anyhow::bail!(
            "file `{rel}` has unsaved changes in the Code editor; save or discard the editor buffer before the agent can modify it (no changes written)"
        );
    }
    Ok(())
}

pub(super) fn reject_agent_hidden(repo: &Path, path: &Path) -> Result<()> {
    let repo_canon = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    if let Ok(rel) = path.strip_prefix(&repo_canon) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        if !rel.is_empty() {
            let classifier = FileClassifier::new(repo);
            if classifier.is_agent_hidden(&rel) {
                anyhow::bail!(
                    "path is hidden by `.topoagentignore` and cannot be accessed by agent tools: {rel}"
                );
            }
        }
    }
    Ok(())
}
