use crate::lang::LanguageId;
use crate::workspace::is_package_marker_path;
use anyhow::{Context, Result};
use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder, gitconfig_excludes_path};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const MAX_INDEX_FILE_BYTES: u64 = 1024 * 1024;

/// 32-byte BLAKE3 hash of raw file bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
    pub fn hash_bytes(bytes: &[u8]) -> Self {
        let hash = blake3::hash(bytes);
        Self(*hash.as_bytes())
    }

    pub fn hash_file(path: &Path) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        Ok(Self::hash_bytes(&bytes))
    }

    pub fn to_hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let hex = hex.trim();
        if hex.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (idx, chunk) in hex.as_bytes().chunks_exact(2).enumerate() {
            let hi = (chunk[0] as char).to_digit(16)?;
            let lo = (chunk[1] as char).to_digit(16)?;
            out[idx] = ((hi << 4) | lo) as u8;
        }
        Some(Self(out))
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Complete set of supported working-tree files for a repository:
/// `supported rel_path -> content hash`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingManifest {
    pub entries: std::collections::BTreeMap<String, ContentHash>,
    pub complete: bool,
    pub generation: u64,
}

impl WorkingManifest {
    pub fn get(&self, path: &str) -> Option<&ContentHash> {
        self.entries.get(path)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Classification of a repository-relative path under the central ignore rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathClassification {
    pub is_gitignored: bool,
    pub is_indexed_ignored: bool,
    pub is_agent_hidden: bool,
    pub language: Option<LanguageId>,
    pub is_regular_file: bool,
    pub size: Option<u64>,
    pub supported: bool,
}

/// Central supported-file classifier and ignore-rule implementation shared by manifests,
/// watchers, indexing, delta computation, search tools, and HTTP APIs.
///
/// Ignore rules combine the nested `.gitignore` stack, git excludes/global excludes,
/// repo-root `.topoindexignore`, and repo-root `.topoagentignore`. `.topoagentignore`
/// is always applied last and is never weakened by a negation in another ignore file.
#[derive(Debug, Clone)]
pub struct FileClassifier {
    repo: PathBuf,
    nested_gitignores: Arc<Mutex<HashMap<PathBuf, Option<Gitignore>>>>,
    git_excludes: Gitignore,
    topoindex: Option<Gitignore>,
    topoagent: Option<Gitignore>,
}

impl FileClassifier {
    pub fn new(repo: &Path) -> Self {
        let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
        let topoindex = load_ignore_file(&repo, ".topoindexignore");
        let topoagent = load_ignore_file(&repo, ".topoagentignore");

        let mut excludes_builder = GitignoreBuilder::new(&repo);
        for exclude_file in git_exclude_files(&repo) {
            let _ = excludes_builder.add(exclude_file);
        }
        if let Some(global) = gitconfig_excludes_path() {
            let _ = excludes_builder.add(global);
        }
        let git_excludes =
            excludes_builder.build().unwrap_or_else(|_| Gitignore::empty());

        Self {
            repo,
            nested_gitignores: Arc::new(Mutex::new(HashMap::new())),
            git_excludes,
            topoindex,
            topoagent,
        }
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo
    }

    fn normalize_rel(rel_path: &str) -> Option<String> {
        let rel = rel_path.replace('\\', "/");
        let rel = rel.trim_start_matches("./").trim_start_matches('/');
        if rel.is_empty() {
            return None;
        }
        let path = Path::new(rel);
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            return None;
        }
        Some(rel.trim_end_matches('/').to_string())
    }

    fn gitignore_for_dir(&self, dir: &Path) -> Option<Gitignore> {
        if let Ok(cache) = self.nested_gitignores.lock()
            && let Some(existing) = cache.get(dir)
        {
            return existing.clone();
        }
        let path = dir.join(".gitignore");
        let loaded = if path.is_file() {
            let mut builder = GitignoreBuilder::new(dir);
            let _ = builder.add(&path);
            builder.build().ok()
        } else {
            None
        };
        if let Ok(mut cache) = self.nested_gitignores.lock() {
            cache.insert(dir.to_path_buf(), loaded.clone());
        }
        loaded
    }

    fn match_topo_root(matcher: Option<&Gitignore>, full_path: &Path, is_dir: bool) -> bool {
        let Some(gi) = matcher else {
            return false;
        };
        matches!(
            gi.matched_path_or_any_parents(full_path, is_dir),
            ignore::Match::Ignore(_)
        )
    }

    fn gitignored_full(&self, full_path: &Path, is_dir: bool) -> bool {
        let mut ignored = matches!(
            self.git_excludes.matched_path_or_any_parents(full_path, is_dir),
            ignore::Match::Ignore(_)
        );

        let Ok(_rel) = full_path.strip_prefix(&self.repo) else {
            return ignored;
        };
        let mut dir = self.repo.clone();
        if let Some(parent) = full_path.parent() {
            let rel_parent = parent.strip_prefix(&self.repo).ok();
            // Walk root -> containing directory so deeper .gitignore files take precedence.
            let mut dirs = vec![self.repo.clone()];
            if let Some(rel_parent) = rel_parent {
                for comp in rel_parent.components() {
                    dir.push(comp.as_os_str());
                    dirs.push(dir.clone());
                }
            }
            for d in dirs {
                if let Some(gi) = self.gitignore_for_dir(&d) {
                    match gi.matched_path_or_any_parents(full_path, is_dir) {
                        ignore::Match::Ignore(_) => ignored = true,
                        ignore::Match::Whitelist(_) => ignored = false,
                        ignore::Match::None => {}
                    }
                }
            }
        }
        ignored
    }

    pub fn is_gitignored(&self, rel_path: &str) -> bool {
        let Some(rel) = Self::normalize_rel(rel_path) else {
            return false;
        };
        self.gitignored_full(&self.repo.join(rel), false)
    }

    pub fn is_agent_hidden(&self, rel_path: &str) -> bool {
        let Some(rel) = Self::normalize_rel(rel_path) else {
            return false;
        };
        Self::match_topo_root(self.topoagent.as_ref(), &self.repo.join(rel), false)
    }

    pub fn is_indexed_ignored(&self, rel_path: &str) -> bool {
        let Some(rel) = Self::normalize_rel(rel_path) else {
            return false;
        };
        let full = self.repo.join(&rel);
        self.gitignored_full(&full, false)
            || Self::match_topo_root(self.topoindex.as_ref(), &full, false)
            || Self::match_topo_root(self.topoagent.as_ref(), &full, false)
    }

    pub fn is_indexed_ignored_dir(&self, rel_path: &str) -> bool {
        let Some(rel) = Self::normalize_rel(rel_path) else {
            return false;
        };
        let full = self.repo.join(&rel);
        self.gitignored_full(&full, true)
            || Self::match_topo_root(self.topoindex.as_ref(), &full, true)
            || Self::match_topo_root(self.topoagent.as_ref(), &full, true)
    }

    pub fn classify_path(&self, rel_path: &str) -> Option<PathClassification> {
        let rel = Self::normalize_rel(rel_path)?;
        let full = self.repo.join(&rel);
        let is_gitignored = self.gitignored_full(&full, false);
        let is_agent_hidden =
            Self::match_topo_root(self.topoagent.as_ref(), &full, false);
        let is_indexed_ignored = is_gitignored
            || Self::match_topo_root(self.topoindex.as_ref(), &full, false)
            || is_agent_hidden;

        let meta = std::fs::metadata(&full).ok();
        let is_regular_file = meta.as_ref().is_some_and(|m| m.is_file());
        let size = meta.as_ref().map(|m| m.len());
        let language = LanguageId::from_path(&rel);
        let supported = is_regular_file
            && language.is_some()
            && size.is_some_and(|len| len <= MAX_INDEX_FILE_BYTES)
            && !is_indexed_ignored;

        Some(PathClassification {
            is_gitignored,
            is_indexed_ignored,
            is_agent_hidden,
            language,
            is_regular_file,
            size,
            supported,
        })
    }

    pub fn is_supported(&self, rel_path: &str) -> bool {
        self.classify_path(rel_path)
            .is_some_and(|c| c.supported)
    }

    /// True when the path is language-eligible and not ignored, without requiring it to exist
    /// (used to recognize deletions in watcher/refresh paths).
    pub fn is_supported_path_ignoring_existence(&self, rel_path: &str) -> bool {
        let Some(rel) = Self::normalize_rel(rel_path) else {
            return false;
        };
        LanguageId::from_path(&rel).is_some() && !self.is_indexed_ignored(&rel)
    }

    pub fn is_structural_path(&self, rel_path: &str) -> bool {
        is_structural_path(rel_path)
    }

    fn ignore_has_whitelists(&self) -> bool {
        self.git_excludes.num_whitelists() > 0
            || self
                .topoindex
                .as_ref()
                .is_some_and(|g| g.num_whitelists() > 0)
            || self
                .topoagent
                .as_ref()
                .is_some_and(|g| g.num_whitelists() > 0)
            || self
                .gitignore_for_dir(&self.repo)
                .is_some_and(|g| g.num_whitelists() > 0)
    }

    /// Walks the working tree and returns supported-language files that pass the central
    /// classifier. Uses the `ignore` crate for filesystem traversal; never spawns a `git`
    /// subprocess. Ignore decisions themselves come exclusively from this classifier.
    pub fn list_supported_files(&self) -> Result<Vec<(String, LanguageId)>> {
        let mut builder = WalkBuilder::new(&self.repo);
        builder
            .hidden(false)
            .parents(false)
            .ignore(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false);
        let repo = self.repo.clone();
        let classifier = self.clone();
        let has_whitelists = self.ignore_has_whitelists();
        builder.filter_entry(move |entry| {
            if entry.path() == repo {
                return true;
            }
            if entry.file_name().to_string_lossy() == ".git" {
                return false;
            }
            if entry.file_type().is_some_and(|t| t.is_dir()) && !has_whitelists {
                let Ok(rel) = entry.path().strip_prefix(&repo) else {
                    return true;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                return !classifier.is_indexed_ignored_dir(&rel);
            }
            true
        });

        let mut out = Vec::new();
        for entry in builder.build() {
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    let msg = err.to_string();
                    if let Some(io) = err.into_io_error()
                        && io.kind() == std::io::ErrorKind::NotFound
                    {
                        continue;
                    }
                    return Err(anyhow::anyhow!("failed while walking repository: {msg}"));
                }
            };
            let path = entry.path();
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&self.repo) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if let Some(c) = self.classify_path(&rel)
                && c.supported
                && let Some(lang) = c.language
            {
                out.push((rel, lang));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

fn load_ignore_file(repo: &Path, name: &str) -> Option<Gitignore> {
    let path = repo.join(name);
    if !path.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(repo);
    let _ = builder.add(&path);
    builder.build().ok()
}

/// Resolves `(git_dir, common_git_dir)` directly from `.git` (dir or file) and `commondir`,
/// without spawning a `git` subprocess. Linked worktrees have a per-worktree `git_dir` whose
/// `commondir` points at the shared repository metadata containing refs and packed-refs.
pub fn resolve_git_layout(repo: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let dotgit = repo.join(".git");
    let git_dir = if dotgit.is_dir() {
        Some(dotgit)
    } else if dotgit.is_file() {
        std::fs::read_to_string(&dotgit)
            .ok()
            .and_then(|s| {
                s.strip_prefix("gitdir:")
                    .map(str::trim)
                    .map(PathBuf::from)
            })
            .map(|p| if p.is_absolute() { p } else { repo.join(p) })
    } else {
        None
    };
    let Some(git_dir) = git_dir else {
        return (None, None);
    };
    let git_dir = std::fs::canonicalize(&git_dir).unwrap_or(git_dir);
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| {
            let p = PathBuf::from(s.trim());
            if p.is_absolute() { p } else { git_dir.join(p) }
        })
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .unwrap_or_else(|| git_dir.clone());
    (Some(git_dir), Some(common_dir))
}

pub fn resolve_git_dirs(repo: &Path) -> Vec<PathBuf> {
    let (git_dir, common_dir) = resolve_git_layout(repo);
    let mut dirs = Vec::new();
    if let Some(gd) = git_dir {
        dirs.push(gd.clone());
        if let Some(cd) = common_dir
            && cd != gd
        {
            dirs.push(cd);
        }
    }
    dirs
}

fn git_exclude_files(repo: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for git_dir in resolve_git_dirs(repo) {
        let p = git_dir.join("info").join("exclude");
        if p.is_file() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Paths whose edits change indexed eligibility or package structure and therefore require
/// a structural manifest/context reconcile.
pub fn is_structural_path(rel_path: &str) -> bool {
    let rel = rel_path.replace('\\', "/");
    let rel = rel.trim_start_matches("./").trim_start_matches('/');
    if rel == ".topoindexignore" || rel == ".topoagentignore" || rel == ".git/info/exclude" {
        return true;
    }
    let path = Path::new(rel);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    file_name == ".gitignore" || is_package_marker_path(rel)
}

/// Validates that `repo` is a usable work-tree root and returns its canonical path.
pub fn canonical_git_repo(repo: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(repo)
        .with_context(|| format!("repo path does not exist: {}", repo.display()))?;
    if !canonical.is_dir() {
        anyhow::bail!("repo path is not a directory: {}", canonical.display());
    }
    let dotgit = canonical.join(".git");
    if !dotgit.is_dir() && !dotgit.is_file() {
        anyhow::bail!("not a git repository root: {}", canonical.display());
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn init_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "topos_boundary_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topos.dev"][..],
            &["config", "user.name", "Topos Test"][..],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(&dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        dir
    }

    #[test]
    fn central_classifier_handles_gitindex_agentignore_and_topoignore_absence() {
        let repo = init_repo("classify");
        fs::write(repo.join(".gitignore"), "ignored/\n!ignored/keep.rs\n").unwrap();
        fs::create_dir_all(repo.join("ignored")).unwrap();
        fs::create_dir_all(repo.join("vendor")).unwrap();
        fs::write(repo.join("ignored/drop.rs"), "pub fn drop() {}\n").unwrap();
        fs::write(repo.join("ignored/keep.rs"), "pub fn keep() {}\n").unwrap();
        fs::write(repo.join("vendor/skip.rs"), "pub fn skip() {}\n").unwrap();
        fs::write(repo.join(".topoindexignore"), "vendor/\n").unwrap();
        fs::write(repo.join(".topoagentignore"), "src/secret.rs\n").unwrap();
        fs::write(repo.join(".topoignore"), "src/legacy.rs\n").unwrap();
        fs::write(repo.join("src/secret.rs"), "pub fn secret() {}\n").unwrap();
        fs::write(repo.join("src/legacy.rs"), "pub fn legacy() {}\n").unwrap();
        fs::write(repo.join("src/main.rs"), "pub fn main() {}\n").unwrap();
        fs::write(repo.join("README.md"), "# docs\n").unwrap();
        fs::write(repo.join("src/big.rs"), "x".repeat(MAX_INDEX_FILE_BYTES as usize + 1)).unwrap();

        let c = FileClassifier::new(&repo);
        assert!(c.is_gitignored("ignored/drop.rs"));
        assert!(c.is_indexed_ignored("ignored/drop.rs"));
        assert!(c.is_indexed_ignored("vendor/skip.rs"));
        assert!(c.is_agent_hidden("src/secret.rs"));
        assert!(c.is_indexed_ignored("src/secret.rs"));
        assert!(!c.is_indexed_ignored("src/legacy.rs"));
        assert!(c.is_supported("src/legacy.rs"));

        let supported: Vec<String> = c
            .list_supported_files()
            .unwrap()
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert!(supported.contains(&"src/main.rs".to_string()));
        assert!(supported.contains(&"ignored/keep.rs".to_string()));
        assert!(supported.contains(&"src/legacy.rs".to_string()));
        assert!(!supported.contains(&"ignored/drop.rs".to_string()));
        assert!(!supported.contains(&"vendor/skip.rs".to_string()));
        assert!(!supported.contains(&"src/secret.rs".to_string()));
        assert!(!supported.contains(&"README.md".to_string()));
        assert!(!supported.contains(&"src/big.rs".to_string()));

        // `.gitignore` negation can never re-include an agent-hidden path.
        fs::write(repo.join(".gitignore"), "src/secret.rs\n!src/secret.rs\n").unwrap();
        let c2 = FileClassifier::new(&repo);
        assert!(c2.is_agent_hidden("src/secret.rs"));
        assert!(c2.is_indexed_ignored("src/secret.rs"));

        let _ = fs::remove_dir_all(&repo);
    }
}
