use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCheckpoint {
    pub head_sha: String,
    pub stash_sha: Option<String>,
    pub initial_untracked: HashSet<String>,
}

impl GitCheckpoint {
    pub fn display_sha(&self) -> &str {
        self.stash_sha.as_deref().unwrap_or(&self.head_sha)
    }
}

pub fn create_checkpoint(repo: &Path) -> Result<GitCheckpoint> {
    let head_sha = git_stdout(repo, &["rev-parse", "HEAD"])
        .context("failed to resolve HEAD for git checkpoint")?;

    let stash_out = git_stdout(repo, &["stash", "create"]).unwrap_or_default();
    let stash_sha = if stash_out.trim().is_empty() {
        None
    } else {
        Some(stash_out.trim().to_string())
    };

    let untracked = list_untracked(repo)?;

    Ok(GitCheckpoint {
        head_sha: head_sha.trim().to_string(),
        stash_sha,
        initial_untracked: untracked,
    })
}

pub fn revert_checkpoint(repo: &Path, cp: &GitCheckpoint) -> Result<String> {
    let status = Command::new("git")
        .current_dir(repo)
        .args(["reset", "--hard", &cp.head_sha])
        .status()
        .context("failed to run git reset --hard")?;
    if !status.success() {
        anyhow::bail!("git reset --hard {} failed", cp.head_sha);
    }

    if let Some(stash_sha) = &cp.stash_sha {
        let apply_idx = Command::new("git")
            .current_dir(repo)
            .args(["stash", "apply", "--index", stash_sha])
            .status()
            .context("failed to run git stash apply --index")?;
        if !apply_idx.success() {
            let apply_plain = Command::new("git")
                .current_dir(repo)
                .args(["stash", "apply", stash_sha])
                .status()
                .context("failed to run git stash apply")?;
            if !apply_plain.success() {
                anyhow::bail!("git stash apply {stash_sha} failed");
            }
        }
    }

    let current_untracked = list_untracked(repo)?;
    for rel in current_untracked {
        if !cp.initial_untracked.contains(&rel) {
            let full = repo.join(&rel);
            if full.is_file() {
                let _ = std::fs::remove_file(&full);
            } else if full.is_dir() {
                let _ = std::fs::remove_dir_all(&full);
            }
        }
    }

    Ok(cp.display_sha().to_string())
}

pub fn can_revert_checkpoint(repo: &Path, cp: &GitCheckpoint) -> bool {
    let Ok(head) = git_stdout(repo, &["rev-parse", "HEAD"]) else {
        return false;
    };
    if head.trim() != cp.head_sha {
        return false;
    }
    if let Some(stash_sha) = &cp.stash_sha {
        let ok = Command::new("git")
            .current_dir(repo)
            .args(["cat-file", "-e", &format!("{stash_sha}^{{commit}}")])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return false;
        }
    }
    true
}

fn git_stdout(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .with_context(|| format!("failed to execute git {}", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("git {} failed: {}", args.join(" "), stderr.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn list_untracked(repo: &Path) -> Result<HashSet<String>> {
    let out = git_stdout(repo, &["ls-files", "--others", "--exclude-standard"])?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}
