//! Registry of repository files that currently have unsaved editor buffers.
//!
//! The Code view reports dirty buffers to the server, which keeps this registry shared
//! between the HTTP layer and the agent runtime. Mutating agent tools consult it and fail
//! cleanly instead of overwriting an unsaved human edit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn normalize_repo(repo: &Path) -> PathBuf {
    std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf())
}

fn normalize_file(file: &str) -> String {
    let mut rel = file.replace('\\', "/");
    while let Some(stripped) = rel.strip_prefix("./") {
        rel = stripped.to_string();
    }
    rel.trim_start_matches('/')
        .trim_end_matches('/')
        .to_string()
}

/// Tracks dirty editor buffers per canonical repository root.
#[derive(Debug, Default)]
pub struct DirtyBuffers {
    by_repo: BTreeMap<PathBuf, BTreeSet<String>>,
}

impl DirtyBuffers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_dirty(&mut self, repo: &Path, file: &str) {
        let file = normalize_file(file);
        if file.is_empty() {
            return;
        }
        self.by_repo
            .entry(normalize_repo(repo))
            .or_default()
            .insert(file);
    }

    pub fn mark_clean(&mut self, repo: &Path, file: &str) {
        let file = normalize_file(file);
        let repo_key = normalize_repo(repo);
        if let Some(files) = self.by_repo.get_mut(&repo_key) {
            files.remove(&file);
            if files.is_empty() {
                self.by_repo.remove(&repo_key);
            }
        }
    }

    pub fn is_dirty(&self, repo: &Path, file: &str) -> bool {
        let file = normalize_file(file);
        if file.is_empty() {
            return false;
        }
        let repo_key = normalize_repo(repo);
        self.by_repo
            .get(&repo_key)
            .is_some_and(|files| files.contains(&file))
    }

    pub fn dirty_files(&self, repo: &Path) -> Vec<String> {
        let repo_key = normalize_repo(repo);
        self.by_repo
            .get(&repo_key)
            .map(|files| files.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_repo(&mut self, repo: &Path) {
        let repo_key = normalize_repo(repo);
        self.by_repo.remove(&repo_key);
    }
}
