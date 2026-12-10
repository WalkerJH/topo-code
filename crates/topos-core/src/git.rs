use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone)]
pub struct ChangedFile {
    pub path: String,
    pub before_path: Option<String>,
    pub status: FileStatus,
    pub before_content: Option<String>,
    pub after_content: Option<String>,
}

/// Reads changed files between `base_ref` and `head_ref`.
/// When `head_ref` is `None`, compares `base_ref` against the working tree,
/// including staged, unstaged, and untracked (non-gitignored) files.
pub fn read_changed_files(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Result<Vec<ChangedFile>> {
    match head_ref {
        Some(head) => read_commit_range(repo, base_ref, head),
        None => read_working_tree(repo, base_ref),
    }
}

fn read_commit_range(repo: &Path, base_ref: &str, head_ref: &str) -> Result<Vec<ChangedFile>> {
    let range = format!("{base_ref}..{head_ref}");
    let out = run_git(repo, &["diff", "--name-status", "-z", &range])?;
    let mut files = parse_name_status_z(&out);

    for f in &mut files {
        if f.status != FileStatus::Added {
            let p = f.before_path.as_deref().unwrap_or(&f.path);
            f.before_content = git_show_optional(repo, base_ref, p)?;
        }
        if f.status != FileStatus::Deleted {
            f.after_content = git_show_optional(repo, head_ref, &f.path)?;
        }
    }
    Ok(files)
}

fn read_working_tree(repo: &Path, base_ref: &str) -> Result<Vec<ChangedFile>> {
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();

    // 1. Tracked diffs between base_ref and working tree (covers staged + unstaged)
    let has_base = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", base_ref])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if has_base {
        let out = run_git(repo, &["diff", "--name-status", "-z", base_ref])?;
        for mut f in parse_name_status_z(&out) {
            seen.insert(f.path.clone());
            if f.status != FileStatus::Added {
                let p = f.before_path.as_deref().unwrap_or(&f.path);
                f.before_content = git_show_optional(repo, base_ref, p)?;
            }
            if f.status != FileStatus::Deleted {
                f.after_content = read_disk_text(&repo.join(&f.path));
            }
            files.push(f);
        }
    }

    // 2. Untracked (non-gitignored) files
    let untracked = run_git(repo, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for raw in untracked.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let path = String::from_utf8_lossy(raw).to_string();
        if seen.insert(path.clone()) {
            let after_content = read_disk_text(&repo.join(&path));
            files.push(ChangedFile {
                path,
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content,
            });
        }
    }

    Ok(files)
}

fn parse_name_status_z(bytes: &[u8]) -> Vec<ChangedFile> {
    let mut parts = bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut result = Vec::new();

    while let Some(status_bytes) = parts.next() {
        let status_str = String::from_utf8_lossy(status_bytes);
        let code = status_str.chars().next().unwrap_or('M');
        match code {
            'R' | 'C' => {
                let Some(old_p) = parts.next() else { break };
                let Some(new_p) = parts.next() else { break };
                result.push(ChangedFile {
                    path: String::from_utf8_lossy(new_p).to_string(),
                    before_path: Some(String::from_utf8_lossy(old_p).to_string()),
                    status: FileStatus::Renamed,
                    before_content: None,
                    after_content: None,
                });
            }
            'A' => {
                let Some(p) = parts.next() else { break };
                result.push(ChangedFile {
                    path: String::from_utf8_lossy(p).to_string(),
                    before_path: None,
                    status: FileStatus::Added,
                    before_content: None,
                    after_content: None,
                });
            }
            'D' => {
                let Some(p) = parts.next() else { break };
                result.push(ChangedFile {
                    path: String::from_utf8_lossy(p).to_string(),
                    before_path: None,
                    status: FileStatus::Deleted,
                    before_content: None,
                    after_content: None,
                });
            }
            _ => {
                let Some(p) = parts.next() else { break };
                result.push(ChangedFile {
                    path: String::from_utf8_lossy(p).to_string(),
                    before_path: None,
                    status: FileStatus::Modified,
                    before_content: None,
                    after_content: None,
                });
            }
        }
    }

    result
}

fn run_git(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .with_context(|| format!("failed to execute git {:?}", args))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("git {:?} failed: {}", args, stderr.trim());
    }
    Ok(output.stdout)
}

fn git_show_optional(repo: &Path, rev: &str, path: &str) -> Result<Option<String>> {
    let spec = format!("{rev}:{path}");
    let output = Command::new("git")
        .current_dir(repo)
        .args(["show", &spec])
        .output()
        .with_context(|| format!("failed to execute git show {spec}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(output.stdout).ok())
}

fn read_disk_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    String::from_utf8(bytes).ok()
}
