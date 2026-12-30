use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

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

impl ChangedFile {
    fn new(path: String, before_path: Option<String>, status: FileStatus) -> Self {
        Self {
            path,
            before_path,
            status,
            before_content: None,
            after_content: None,
        }
    }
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

/// One working-tree entry returned by `git status --porcelain=v1 -z`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitStatusFile {
    pub path: String,
    /// True when the entry has staged changes in the index.
    pub staged: bool,
    /// Old path for renamed/copied entries, when git reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
}

/// Current HEAD identity resolved from ref metadata (or git fallback for reftable repos).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadIdentity {
    /// Current commit OID, or `None` for an explicit unborn HEAD.
    pub head_oid: Option<String>,
    /// Symbolic ref (e.g. `refs/heads/main`), or `None` for detached HEAD.
    pub symbolic_ref: Option<String>,
    /// Cheap fingerprint of the HEAD/ref metadata used for request-boundary change checks.
    pub fingerprint: String,
}

/// True when the repository stores refs in git's reftable backend. The server installs a
/// `reftable/` metadata watcher for these repos; HEAD resolution falls back to `git` (no direct
/// table parsing), with the request-boundary check as a missed-event safety net.
pub fn is_reftable_repo(repo: &Path) -> bool {
    let (git_dir, common_dir) = resolve_git_layout(repo);
    for dir in git_dir.iter().chain(common_dir.iter()) {
        if dir.join("reftable").is_dir() {
            return true;
        }
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in git_dir.iter().chain(common_dir.iter()) {
        if !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    for dir in dirs {
        let config = dir.join("config");
        let Ok(text) = std::fs::read_to_string(config) else {
            continue;
        };
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            if section == "extensions"
                && let Some((key, value)) = line.split_once('=')
                && key.trim().eq_ignore_ascii_case("refstorage")
                && value.trim().eq_ignore_ascii_case("reftable")
            {
                return true;
            }
        }
    }
    false
}

fn is_full_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_loose_ref(
    git_dir: &Path,
    common_dir: &Path,
    ref_name: &str,
) -> Result<(Option<String>, Vec<u8>)> {
    let mut current = ref_name.trim().to_string();
    let mut evidence: Vec<u8> = Vec::new();
    for _ in 0..8 {
        if current.is_empty() || current.contains("..") || current.starts_with('/') {
            return Ok((None, evidence));
        }
        let candidates = [git_dir.join(&current), common_dir.join(&current)];
        let mut found: Option<(PathBuf, String)> = None;
        for path in candidates {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    found = Some((path, text));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to read git ref {}: {e}",
                        path.display()
                    ));
                }
            }
        }
        let Some((path, text)) = found else {
            return Ok((None, evidence));
        };
        evidence.extend_from_slice(text.as_bytes());
        evidence.push(0);
        let trimmed = text.trim();
        if let Some(target) = trimmed.strip_prefix("ref:") {
            let _ = path;
            current = target.trim().to_string();
            continue;
        }
        if is_full_oid(trimmed) {
            return Ok((Some(trimmed.to_string()), evidence));
        }
        return Ok((None, evidence));
    }
    Ok((None, evidence))
}

fn read_packed_ref(common_dir: &Path, ref_name: &str) -> Result<(Option<String>, Vec<u8>)> {
    let path = common_dir.join("packed-refs");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, Vec::new())),
        Err(e) => return Err(anyhow::anyhow!("failed to read {}: {e}", path.display())),
    };
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(oid), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name == ref_name && is_full_oid(oid) {
            found = Some(oid.to_string());
        }
    }
    Ok((found, text.into_bytes()))
}

fn read_head_identity_via_git(repo: &Path) -> Result<HeadIdentity> {
    let oid = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| is_full_oid(s));
    let symbolic = Command::new("git")
        .current_dir(repo)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    let fingerprint = hash_fingerprint(format!("git\0{:?}\0{:?}", oid, symbolic).as_bytes());
    Ok(HeadIdentity {
        head_oid: oid,
        symbolic_ref: symbolic,
        fingerprint,
    })
}

/// Resolves HEAD identity by reading HEAD/loose-ref/packed-refs directly (no git subprocess).
/// Reftable repositories fall back to git at request boundaries; their metadata watcher is
/// installed by the server (watching `reftable/`) so updates are picked up both eagerly and by
/// this boundary check as a missed-event safety net.
pub fn read_head_identity(repo: &Path) -> Result<HeadIdentity> {
    if is_reftable_repo(repo) {
        return read_head_identity_via_git(repo);
    }
    let (git_dir, common_dir) = resolve_git_layout(repo);
    let (Some(git_dir), Some(common_dir)) = (git_dir, common_dir) else {
        bail!("repository has no .git directory: {}", repo.display());
    };
    let head_path = git_dir.join("HEAD");
    let head_text = std::fs::read_to_string(&head_path)
        .with_context(|| format!("failed to read {}", head_path.display()))?;
    let trimmed = head_text.trim();

    let (head_oid, symbolic_ref, mut evidence) = if let Some(target) = trimmed.strip_prefix("ref:")
    {
        let ref_name = target.trim();
        let (oid, mut ref_evidence) = read_loose_ref(&git_dir, &common_dir, ref_name)?;
        let oid = if oid.is_some() {
            oid
        } else {
            let (packed_oid, packed_evidence) = read_packed_ref(&common_dir, ref_name)?;
            ref_evidence.extend_from_slice(&packed_evidence);
            packed_oid
        };
        (oid, Some(ref_name.to_string()), ref_evidence)
    } else if is_full_oid(trimmed) {
        (Some(trimmed.to_string()), None, Vec::new())
    } else {
        bail!("invalid HEAD content in {}: {trimmed}", head_path.display());
    };

    let mut fingerprint_input = Vec::with_capacity(head_text.len() + 1 + evidence.len());
    fingerprint_input.extend_from_slice(head_text.as_bytes());
    fingerprint_input.push(0);
    fingerprint_input.append(&mut evidence);
    let fingerprint = hash_fingerprint(&fingerprint_input);

    Ok(HeadIdentity {
        head_oid,
        symbolic_ref,
        fingerprint,
    })
}

fn hash_fingerprint(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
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
            .and_then(|s| s.strip_prefix("gitdir:").map(str::trim).map(PathBuf::from))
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

fn read_commit_range(repo: &Path, base_ref: &str, head_ref: &str) -> Result<Vec<ChangedFile>> {
    let range = format!("{base_ref}..{head_ref}");
    let out = run_git(repo, &["diff", "--name-status", "-z", &range])?;
    let mut files = parse_name_status_z(&out);

    let mut specs: Vec<String> = Vec::with_capacity(files.len() * 2);
    let mut targets: Vec<(usize, bool)> = Vec::with_capacity(files.len() * 2);

    for (idx, f) in files.iter().enumerate() {
        if f.status != FileStatus::Added {
            let p = f.before_path.as_deref().unwrap_or(&f.path);
            specs.push(format!("{base_ref}:{p}"));
            targets.push((idx, true));
        }
        if f.status != FileStatus::Deleted {
            specs.push(format!("{head_ref}:{}", f.path));
            targets.push((idx, false));
        }
    }

    let contents = git_show_batch(repo, &specs)?;
    for ((idx, is_before), content) in targets.into_iter().zip(contents) {
        if is_before {
            files[idx].before_content = content;
        } else {
            files[idx].after_content = content;
        }
    }

    Ok(files)
}

fn has_base_ref(repo: &Path, base_ref: &str) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", base_ref])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Reads working-tree changes relative to `base_ref` for only the requested repo-relative
/// paths. Returns the same path-level `ChangedFile` shapes as [`read_changed_files`] for
/// modified, added, deleted, and unchanged (omitted) paths.
pub fn read_working_tree_paths(
    repo: &Path,
    base_ref: &str,
    paths: &[String],
) -> Result<Vec<ChangedFile>> {
    let mut normalized = BTreeSet::new();
    for raw in paths {
        let rel = raw.replace('\\', "/");
        let rel = rel.trim_start_matches("./").trim_start_matches('/');
        if rel.is_empty()
            || Path::new(rel).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            continue;
        }
        normalized.insert(rel.to_string());
    }
    if normalized.is_empty() {
        return Ok(Vec::new());
    }

    if !has_base_ref(repo, base_ref) {
        let wanted: BTreeSet<String> = normalized.into_iter().collect();
        let all = read_working_tree(repo, base_ref)?;
        return Ok(all
            .into_iter()
            .filter(|file| wanted.contains(&file.path))
            .collect());
    }

    let specs: Vec<String> = normalized
        .iter()
        .map(|path| format!("{base_ref}:{path}"))
        .collect();
    let before_blobs = git_show_bytes_batch(repo, &specs)?;

    let mut files = Vec::new();
    for (path, before) in normalized.into_iter().zip(before_blobs) {
        let full = repo.join(&path);
        let is_file = std::fs::metadata(&full)
            .map(|meta| meta.is_file())
            .unwrap_or(false);
        let disk_bytes = if is_file {
            std::fs::read(&full).ok()
        } else {
            None
        };

        match (before, is_file) {
            (Some(before_bytes), true) => {
                if disk_bytes.as_deref() == Some(before_bytes.as_slice()) {
                    continue;
                }
                files.push(ChangedFile {
                    path,
                    before_path: None,
                    status: FileStatus::Modified,
                    before_content: String::from_utf8(before_bytes).ok(),
                    after_content: disk_bytes.and_then(|bytes| String::from_utf8(bytes).ok()),
                });
            }
            (Some(before_bytes), false) => {
                files.push(ChangedFile {
                    path,
                    before_path: None,
                    status: FileStatus::Deleted,
                    before_content: String::from_utf8(before_bytes).ok(),
                    after_content: None,
                });
            }
            (None, true) => {
                files.push(ChangedFile {
                    path,
                    before_path: None,
                    status: FileStatus::Added,
                    before_content: None,
                    after_content: disk_bytes.and_then(|bytes| String::from_utf8(bytes).ok()),
                });
            }
            (None, false) => {}
        }
    }
    Ok(files)
}

fn read_working_tree(repo: &Path, base_ref: &str) -> Result<Vec<ChangedFile>> {
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();

    // 1. Tracked diffs between base_ref and working tree (covers staged + unstaged)
    let has_base = has_base_ref(repo, base_ref);

    if has_base {
        let out = run_git(repo, &["diff", "--name-status", "-z", base_ref])?;
        let mut tracked = parse_name_status_z(&out);

        let mut specs: Vec<String> = Vec::with_capacity(tracked.len());
        let mut before_indices: Vec<usize> = Vec::with_capacity(tracked.len());
        for (idx, f) in tracked.iter().enumerate() {
            seen.insert(f.path.clone());
            if f.status != FileStatus::Added {
                let p = f.before_path.as_deref().unwrap_or(&f.path);
                specs.push(format!("{base_ref}:{p}"));
                before_indices.push(idx);
            }
        }

        let before_contents = git_show_batch(repo, &specs)?;
        for (idx, content) in before_indices.into_iter().zip(before_contents) {
            tracked[idx].before_content = content;
        }

        for mut f in tracked {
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
                let (Some(old_p), Some(new_p)) = (parts.next(), parts.next()) else {
                    break;
                };
                result.push(ChangedFile::new(
                    String::from_utf8_lossy(new_p).to_string(),
                    Some(String::from_utf8_lossy(old_p).to_string()),
                    FileStatus::Renamed,
                ));
            }
            _ => {
                let Some(p) = parts.next() else { break };
                let status = match code {
                    'A' => FileStatus::Added,
                    'D' => FileStatus::Deleted,
                    _ => FileStatus::Modified,
                };
                result.push(ChangedFile::new(
                    String::from_utf8_lossy(p).to_string(),
                    None,
                    status,
                ));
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

fn run_git_text(repo: &Path, args: &[&str]) -> Result<String> {
    let out = run_git(repo, args)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Lists working-tree changes, including untracked files, with their index/staged state.
pub fn git_status_files(repo: &Path) -> Result<Vec<GitStatusFile>> {
    let out = run_git(
        repo,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let mut entries = out
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty());
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        if entry.len() < 3 {
            continue;
        }
        let index_status = entry[0];
        let worktree_status = entry[1];
        // With -z, rename/copy entries are followed by a separate old-path field.
        let original_path =
            if matches!(index_status, b'R' | b'C') || matches!(worktree_status, b'R' | b'C') {
                entries
                    .next()
                    .map(|old| String::from_utf8_lossy(old).into_owned())
                    .filter(|old| !old.is_empty())
            } else {
                None
            };
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        if path.is_empty() {
            continue;
        }
        let staged = matches!(index_status, b'M' | b'A' | b'D' | b'R' | b'C' | b'T');
        files.push(GitStatusFile {
            path,
            staged,
            original_path,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Current branch metadata for the repository HEAD.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitBranchInfo {
    /// Short branch name, or `None` for detached HEAD.
    pub branch: Option<String>,
    pub detached: bool,
    pub head_oid: Option<String>,
    /// Upstream tracking branch (e.g. `origin/main`), when configured.
    pub upstream: Option<String>,
}

/// A remote-tracking branch split into its remote and branch components.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitRemoteBranch {
    pub remote: String,
    pub branch: String,
}

/// Local and remote-tracking branches for the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitBranchList {
    pub current: Option<String>,
    pub detached: bool,
    pub local: Vec<String>,
    pub remotes: Vec<GitRemoteBranch>,
}

fn list_refs_short(repo: &Path, pattern: &str) -> Result<Vec<String>> {
    let out = run_git(
        repo,
        &["for-each-ref", "--format=%(refname:short)", pattern],
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn list_remote_branches(repo: &Path) -> Result<Vec<GitRemoteBranch>> {
    let mut remotes = Vec::new();
    for short in list_refs_short(repo, "refs/remotes")? {
        if short.ends_with("/HEAD") {
            continue;
        }
        if let Some((remote, branch)) = short.split_once('/')
            && !remote.is_empty()
            && !branch.is_empty()
        {
            remotes.push(GitRemoteBranch {
                remote: remote.to_string(),
                branch: branch.to_string(),
            });
        }
    }
    Ok(remotes)
}

/// Reads the current branch name, detached state, HEAD OID, and upstream tracking branch.
pub fn branch_info(repo: &Path) -> Result<GitBranchInfo> {
    let identity = read_head_identity(repo)?;
    let branch = identity
        .symbolic_ref
        .as_deref()
        .map(|name| name.strip_prefix("refs/heads/").unwrap_or(name).to_string());
    let detached = identity.symbolic_ref.is_none();
    let upstream = if branch.is_some() {
        Command::new("git")
            .current_dir(repo)
            .args([
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|name| !name.is_empty())
    } else {
        None
    };
    Ok(GitBranchInfo {
        branch,
        detached,
        head_oid: identity.head_oid,
        upstream,
    })
}

/// Lists local branches and remote-tracking branches alongside the current branch.
pub fn list_branches(repo: &Path) -> Result<GitBranchList> {
    let info = branch_info(repo)?;
    let local = list_refs_short(repo, "refs/heads")?;
    let remotes = list_remote_branches(repo)?;
    Ok(GitBranchList {
        current: info.branch,
        detached: info.detached,
        local,
        remotes,
    })
}

/// Switches to an existing local branch.
pub fn switch_branch(repo: &Path, branch: &str) -> Result<String> {
    let branch = branch.trim();
    if branch.is_empty() {
        bail!("branch name is required");
    }
    let local = list_refs_short(repo, "refs/heads")?;
    if !local.iter().any(|candidate| candidate == branch) {
        bail!("branch not found: {branch}");
    }
    run_git_text(repo, &["switch", branch])
}

/// Validates that the current branch can be pulled and returns its upstream tracking branch.
pub fn pull_preflight(repo: &Path) -> Result<String> {
    let info = branch_info(repo)?;
    if info.detached {
        bail!("cannot pull on detached HEAD");
    }
    let Some(upstream) = info.upstream else {
        bail!("current branch has no upstream configured");
    };
    Ok(upstream)
}

/// Validates that `remote`/`branch` names an existing remote-tracking branch and that
/// the current HEAD is attached to a branch.
pub fn pull_branch_preflight(repo: &Path, remote: &str, branch: &str) -> Result<(String, String)> {
    let info = branch_info(repo)?;
    if info.detached {
        bail!("cannot pull into detached HEAD");
    }
    let remote = remote.trim();
    let branch = branch.trim();
    if remote.is_empty() || branch.is_empty() {
        bail!("remote and branch are required");
    }
    let remotes = list_remote_branches(repo)?;
    if !remotes
        .iter()
        .any(|candidate| candidate.remote == remote && candidate.branch == branch)
    {
        bail!("remote branch not found: {remote}/{branch}");
    }
    Ok((remote.to_string(), branch.to_string()))
}

fn normalize_stage_paths(paths: &[String]) -> Result<Vec<String>> {
    let mut normalized = BTreeSet::new();
    for raw in paths {
        let rel = raw.replace('\\', "/");
        if rel.is_empty()
            || rel == ".git"
            || rel.starts_with(".git/")
            || Path::new(&rel).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            bail!("invalid repo-relative path: {raw}");
        }
        normalized.insert(rel);
    }
    if normalized.is_empty() {
        bail!("no files selected");
    }
    Ok(normalized.into_iter().collect())
}

/// Stages or unstages the requested repo-relative paths and returns the refreshed status.
pub fn stage_paths(repo: &Path, paths: &[String], stage: bool) -> Result<Vec<GitStatusFile>> {
    let mut paths = normalize_stage_paths(paths)?;
    if !stage {
        // Unstaging a rename/copy must also reset its old path, otherwise git leaves
        // the old path's deletion staged while the new path becomes untracked.
        let status = git_status_files(repo)?;
        let mut extra_paths = Vec::new();
        for path in &paths {
            if let Some(original) = status
                .iter()
                .find(|file| file.path == *path)
                .and_then(|file| file.original_path.as_deref())
            {
                let original = original.to_string();
                if !paths.iter().any(|path| path == &original) && !extra_paths.contains(&original) {
                    extra_paths.push(original);
                }
            }
        }
        paths.extend(extra_paths);
    }
    let mut args: Vec<&str> = Vec::with_capacity(paths.len() + 4);
    if stage {
        args.extend(["add", "-A", "--"]);
    } else if has_base_ref(repo, "HEAD") {
        args.extend(["reset", "-q", "--"]);
    } else {
        args.extend(["rm", "--cached", "-r", "-q", "--ignore-unmatch", "--"]);
    }
    args.extend(paths.iter().map(String::as_str));
    run_git(repo, &args)?;
    git_status_files(repo)
}

pub fn stash_push(repo: &Path) -> Result<String> {
    run_git_text(repo, &["stash"])
}

pub fn stash_apply(repo: &Path) -> Result<String> {
    run_git_text(repo, &["stash", "apply"])
}

pub fn commit(repo: &Path, message: &str) -> Result<String> {
    if message.trim().is_empty() {
        bail!("commit message is required");
    }
    run_git_text(repo, &["commit", "-m", message])
}

fn git_show_bytes_optional(repo: &Path, rev: &str, path: &str) -> Result<Option<Vec<u8>>> {
    let spec = format!("{rev}:{path}");
    let output = Command::new("git")
        .current_dir(repo)
        .args(["show", &spec])
        .output()
        .with_context(|| format!("failed to execute git show {spec}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(output.stdout))
}

/// Reads multiple `<rev>:<path>` blobs in a single `git cat-file --batch` invocation,
/// returning raw bytes (`None` for missing/non-blob entries).
fn git_show_bytes_batch(repo: &Path, specs: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }

    // Fall back to individual `git show` only if a spec contains a literal newline/CR
    // (which would break line-delimited `--batch` input).
    if specs.iter().any(|s| s.contains('\n') || s.contains('\r')) {
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            if let Some((rev, path)) = spec.split_once(':') {
                results.push(git_show_bytes_optional(repo, rev, path)?);
            } else {
                results.push(None);
            }
        }
        return Ok(results);
    }

    let mut child = Command::new("git")
        .current_dir(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to spawn git cat-file --batch")?;

    let stdin = child
        .stdin
        .take()
        .context("failed to open stdin for git cat-file --batch")?;
    let stdout = child
        .stdout
        .take()
        .context("failed to open stdout for git cat-file --batch")?;

    let read_res: Result<Vec<Option<Vec<u8>>>> = std::thread::scope(|s| {
        let writer_handle = s.spawn(move || -> std::io::Result<()> {
            let mut writer = BufWriter::new(stdin);
            for spec in specs {
                writer.write_all(spec.as_bytes())?;
                writer.write_all(b"\n")?;
            }
            writer.flush()
        });

        let mut reader = BufReader::new(stdout);
        let mut results = Vec::with_capacity(specs.len());
        let mut header = String::new();

        for _ in 0..specs.len() {
            header.clear();
            let n = reader.read_line(&mut header)?;
            if n == 0 {
                break;
            }
            let line = header.trim_end_matches(['\r', '\n']);
            let parts: Vec<&str> = line.split_whitespace().collect();
            let parsed_header = if parts.len() == 3
                && matches!(parts[1], "blob" | "tree" | "commit" | "tag")
                && parts[0].bytes().all(|b| b.is_ascii_hexdigit())
            {
                parts[2].parse::<usize>().ok().map(|size| (parts[1], size))
            } else {
                None
            };

            match parsed_header {
                Some((obj_type, size)) => {
                    let mut buf = vec![0u8; size];
                    reader.read_exact(&mut buf)?;
                    let mut trailing_nl = [0u8; 1];
                    let _ = reader.read_exact(&mut trailing_nl);
                    if obj_type == "blob" {
                        results.push(Some(buf));
                    } else {
                        results.push(None);
                    }
                }
                None => {
                    results.push(None);
                }
            }
        }

        let _ = writer_handle.join();
        results.resize(specs.len(), None);
        Ok(results)
    });

    let _ = child.wait();
    read_res
}

/// Reads multiple `<rev>:<path>` blobs in a single `git cat-file --batch` invocation,
/// avoiding N sequential `git show` subprocess spawns on large diffs.
fn git_show_batch(repo: &Path, specs: &[String]) -> Result<Vec<Option<String>>> {
    Ok(git_show_bytes_batch(repo, specs)?
        .into_iter()
        .map(|bytes| bytes.and_then(|bytes| String::from_utf8(bytes).ok()))
        .collect())
}

fn read_disk_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    String::from_utf8(bytes).ok()
}

const MAX_CONTEXT_LINES: usize = 2000;

/// Reads a 1-based inclusive line range `[start_line, end_line]` from a repo-relative file.
/// When `git_ref` is `Some(r)` (and not `"working-tree"`), reads from `git show <r>:<file>`;
/// otherwise reads directly from the working tree.
pub fn read_file_lines(
    repo: &Path,
    file: &str,
    start_line: usize,
    end_line: usize,
    git_ref: Option<&str>,
) -> Result<Vec<String>> {
    if file.is_empty() {
        bail!("file path cannot be empty");
    }
    let rel = Path::new(file);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        bail!("invalid relative file path: {file}");
    }

    let start = start_line.max(1);
    if end_line < start {
        return Ok(Vec::new());
    }
    let count = (end_line - start + 1).min(MAX_CONTEXT_LINES);

    let bytes = match git_ref.filter(|r| !r.is_empty() && *r != "working-tree") {
        Some("HEAD") => git_show_bytes_optional(repo, "HEAD", file)?
            .ok_or_else(|| anyhow::anyhow!("file not found at HEAD:{file}"))?,
        Some(other) => {
            bail!(
                "unsupported ref `{other}` for file-lines; only current working tree or HEAD is supported"
            );
        }
        None => {
            let full = repo.join(rel);
            let canonical_repo = std::fs::canonicalize(repo)
                .with_context(|| format!("failed to resolve repo path {}", repo.display()))?;
            let canonical_file =
                std::fs::canonicalize(&full).with_context(|| format!("file not found: {file}"))?;
            if !canonical_file.starts_with(&canonical_repo) {
                bail!("file path escapes repository: {file}");
            }
            std::fs::read(&canonical_file).with_context(|| format!("failed to read {file}"))?
        }
    };
    let content = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("cannot display binary or non-UTF-8 file: {file}"))?;

    let lines = content
        .lines()
        .skip(start - 1)
        .take(count)
        .map(str::to_string)
        .collect();
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_file_lines_serves_current_worktree_and_head_for_unsupported_files() {
        let dir =
            std::env::temp_dir().join(format!("topo_code_file_lines_head_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topo-code.dev"][..],
            &["config", "user.name", "Topo Code Test"][..],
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
        std::fs::write(dir.join("notes.txt"), "head1\nhead2\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(dir.join("notes.txt"), "work1\nwork2\n").unwrap();

        assert_eq!(
            read_file_lines(&dir, "notes.txt", 1, 2, None).unwrap(),
            vec!["work1", "work2"]
        );
        assert_eq!(
            read_file_lines(&dir, "notes.txt", 1, 2, Some("HEAD")).unwrap(),
            vec!["head1", "head2"]
        );
        assert!(read_file_lines(&dir, "notes.txt", 1, 2, Some("HEAD~1")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_lines_rejects_binary_paths() {
        let dir =
            std::env::temp_dir().join(format!("topo_code_file_lines_bin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();

        let err = read_file_lines(&dir, "bin.dat", 1, 2, None).unwrap_err();
        assert!(err.to_string().contains("binary or non-UTF-8"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_lines_slices_1_based_inclusive_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!("topo_code_file_lines_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sample.ts"), "line1\nline2\nline3\nline4\nline5\n").unwrap();

        let lines = read_file_lines(&dir, "sample.ts", 2, 4, None).unwrap();
        assert_eq!(lines, vec!["line2", "line3", "line4"]);

        assert!(read_file_lines(&dir, "../etc/passwd", 1, 2, None).is_err());
        assert!(read_file_lines(&dir, "/etc/passwd", 1, 2, None).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_show_batch_reads_multiple_blobs_and_handles_missing_and_binary() {
        let dir = std::env::temp_dir().join(format!("topo_code_git_batch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub dir")).unwrap();

        for args in [
            &["init"][..],
            &["config", "user.email", "test@topo-code.dev"][..],
            &["config", "user.name", "Topo Code Test"][..],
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

        std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        std::fs::write(dir.join("sub dir/b file.txt"), "with spaces").unwrap();
        std::fs::write(dir.join("bin.dat"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let specs = vec![
            "HEAD:a.txt".to_string(),
            "HEAD:does_not_exist.txt".to_string(),
            "HEAD:sub dir/b file.txt".to_string(),
            "HEAD:bin.dat".to_string(),
        ];
        let res = git_show_batch(&dir, &specs).unwrap();
        assert_eq!(
            res,
            vec![
                Some("hello\nworld\n".to_string()),
                None,
                Some("with spaces".to_string()),
                None,
            ]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_working_tree_paths_matches_path_scoped_statuses() {
        let repo = init_git_repo("paths");
        std::fs::write(repo.join("a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(repo.join("b.ts"), "export const b = 1;\n").unwrap();
        std::fs::write(repo.join("c.ts"), "export const c = 1;\n").unwrap();
        std::fs::write(repo.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "init"]));

        std::fs::write(repo.join("a.ts"), "export const a = 2;\n").unwrap();
        std::fs::write(repo.join("new.ts"), "export const fresh = 1;\n").unwrap();
        std::fs::remove_file(repo.join("c.ts")).unwrap();
        std::fs::write(repo.join("bin.dat"), [0xff, 0x01]).unwrap();

        let files = read_working_tree_paths(
            &repo,
            "HEAD",
            &[
                "a.ts".to_string(),
                "b.ts".to_string(),
                "c.ts".to_string(),
                "new.ts".to_string(),
                "missing.ts".to_string(),
                "bin.dat".to_string(),
            ],
        )
        .unwrap();
        let by_path: std::collections::HashMap<&str, &ChangedFile> = files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect();
        assert_eq!(by_path.len(), 4);
        assert_eq!(by_path["a.ts"].status, FileStatus::Modified);
        assert_eq!(
            by_path["a.ts"].before_content.as_deref(),
            Some("export const a = 1;\n")
        );
        assert_eq!(
            by_path["a.ts"].after_content.as_deref(),
            Some("export const a = 2;\n")
        );
        assert_eq!(by_path["new.ts"].status, FileStatus::Added);
        assert_eq!(by_path["c.ts"].status, FileStatus::Deleted);
        assert_eq!(by_path["bin.dat"].status, FileStatus::Modified);
        assert!(by_path["bin.dat"].before_content.is_none());
        assert!(!by_path.contains_key("b.ts"));
        assert!(!by_path.contains_key("missing.ts"));

        // Reverting a path to HEAD omits it from the path-scoped result.
        std::fs::write(repo.join("a.ts"), "export const a = 1;\n").unwrap();
        let reverted = read_working_tree_paths(&repo, "HEAD", &["a.ts".to_string()]).unwrap();
        assert!(reverted.is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn init_git_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "topo_code_head_identity_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topo-code.dev"][..],
            &["config", "user.name", "Topo Code Test"][..],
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

    fn git_ok(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[test]
    fn head_identity_tracks_unborn_commits_branches_detached_packed_and_worktrees() {
        let repo = init_git_repo("main");
        let unborn = read_head_identity(&repo).unwrap();
        assert!(unborn.head_oid.is_none());
        assert!(
            unborn
                .symbolic_ref
                .as_deref()
                .unwrap()
                .starts_with("refs/heads/")
        );

        std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "c1"]));
        let c1 = read_head_identity(&repo).unwrap();
        assert!(c1.head_oid.is_some());
        assert_ne!(c1.fingerprint, unborn.fingerprint);

        std::fs::write(repo.join("a.txt"), "v2\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "c2"]));
        let c2 = read_head_identity(&repo).unwrap();
        assert_ne!(c2.head_oid, c1.head_oid);
        assert_ne!(c2.fingerprint, c1.fingerprint);

        // Packed refs resolution still works after loose ref files are removed.
        assert!(git_ok(&repo, &["checkout", "-b", "feature"]));
        let feature = read_head_identity(&repo).unwrap();
        assert_eq!(feature.symbolic_ref.as_deref(), Some("refs/heads/feature"));
        let _ = git_ok(&repo, &["pack-refs", "--all"]);
        let packed = read_head_identity(&repo).unwrap();
        assert_eq!(packed.head_oid, feature.head_oid);
        assert_eq!(packed.symbolic_ref, feature.symbolic_ref);

        // Detached HEAD is detected from the raw OID in HEAD.
        assert!(git_ok(&repo, &["checkout", "--detach", "HEAD"]));
        let detached = read_head_identity(&repo).unwrap();
        assert!(detached.symbolic_ref.is_none());
        assert_eq!(detached.head_oid, packed.head_oid);
        assert_ne!(detached.fingerprint, packed.fingerprint);

        // Linked worktree HEAD lives in the per-worktree gitdir while refs live in commondir.
        let wt = repo.join("wt");
        let orig_branch = unborn
            .symbolic_ref
            .as_deref()
            .unwrap()
            .strip_prefix("refs/heads/")
            .unwrap()
            .to_string();
        assert!(git_ok(&repo, &["checkout", &orig_branch]));
        assert!(git_ok(
            &repo,
            &[
                "worktree",
                "add",
                wt.to_string_lossy().as_ref(),
                "-b",
                "wtbranch"
            ]
        ));
        let (git_dir, common_dir) = resolve_git_layout(&wt);
        assert!(git_dir.unwrap() != common_dir.unwrap());
        let wt_id = read_head_identity(&wt).unwrap();
        assert_eq!(wt_id.symbolic_ref.as_deref(), Some("refs/heads/wtbranch"));
        assert!(wt_id.head_oid.is_some());
        std::fs::write(wt.join("a.txt"), "wt-v3\n").unwrap();
        assert!(git_ok(&wt, &["add", "-A"]));
        assert!(git_ok(&wt, &["commit", "-m", "wt commit"]));
        let wt_id2 = read_head_identity(&wt).unwrap();
        assert_ne!(wt_id2.head_oid, wt_id.head_oid);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn reftable_repos_use_git_fallback_and_are_detected() {
        let repo = init_git_repo("reftable");
        let supported = Command::new("git")
            .current_dir(&repo)
            .args(["init", "--ref-format=reftable"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(git_ok(
            &repo,
            &["config", "user.email", "test@topo-code.dev"]
        ));
        assert!(git_ok(&repo, &["config", "user.name", "Topo Code Test"]));
        if !supported {
            // Older git cannot create reftable repos in this environment; detection still works
            // when the reftable metadata directory exists.
            std::fs::create_dir_all(repo.join(".git/reftable")).unwrap();
            assert!(is_reftable_repo(&repo));
            let _ = std::fs::remove_dir_all(&repo);
            return;
        }
        assert!(is_reftable_repo(&repo));
        let unborn = read_head_identity(&repo).unwrap();
        assert!(unborn.head_oid.is_none());
        std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "c1"]));
        let c1 = read_head_identity(&repo).unwrap();
        assert!(c1.head_oid.is_some());
        assert_ne!(c1.fingerprint, unborn.fingerprint);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn status_stage_stash_and_commit_round_trip() {
        let repo = init_git_repo("git_actions");
        assert!(git_ok(
            &repo,
            &["config", "user.email", "test@topo-code.dev"]
        ));
        assert!(git_ok(&repo, &["config", "user.name", "Topo Code Test"]));
        std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "init"]));

        std::fs::write(repo.join("a.txt"), "v2\n").unwrap();
        std::fs::write(repo.join("untracked.txt"), "new\n").unwrap();
        let status = git_status_files(&repo).unwrap();
        assert_eq!(
            status,
            vec![
                GitStatusFile {
                    path: "a.txt".to_string(),
                    staged: false,
                    original_path: None,
                },
                GitStatusFile {
                    path: "untracked.txt".to_string(),
                    staged: false,
                    original_path: None,
                },
            ]
        );

        let status = stage_paths(&repo, &["a.txt".to_string()], true).unwrap();
        assert!(
            status
                .iter()
                .any(|file| file.path == "a.txt" && file.staged)
        );
        assert!(
            status
                .iter()
                .any(|file| file.path == "untracked.txt" && !file.staged)
        );

        let status = stage_paths(
            &repo,
            &["a.txt".to_string(), "untracked.txt".to_string()],
            true,
        )
        .unwrap();
        assert!(status.iter().all(|file| file.staged));

        let status = stage_paths(&repo, &["a.txt".to_string()], false).unwrap();
        assert!(
            status
                .iter()
                .any(|file| file.path == "a.txt" && !file.staged)
        );
        assert!(stage_paths(&repo, &["a.txt".to_string()], true).is_ok());

        assert!(commit(&repo, "   ").is_err());
        assert!(commit(&repo, "update files").is_ok());
        assert!(git_status_files(&repo).unwrap().is_empty());

        std::fs::write(repo.join("a.txt"), "v3\n").unwrap();
        assert!(stash_push(&repo).is_ok());
        assert!(git_status_files(&repo).unwrap().is_empty());
        assert!(stash_apply(&repo).is_ok());
        assert!(
            git_status_files(&repo)
                .unwrap()
                .iter()
                .any(|file| file.path == "a.txt")
        );

        assert!(stage_paths(&repo, &["../outside.txt".to_string()], true).is_err());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn branch_info_list_switch_and_pull_preflight() {
        let repo = init_git_repo("git_branches");
        assert!(git_ok(
            &repo,
            &["config", "user.email", "test@topo-code.dev"]
        ));
        assert!(git_ok(&repo, &["config", "user.name", "Topo Code Test"]));
        std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "init"]));

        let info = branch_info(&repo).unwrap();
        let current = info.branch.clone().expect("expected attached branch");
        assert!(!info.detached);
        assert!(info.head_oid.is_some());
        assert!(info.upstream.is_none());
        assert!(pull_preflight(&repo).is_err());

        assert!(git_ok(&repo, &["branch", "feature"]));
        let branches = list_branches(&repo).unwrap();
        assert_eq!(branches.current.as_deref(), Some(current.as_str()));
        assert!(!branches.detached);
        assert!(branches.local.contains(&"feature".to_string()));
        assert!(branches.remotes.is_empty());

        assert!(switch_branch(&repo, "feature").is_ok());
        assert_eq!(
            branch_info(&repo).unwrap().branch.as_deref(),
            Some("feature")
        );
        assert!(switch_branch(&repo, &current).is_ok());
        assert_eq!(
            branch_info(&repo).unwrap().branch.as_deref(),
            Some(current.as_str())
        );
        assert!(switch_branch(&repo, "missing").is_err());
        assert!(switch_branch(&repo, "--help").is_err());

        // Remote-tracking refs are listed and validated without contacting a remote.
        assert!(git_ok(&repo, &["remote", "add", "origin", "."]));
        assert!(git_ok(
            &repo,
            &["update-ref", "refs/remotes/origin/main", "HEAD"]
        ));
        let branches = list_branches(&repo).unwrap();
        assert!(
            branches
                .remotes
                .iter()
                .any(|branch| branch.remote == "origin" && branch.branch == "main")
        );
        assert!(pull_branch_preflight(&repo, "origin", "main").is_ok());
        assert!(pull_branch_preflight(&repo, "origin", "missing").is_err());
        assert!(pull_branch_preflight(&repo, "upstream", "main").is_err());

        assert!(git_ok(&repo, &["branch", "--set-upstream-to=origin/main"]));
        assert_eq!(pull_preflight(&repo).unwrap(), "origin/main");

        assert!(git_ok(&repo, &["checkout", "--detach", "HEAD"]));
        let detached = branch_info(&repo).unwrap();
        assert!(detached.detached);
        assert!(detached.branch.is_none());
        assert!(pull_preflight(&repo).is_err());
        assert!(pull_branch_preflight(&repo, "origin", "main").is_err());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn unstaging_rename_resets_old_and_new_paths() {
        let repo = init_git_repo("git_actions_rename");
        assert!(git_ok(
            &repo,
            &["config", "user.email", "test@topo-code.dev"]
        ));
        assert!(git_ok(&repo, &["config", "user.name", "Topo Code Test"]));
        std::fs::write(repo.join("old.txt"), "v1\n").unwrap();
        assert!(git_ok(&repo, &["add", "-A"]));
        assert!(git_ok(&repo, &["commit", "-m", "init"]));
        assert!(git_ok(&repo, &["mv", "old.txt", "new.txt"]));

        let status = git_status_files(&repo).unwrap();
        assert_eq!(
            status,
            vec![GitStatusFile {
                path: "new.txt".to_string(),
                staged: true,
                original_path: Some("old.txt".to_string()),
            }]
        );

        let status = stage_paths(&repo, &["new.txt".to_string()], false).unwrap();
        assert!(status.iter().all(|file| !file.staged));
        let _ = std::fs::remove_dir_all(&repo);
    }
}
