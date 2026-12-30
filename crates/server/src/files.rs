//! Repository file-tree, full-file read, and atomic save helpers shared by the browser
//! and Tauri shells through the local HTTP server.

use anyhow::{Context, Result};
use code_analysis::{ContentHash, FileClassifier};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::Serialize;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_EDITOR_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TREE_ENTRIES_PER_DIR: usize = 500;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize)]
pub struct TreeEntry {
    pub name: String,
    pub path: String,
    pub kind: &'static str,
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TreePayload {
    pub path: String,
    pub entries: Vec<TreeEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadFilePayload {
    pub file: String,
    pub content: Option<String>,
    pub hash: Option<String>,
    pub mtime_ms: Option<u64>,
    pub size: u64,
    pub binary: bool,
    pub too_large: bool,
    pub read_only: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveFilePayload {
    pub file: String,
    pub hash: String,
    pub mtime_ms: u64,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct SaveConflict {
    pub message: String,
    pub current_hash: Option<String>,
    pub current_mtime_ms: Option<u64>,
    pub current_content: Option<String>,
}

pub fn normalize_rel(raw: &str) -> Result<String> {
    let unified = raw.replace('\\', "/");
    let trimmed = unified.trim();
    if trimmed.starts_with('/') || Path::new(trimmed).is_absolute() {
        anyhow::bail!("invalid repository-relative path: {raw}");
    }
    let trimmed = if trimmed.is_empty() {
        "."
    } else {
        trimmed.trim_start_matches("./")
    };
    let trimmed = trimmed.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(String::new());
    }
    let path = Path::new(trimmed);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        anyhow::bail!("invalid repository-relative path: {raw}");
    }
    let normalized = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/");
    let lower = normalized.to_ascii_lowercase();
    if lower == ".git" || lower.starts_with(".git/") {
        anyhow::bail!("access to .git internals is not allowed");
    }
    Ok(normalized)
}

fn canonical_repo(repo: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(repo)
        .with_context(|| format!("repo path does not exist: {}", repo.display()))
}

fn ensure_contained(repo_canon: &Path, path: &Path, raw: &str) -> Result<()> {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !canon.starts_with(repo_canon) {
        anyhow::bail!("path escapes repository: {raw}");
    }
    Ok(())
}

fn reject_agent_hidden(repo: &Path, rel: &str) -> Result<()> {
    if rel.is_empty() {
        return Ok(());
    }
    let classifier = FileClassifier::new(repo);
    if classifier.is_agent_hidden(rel) {
        anyhow::bail!("path is hidden by .topoagentignore: {rel}");
    }
    Ok(())
}

fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_binary_bytes(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return true;
    }
    std::str::from_utf8(bytes).is_err()
}

pub fn list_tree(repo: &Path, raw_path: Option<&str>) -> Result<TreePayload> {
    let repo_canon = canonical_repo(repo)?;
    let rel = normalize_rel(raw_path.unwrap_or(""))?;
    reject_agent_hidden(repo, &rel)?;
    let dir = if rel.is_empty() {
        repo_canon.clone()
    } else {
        let joined = repo_canon.join(&rel);
        ensure_contained(&repo_canon, &joined, &rel)?;
        joined
    };
    let canon_dir = std::fs::canonicalize(&dir).with_context(|| {
        format!(
            "directory not found: {}",
            if rel.is_empty() { "." } else { &rel }
        )
    })?;
    ensure_contained(&repo_canon, &canon_dir, &rel)?;
    if !canon_dir.is_dir() {
        anyhow::bail!(
            "not a directory: {}",
            if rel.is_empty() { "." } else { &rel }
        );
    }

    let classifier = FileClassifier::new(repo);
    let mut entries: Vec<TreeEntry> = Vec::new();
    let mut truncated = false;
    let read_dir = std::fs::read_dir(&canon_dir)
        .with_context(|| format!("failed to list directory: {}", canon_dir.display()))?;
    let mut raw_entries: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            // Skip symlinks that escape the repository (or could form directory cycles).
            let Ok(canon) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !canon.starts_with(&repo_canon) {
                continue;
            }
            let is_dir = std::fs::metadata(&canon)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            raw_entries.push((name, path, is_dir));
            continue;
        }
        let is_dir = file_type.is_dir();
        raw_entries.push((name, path, is_dir));
    }
    raw_entries.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            .then_with(|| a.0.cmp(&b.0))
    });

    for (name, _path, is_dir) in raw_entries {
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if is_dir {
            if classifier.is_indexed_ignored_dir(&child_rel) {
                continue;
            }
        } else if classifier.is_indexed_ignored(&child_rel) {
            continue;
        }
        if entries.len() >= MAX_TREE_ENTRIES_PER_DIR {
            truncated = true;
            break;
        }
        let language = if is_dir {
            None
        } else {
            code_analysis::lang::LanguageId::from_path(&child_rel)
                .map(|lang| lang.key().to_string())
        };
        entries.push(TreeEntry {
            name,
            path: child_rel,
            kind: if is_dir { "dir" } else { "file" },
            language,
        });
    }

    Ok(TreePayload {
        path: rel,
        entries,
        truncated,
    })
}

const MAX_LISTED_FILES: usize = 20_000;

#[derive(Debug, Clone, Serialize)]
pub struct FileListEntry {
    pub path: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileListPayload {
    pub files: Vec<FileListEntry>,
    pub truncated: bool,
}

/// Returns a flat, sorted list of every file visible in the file tree.
/// Paths are relative to the repository and use `/` separators.
pub fn list_files(repo: &Path) -> Result<FileListPayload> {
    let repo_canon = canonical_repo(repo)?;
    let classifier = FileClassifier::new(&repo_canon);
    let root = repo_canon.clone();
    let mut builder = WalkBuilder::new(&repo_canon);
    builder
        .hidden(false)
        .parents(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .sort_by_file_path(|a, b| a.cmp(b));
    let filter_root = root.clone();
    let filter_classifier = classifier.clone();
    builder.filter_entry(move |entry| {
        if entry.path() == filter_root {
            return true;
        }
        if entry.file_name().to_string_lossy() == ".git" {
            return false;
        }
        if entry.file_type().is_some_and(|t| t.is_dir()) {
            let Ok(rel) = entry.path().strip_prefix(&filter_root) else {
                return true;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            return !filter_classifier.is_indexed_ignored_dir(&rel);
        }
        true
    });

    let mut files = Vec::new();
    let mut truncated = false;
    for entry in builder.build().flatten() {
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if path == root {
            continue;
        }
        let is_file = if file_type.is_file() {
            true
        } else if file_type.is_symlink() {
            // Match the file tree: include symlinks only when they resolve to a regular
            // file inside the repository.
            std::fs::canonicalize(path)
                .ok()
                .filter(|canon| canon.starts_with(&root))
                .and_then(|canon| std::fs::metadata(canon).ok())
                .is_some_and(|meta| meta.is_file())
        } else {
            false
        };
        if !is_file {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.is_empty() || classifier.is_indexed_ignored(&rel) {
            continue;
        }
        if files.len() >= MAX_LISTED_FILES {
            truncated = true;
            break;
        }
        let language =
            code_analysis::lang::LanguageId::from_path(&rel).map(|lang| lang.key().to_string());
        files.push(FileListEntry {
            path: rel,
            language,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(FileListPayload { files, truncated })
}

pub fn read_file(repo: &Path, raw_file: &str) -> Result<ReadFilePayload> {
    let raw_file = raw_file.trim();
    if raw_file.is_empty() {
        anyhow::bail!("missing file");
    }
    let repo_canon = canonical_repo(repo)?;
    let rel = normalize_rel(raw_file)?;
    if rel.is_empty() {
        anyhow::bail!("missing file");
    }
    reject_agent_hidden(repo, &rel)?;
    let joined = repo_canon.join(&rel);
    ensure_contained(&repo_canon, &joined, &rel)?;
    let canon = std::fs::canonicalize(&joined).with_context(|| format!("file not found: {rel}"))?;
    ensure_contained(&repo_canon, &canon, &rel)?;
    let meta = std::fs::metadata(&canon).with_context(|| format!("failed to stat {rel}"))?;
    if !meta.is_file() {
        anyhow::bail!("not a regular file: {rel}");
    }
    let size = meta.len();
    let mtime = mtime_ms(&meta);
    if size > MAX_EDITOR_FILE_BYTES {
        return Ok(ReadFilePayload {
            file: rel,
            content: None,
            hash: None,
            mtime_ms: Some(mtime),
            size,
            binary: false,
            too_large: true,
            read_only: true,
            reason: Some(format!(
                "File is too large to edit ({} KB limit)",
                MAX_EDITOR_FILE_BYTES / 1024
            )),
        });
    }
    let bytes = std::fs::read(&canon).with_context(|| format!("failed to read {rel}"))?;
    let hash = ContentHash::hash_bytes(&bytes).to_hex();
    if is_binary_bytes(&bytes) {
        return Ok(ReadFilePayload {
            file: rel,
            content: None,
            hash: Some(hash),
            mtime_ms: Some(mtime),
            size: bytes.len() as u64,
            binary: true,
            too_large: false,
            read_only: true,
            reason: Some("Binary or non-UTF-8 file cannot be edited in the Code view".to_string()),
        });
    }
    let content =
        String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("binary or non-UTF-8 file: {rel}"))?;
    Ok(ReadFilePayload {
        file: rel,
        content: Some(content),
        hash: Some(hash),
        mtime_ms: Some(mtime),
        size,
        binary: false,
        too_large: false,
        read_only: false,
        reason: None,
    })
}

pub struct SaveInput<'a> {
    pub repo: &'a Path,
    pub file: &'a str,
    pub content: &'a str,
    pub base_hash: Option<&'a str>,
    pub base_mtime_ms: Option<u64>,
}

pub fn save_file(input: SaveInput<'_>) -> Result<Result<SaveFilePayload, SaveConflict>> {
    let repo = input.repo;
    let raw_file = input.file.trim();
    if raw_file.is_empty() {
        anyhow::bail!("missing file");
    }
    if input.content.len() as u64 > MAX_EDITOR_FILE_BYTES {
        anyhow::bail!(
            "content exceeds maximum editable file size ({} KB)",
            MAX_EDITOR_FILE_BYTES / 1024
        );
    }
    if input.content.contains('\0') {
        anyhow::bail!("cannot save binary content containing NUL bytes");
    }
    let repo_canon = canonical_repo(repo)?;
    let rel = normalize_rel(raw_file)?;
    if rel.is_empty() {
        anyhow::bail!("missing file");
    }
    reject_agent_hidden(repo, &rel)?;
    let joined = repo_canon.join(&rel);
    ensure_contained(&repo_canon, &joined, &rel)?;

    let exists = joined.exists();
    let target = if exists {
        let canon =
            std::fs::canonicalize(&joined).with_context(|| format!("file not found: {rel}"))?;
        ensure_contained(&repo_canon, &canon, &rel)?;
        let meta = std::fs::metadata(&canon)?;
        if !meta.is_file() {
            anyhow::bail!("not a regular file: {rel}");
        }
        canon
    } else {
        let parent = joined
            .parent()
            .ok_or_else(|| anyhow::anyhow!("invalid file path: {rel}"))?;
        let canon_parent = std::fs::canonicalize(parent)
            .with_context(|| format!("parent directory not found for {rel}"))?;
        ensure_contained(&repo_canon, &canon_parent, &rel)?;
        let name = joined
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("invalid file path: {rel}"))?;
        canon_parent.join(name)
    };

    let current = if exists {
        let meta = std::fs::metadata(&target)?;
        let bytes = std::fs::read(&target).with_context(|| format!("failed to read {rel}"))?;
        Some((bytes, mtime_ms(&meta)))
    } else {
        None
    };

    let conflict = {
        let current_hash = current
            .as_ref()
            .map(|(bytes, _)| ContentHash::hash_bytes(bytes).to_hex());
        let current_mtime = current.as_ref().map(|(_, mtime)| *mtime);
        let hash_mismatch = input
            .base_hash
            .filter(|h| !h.trim().is_empty())
            .is_some_and(|base| current_hash.as_deref() != Some(base));
        let mtime_mismatch = input
            .base_mtime_ms
            .is_some_and(|base| base != current_mtime.unwrap_or(0) || (!exists && base > 0));
        if hash_mismatch || (input.base_hash.is_none() && mtime_mismatch) {
            let current_content = current.as_ref().and_then(|(bytes, _)| {
                if bytes.len() as u64 <= MAX_EDITOR_FILE_BYTES && !is_binary_bytes(bytes) {
                    String::from_utf8(bytes.clone()).ok()
                } else {
                    None
                }
            });
            Some(SaveConflict {
                message: format!("{rel} changed on disk since it was opened"),
                current_hash,
                current_mtime_ms: current_mtime,
                current_content,
            })
        } else {
            None
        }
    };
    if let Some(conflict) = conflict {
        return Ok(Err(conflict));
    }

    let temp_name = format!(
        ".topo-save-{}-{}-{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let parent = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("invalid file path: {rel}"))?;
    let temp_path = parent.join(temp_name);
    let bytes = input.content.as_bytes();

    let write_res = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .with_context(|| format!("failed to create temporary file for {rel}"))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temporary file for {rel}"))?;
        file.sync_all()
            .with_context(|| format!("failed to flush temporary file for {rel}"))?;
        drop(file);
        if let Some((_, _)) = &current
            && let Ok(meta) = std::fs::metadata(&target)
        {
            let _ = std::fs::set_permissions(&temp_path, meta.permissions());
        }
        std::fs::rename(&temp_path, &target)
            .with_context(|| format!("failed to atomically replace {rel}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }

    let meta = std::fs::metadata(&target)?;
    Ok(Ok(SaveFilePayload {
        file: rel,
        hash: ContentHash::hash_bytes(bytes).to_hex(),
        mtime_ms: mtime_ms(&meta),
        size: bytes.len() as u64,
    }))
}

const MAX_SEARCH_FILE_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_MAX_SEARCH_MATCHES: usize = 1000;
const HARD_MAX_SEARCH_MATCHES: usize = 5000;

#[derive(Debug, Clone)]
pub struct SearchInput {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub include: Option<String>,
    pub exclude: Option<String>,
    pub max_matches: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchMatchSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchLineMatch {
    pub line: usize,
    pub text: String,
    pub matches: Vec<SearchMatchSpan>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchFileResult {
    pub file: String,
    pub hash: String,
    pub lines: Vec<SearchLineMatch>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchPayload {
    pub files: Vec<SearchFileResult>,
    pub total_matches: usize,
    pub total_files: usize,
    pub truncated: bool,
}

fn compile_glob_set(raw: Option<&str>, label: &str) -> Result<Option<GlobSet>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut builder = GlobSetBuilder::new();
    let mut added = 0usize;
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.trim_start_matches('/').trim_start_matches("./");
        if cleaned.is_empty() {
            continue;
        }
        let normalized = if cleaned.ends_with('/') {
            format!("{}**", cleaned)
        } else if !cleaned.contains('/') && !cleaned.contains('*') && !cleaned.contains('?') {
            format!("**/*{cleaned}*")
        } else if !cleaned.contains('/') {
            format!("**/{cleaned}")
        } else {
            cleaned.to_string()
        };
        let glob = GlobBuilder::new(&normalized)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid {label} glob `{trimmed}`"))?;
        builder.add(glob);
        added += 1;
    }
    if added == 0 {
        return Ok(None);
    }
    Ok(Some(
        builder
            .build()
            .with_context(|| format!("invalid {label} glob set"))?,
    ))
}

fn byte_to_utf16_col(line: &str, byte_idx: usize) -> usize {
    line[..byte_idx.min(line.len())]
        .chars()
        .map(char::len_utf16)
        .sum()
}

pub fn search_files(repo: &Path, input: SearchInput) -> Result<SearchPayload> {
    if input.query.is_empty() {
        return Ok(SearchPayload {
            files: Vec::new(),
            total_matches: 0,
            total_files: 0,
            truncated: false,
        });
    }

    let repo_canon = canonical_repo(repo)?;
    let pattern = if input.regex {
        input.query.clone()
    } else {
        regex::escape(&input.query)
    };
    let pattern = if input.whole_word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(!input.case_sensitive)
        .build()
        .with_context(|| format!("invalid search pattern: {}", input.query))?;

    let include_set = compile_glob_set(input.include.as_deref(), "include")?;
    let exclude_set = compile_glob_set(input.exclude.as_deref(), "exclude")?;
    let max_matches = input
        .max_matches
        .unwrap_or(DEFAULT_MAX_SEARCH_MATCHES)
        .clamp(1, HARD_MAX_SEARCH_MATCHES);

    let classifier = FileClassifier::new(&repo_canon);
    let mut walker = WalkBuilder::new(&repo_canon);
    walker
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|entry| entry.file_name().to_str().is_none_or(|name| name != ".git"));

    let mut files = Vec::new();
    let mut total_matches = 0usize;
    let mut truncated = false;

    for result in walker.build() {
        if total_matches >= max_matches {
            truncated = true;
            break;
        }
        let Ok(entry) = result else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let abs = entry.path();
        let Ok(rel_path) = abs.strip_prefix(&repo_canon) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if rel.is_empty() || rel == ".git" || rel.starts_with(".git/") {
            continue;
        }
        if classifier.is_agent_hidden(&rel) {
            continue;
        }
        if let Some(ref inc) = include_set
            && !inc.is_match(&rel)
        {
            continue;
        }
        if let Some(ref exc) = exclude_set
            && exc.is_match(&rel)
        {
            continue;
        }
        let Ok(meta) = std::fs::metadata(abs) else {
            continue;
        };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(abs) else {
            continue;
        };
        if is_binary_bytes(&bytes) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };

        let mut line_matches = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            let line_clean = line.strip_suffix('\r').unwrap_or(line);
            let mut spans = Vec::new();
            for m in re.find_iter(line_clean) {
                if total_matches >= max_matches {
                    truncated = true;
                    break;
                }
                if m.start() == m.end() {
                    continue;
                }
                let start = byte_to_utf16_col(line_clean, m.start());
                let end = byte_to_utf16_col(line_clean, m.end());
                spans.push(SearchMatchSpan { start, end });
                total_matches += 1;
            }
            if !spans.is_empty() {
                line_matches.push(SearchLineMatch {
                    line: idx + 1,
                    text: line_clean.to_string(),
                    matches: spans,
                });
            }
            if truncated {
                break;
            }
        }

        if !line_matches.is_empty() {
            files.push(SearchFileResult {
                file: rel,
                hash: ContentHash::hash_bytes(&bytes).to_hex(),
                lines: line_matches,
            });
        }
    }

    let total_files = files.len();
    Ok(SearchPayload {
        files,
        total_matches,
        total_files,
        truncated,
    })
}

#[derive(Debug, Clone)]
pub struct ReplaceFileTarget {
    pub file: String,
    pub expected_hash: Option<String>,
    pub lines: Option<Vec<usize>>,
}

#[derive(Debug, Clone)]
pub struct ReplaceInput {
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub files: Vec<ReplaceFileTarget>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplacedFileEntry {
    pub file: String,
    pub count: usize,
    pub hash: String,
    pub mtime_ms: u64,
    pub size: u64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplaceIssue {
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplacePayload {
    pub replaced: Vec<ReplacedFileEntry>,
    pub conflicts: Vec<ReplaceIssue>,
    pub skipped: Vec<ReplaceIssue>,
    pub total_replaced: usize,
    pub total_files: usize,
}

fn compile_search_regex(
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    is_regex: bool,
) -> Result<regex::Regex> {
    let pattern = if is_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let pattern = if whole_word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .with_context(|| format!("invalid search pattern: {query}"))
}

pub fn replace_files(repo: &Path, input: ReplaceInput) -> Result<ReplacePayload> {
    if input.query.is_empty() || input.files.is_empty() {
        return Ok(ReplacePayload {
            replaced: Vec::new(),
            conflicts: Vec::new(),
            skipped: Vec::new(),
            total_replaced: 0,
            total_files: 0,
        });
    }

    let repo_canon = canonical_repo(repo)?;
    let re = compile_search_regex(
        &input.query,
        input.case_sensitive,
        input.whole_word,
        input.regex,
    )?;

    let mut replaced = Vec::new();
    let mut conflicts = Vec::new();
    let mut skipped = Vec::new();
    let mut total_replaced = 0usize;

    for target_req in input.files {
        let rel = match normalize_rel(&target_req.file) {
            Ok(r) if !r.is_empty() => r,
            _ => {
                skipped.push(ReplaceIssue {
                    file: target_req.file,
                    reason: "invalid file path".to_string(),
                });
                continue;
            }
        };
        if let Err(err) = reject_agent_hidden(&repo_canon, &rel) {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: err.to_string(),
            });
            continue;
        }
        let abs = repo_canon.join(&rel);
        if let Err(err) = ensure_contained(&repo_canon, &abs, &rel) {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: err.to_string(),
            });
            continue;
        }
        let meta = match std::fs::metadata(&abs) {
            Ok(m) if m.is_file() => m,
            _ => {
                skipped.push(ReplaceIssue {
                    file: rel,
                    reason: "file does not exist".to_string(),
                });
                continue;
            }
        };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: "file exceeds maximum size".to_string(),
            });
            continue;
        }
        let bytes = match std::fs::read(&abs) {
            Ok(b) => b,
            Err(err) => {
                skipped.push(ReplaceIssue {
                    file: rel,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        if is_binary_bytes(&bytes) {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: "binary file".to_string(),
            });
            continue;
        }
        let current_hash = ContentHash::hash_bytes(&bytes).to_hex();
        if let Some(expected) = target_req.expected_hash.as_deref()
            && !expected.is_empty()
            && expected != current_hash
        {
            conflicts.push(ReplaceIssue {
                file: rel,
                reason: "file changed on disk since last search".to_string(),
            });
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: "file is not valid UTF-8".to_string(),
            });
            continue;
        };

        let line_filter: Option<std::collections::HashSet<usize>> =
            target_req.lines.map(|ls| ls.into_iter().collect());

        let mut count = 0usize;
        let mut out = String::with_capacity(text.len());
        let mut line_no = 1usize;
        for chunk in text.split_inclusive('\n') {
            let (body, eol) = if let Some(b) = chunk.strip_suffix("\r\n") {
                (b, "\r\n")
            } else if let Some(b) = chunk.strip_suffix('\n') {
                (b, "\n")
            } else {
                (chunk, "")
            };
            let allowed = line_filter
                .as_ref()
                .is_none_or(|set| set.contains(&line_no));
            if allowed {
                let mut last = 0usize;
                for m in re.find_iter(body) {
                    if m.start() == m.end() {
                        continue;
                    }
                    out.push_str(&body[last..m.start()]);
                    if input.regex {
                        let rep = re.replace(m.as_str(), input.replacement.as_str());
                        out.push_str(&rep);
                    } else {
                        out.push_str(&input.replacement);
                    }
                    last = m.end();
                    count += 1;
                }
                out.push_str(&body[last..]);
            } else {
                out.push_str(body);
            }
            out.push_str(eol);
            line_no += 1;
        }

        if count == 0 {
            skipped.push(ReplaceIssue {
                file: rel,
                reason: "no matching occurrences left".to_string(),
            });
            continue;
        }

        let temp_name = format!(
            ".topo-code-replace-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let parent = match abs.parent() {
            Some(p) => p,
            None => {
                skipped.push(ReplaceIssue {
                    file: rel,
                    reason: "invalid parent directory".to_string(),
                });
                continue;
            }
        };
        let temp_path = parent.join(temp_name);
        let new_bytes = out.as_bytes();
        let write_res = (|| -> Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(new_bytes)?;
            file.sync_all()?;
            drop(file);
            let _ = std::fs::set_permissions(&temp_path, meta.permissions());
            std::fs::rename(&temp_path, &abs)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&temp_path);
            skipped.push(ReplaceIssue {
                file: rel,
                reason: err.to_string(),
            });
            continue;
        }

        let new_meta = std::fs::metadata(&abs)?;
        total_replaced += count;
        replaced.push(ReplacedFileEntry {
            file: rel,
            count,
            hash: ContentHash::hash_bytes(new_bytes).to_hex(),
            mtime_ms: mtime_ms(&new_meta),
            size: new_bytes.len() as u64,
            content: out,
        });
    }

    let total_files = replaced.len();
    Ok(ReplacePayload {
        replaced,
        conflicts,
        skipped,
        total_replaced,
        total_files,
    })
}
