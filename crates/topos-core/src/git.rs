use crate::boundary::{FileClassifier, MAX_INDEX_FILE_BYTES};
use crate::lang::LanguageId;
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path};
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
    let files = match head_ref {
        Some(head) => read_commit_range(repo, base_ref, head)?,
        None => read_working_tree(repo, base_ref)?,
    };
    let classifier = FileClassifier::new(repo);
    Ok(files
        .into_iter()
        .filter(|cf| changed_file_is_supported(repo, &classifier, cf))
        .collect())
}

fn changed_file_is_supported(
    repo: &Path,
    classifier: &FileClassifier,
    cf: &ChangedFile,
) -> bool {
    if cf.status == FileStatus::Deleted {
        let path = cf.before_path.as_deref().unwrap_or(&cf.path);
        if LanguageId::from_path(path).is_none() || classifier.is_indexed_ignored(path) {
            return false;
        }
        match cf.before_content.as_deref() {
            Some(text) => text.len() as u64 <= MAX_INDEX_FILE_BYTES,
            // Undecodable fields still belong to a supported-language file and degrade to a
            // file-level decode-error entry.
            None => true,
        }
    } else {
        let path = &cf.path;
        if LanguageId::from_path(path).is_none() || classifier.is_indexed_ignored(path) {
            return false;
        }
        match cf.after_content.as_deref() {
            Some(text) => text.len() as u64 <= MAX_INDEX_FILE_BYTES,
            None => std::fs::metadata(repo.join(path))
                .map(|meta| meta.is_file() && meta.len() <= MAX_INDEX_FILE_BYTES)
                .unwrap_or(true),
        }
    }
}

/// Resolves a ref name (or abbreviated SHA) to its canonical commit SHA.
/// Returns `None` if `r` does not resolve to a commit (e.g. an unborn branch).
pub fn resolve_sha(repo: &Path, r: &str) -> Option<String> {
    let out = run_git(
        repo,
        &["rev-parse", "--verify", "--quiet", &format!("{r}^{{commit}}")],
    )
    .ok()?;
    let s = String::from_utf8_lossy(&out).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Resolves a `(base_ref, head_ref)` pair to content-addressed SHAs for delta caching.
/// `head_ref == None` denotes the working tree, whose SHA is not resolvable; returns
/// `head_sha = None` in that case (staleness is instead tracked by the index file stamps).
pub fn resolve_delta_key(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Option<(String, Option<String>)> {
    let base_sha = resolve_sha(repo, base_ref)?;
    let head_sha = match head_ref {
        Some(h) => Some(resolve_sha(repo, h)?),
        None => None,
    };
    Some((base_sha, head_sha))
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

fn git_show_optional(repo: &Path, rev: &str, path: &str) -> Result<Option<String>> {
    let Some(bytes) = git_show_bytes_optional(repo, rev, path)? else {
        return Ok(None);
    };
    Ok(String::from_utf8(bytes).ok())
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
/// avoiding N sequential `git show` subprocess spawns on large diffs.
fn git_show_batch(repo: &Path, specs: &[String]) -> Result<Vec<Option<String>>> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }

    // Fall back to individual `git show` only if a spec contains a literal newline/CR
    // (which would break line-delimited `--batch` input).
    if specs.iter().any(|s| s.contains('\n') || s.contains('\r')) {
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            if let Some((rev, path)) = spec.split_once(':') {
                results.push(git_show_optional(repo, rev, path)?);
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

    let read_res: Result<Vec<Option<String>>> = std::thread::scope(|s| {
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
                        results.push(String::from_utf8(buf).ok());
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
        || rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        bail!("invalid relative file path: {file}");
    }

    let start = start_line.max(1);
    if end_line < start {
        return Ok(Vec::new());
    }
    let count = (end_line - start + 1).min(MAX_CONTEXT_LINES);

    let classifier = FileClassifier::new(repo);
    if classifier.is_agent_hidden(file) {
        bail!("path is hidden by .topoagentignore: {file}");
    }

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
            let canonical_file = std::fs::canonicalize(&full)
                .with_context(|| format!("file not found: {file}"))?;
            if !canonical_file.starts_with(&canonical_repo) {
                bail!("file path escapes repository: {file}");
            }
            std::fs::read(&canonical_file)
                .with_context(|| format!("failed to read {file}"))?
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
    fn read_changed_files_filters_to_supported_non_ignored_files() {
        let dir = std::env::temp_dir().join(format!("topos_changed_filter_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topos.dev"][..],
            &["config", "user.name", "Topos Test"][..],
        ] {
            assert!(Command::new("git").current_dir(&dir).args(args).status().unwrap().success());
        }
        std::fs::write(dir.join("src/keep.ts"), "export const keep = 1;\n").unwrap();
        std::fs::write(dir.join("package.json"), "{\"version\":\"1.0.0\"}\n").unwrap();
        std::fs::write(dir.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(dir.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();
        std::fs::write(dir.join(".topoindexignore"), "src/ignored.ts\n").unwrap();
        std::fs::write(dir.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
        assert!(Command::new("git").current_dir(&dir).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&dir).args(["commit", "-m", "init"]).status().unwrap().success());

        std::fs::write(dir.join("src/keep.ts"), "export const keep = 2;\n").unwrap();
        std::fs::write(dir.join("package.json"), "{\"version\":\"1.0.1\"}\n").unwrap();
        std::fs::write(dir.join("src/ignored.ts"), "export const ignored = 2;\n").unwrap();
        std::fs::write(dir.join("src/hidden.ts"), "export const hidden = 2;\n").unwrap();
        std::fs::write(dir.join("src/new.ts"), "export const fresh = 1;\n").unwrap();

        let changed = read_changed_files(&dir, "HEAD", None).unwrap();
        let paths: Vec<&str> = changed.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"src/keep.ts"));
        assert!(paths.contains(&"src/new.ts"));
        assert!(!paths.contains(&"package.json"));
        assert!(!paths.contains(&"src/ignored.ts"));
        assert!(!paths.contains(&"src/hidden.ts"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_lines_serves_current_worktree_and_head_for_unsupported_files() {
        let dir = std::env::temp_dir().join(format!("topos_file_lines_head_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topos.dev"][..],
            &["config", "user.name", "Topos Test"][..],
        ] {
            assert!(Command::new("git").current_dir(&dir).args(args).status().unwrap().success());
        }
        std::fs::write(dir.join("notes.txt"), "head1\nhead2\n").unwrap();
        assert!(Command::new("git").current_dir(&dir).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&dir).args(["commit", "-m", "init"]).status().unwrap().success());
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
    fn read_file_lines_rejects_binary_and_agent_hidden_paths() {
        let dir = std::env::temp_dir().join(format!("topos_file_lines_bin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(dir.join("secret.ts"), "export const secret = 1;\n").unwrap();
        std::fs::write(dir.join(".topoagentignore"), "secret.ts\n").unwrap();

        let err = read_file_lines(&dir, "bin.dat", 1, 2, None).unwrap_err();
        assert!(err.to_string().contains("binary or non-UTF-8"));
        let err = read_file_lines(&dir, "secret.ts", 1, 2, None).unwrap_err();
        assert!(err.to_string().contains(".topoagentignore"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_lines_slices_1_based_inclusive_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!("topos_file_lines_{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("topos_git_batch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub dir")).unwrap();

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
    fn resolve_delta_key_content_addresses_refs_and_handles_worktree() {
        let dir = std::env::temp_dir().join(format!("topos_resolve_key_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for args in [
            &["init"][..],
            &["config", "user.email", "test@topos.dev"][..],
            &["config", "user.name", "Topos Test"][..],
        ] {
            assert!(Command::new("git").current_dir(&dir).args(args).status().unwrap().success());
        }

        std::fs::write(dir.join("a.txt"), "v1\n").unwrap();
        assert!(Command::new("git").current_dir(&dir).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&dir).args(["commit", "-m", "c1"]).status().unwrap().success());

        // base_ref resolves; head_ref=None means working tree (head_sha None).
        let base_sha = resolve_sha(&dir, "HEAD").unwrap();
        let (b, h) = resolve_delta_key(&dir, "HEAD", None).unwrap();
        assert_eq!(b, base_sha);
        assert!(h.is_none());

        // A subsequent commit changes HEAD, so the key differs.
        std::fs::write(dir.join("a.txt"), "v2\n").unwrap();
        assert!(Command::new("git").current_dir(&dir).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&dir).args(["commit", "-m", "c2"]).status().unwrap().success());
        let base_sha2 = resolve_sha(&dir, "HEAD").unwrap();
        assert_ne!(base_sha, base_sha2);

        // Commit range key preserves both SHAs; base resolves to HEAD~1, head to HEAD.
        let (b2, h2) = resolve_delta_key(&dir, "HEAD~1", Some("HEAD")).unwrap();
        assert_eq!(b2, base_sha); // HEAD~1 == c1
        assert_eq!(h2.as_deref(), Some(base_sha2.as_str())); // HEAD == c2
        assert_ne!(b2, base_sha2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
