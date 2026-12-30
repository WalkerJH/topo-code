use anyhow::Result;
use code_analysis::boundary::{FileClassifier, MAX_INDEX_FILE_BYTES};
use code_analysis::lang::LanguageId;
use repo_git::{ChangedFile, FileStatus};
use std::path::Path;

/// Reads changed files between `base_ref` and `head_ref` and filters to non-ignored
/// files. Supported-language files must also fit within the index size limit; unsupported
/// files pass through so they can be emitted as raw `FileDiff` entries.
/// When `head_ref` is `None`, compares `base_ref` against the working tree,
/// including staged, unstaged, and untracked (non-gitignored) files.
pub fn read_changed_files(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Result<Vec<ChangedFile>> {
    let files = repo_git::read_changed_files(repo, base_ref, head_ref)?;
    Ok(filter_changed_files(repo, files))
}

/// Applies the same non-ignored file filtering used by [`read_changed_files`] to
/// path-scoped `ChangedFile` reads.
pub fn filter_changed_files(repo: &Path, files: Vec<ChangedFile>) -> Vec<ChangedFile> {
    let classifier = FileClassifier::new(repo);
    files
        .into_iter()
        .filter(|cf| changed_file_is_included(repo, &classifier, cf))
        .collect()
}

fn changed_file_is_included(repo: &Path, classifier: &FileClassifier, cf: &ChangedFile) -> bool {
    if cf.status == FileStatus::Deleted {
        let path = cf.before_path.as_deref().unwrap_or(&cf.path);
        if classifier.is_indexed_ignored(path) {
            return false;
        }
        if LanguageId::from_path(path).is_none() {
            return true;
        }
        match cf.before_content.as_deref() {
            Some(text) => text.len() as u64 <= MAX_INDEX_FILE_BYTES,
            // Undecodable fields still belong to a supported-language file and degrade to a
            // file-level decode-error entry.
            None => true,
        }
    } else {
        let path = &cf.path;
        if classifier.is_indexed_ignored(path) {
            return false;
        }
        let is_supported = LanguageId::from_path(path).is_some();
        match cf.after_content.as_deref() {
            Some(text) => !is_supported || text.len() as u64 <= MAX_INDEX_FILE_BYTES,
            None => std::fs::metadata(repo.join(path))
                .map(|meta| meta.is_file() && (!is_supported || meta.len() <= MAX_INDEX_FILE_BYTES))
                .unwrap_or(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn read_changed_files_keeps_unsupported_and_filters_ignored_files() {
        let dir =
            std::env::temp_dir().join(format!("topo_code_changed_filter_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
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
        std::fs::write(dir.join("src/keep.ts"), "export const keep = 1;\n").unwrap();
        std::fs::write(dir.join("package.json"), "{\"version\":\"1.0.0\"}\n").unwrap();
        std::fs::write(dir.join("src/styles.css"), ".a { color: red; }\n").unwrap();
        std::fs::write(dir.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(dir.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();
        std::fs::write(dir.join("src/ignored.css"), ".b { color: red; }\n").unwrap();
        std::fs::write(
            dir.join(".topoindexignore"),
            "src/ignored.ts\nsrc/ignored.css\n",
        )
        .unwrap();
        std::fs::write(dir.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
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

        std::fs::write(dir.join("src/keep.ts"), "export const keep = 2;\n").unwrap();
        std::fs::write(dir.join("package.json"), "{\"version\":\"1.0.1\"}\n").unwrap();
        std::fs::write(dir.join("src/styles.css"), ".a { color: blue; }\n").unwrap();
        std::fs::write(dir.join("src/ignored.ts"), "export const ignored = 2;\n").unwrap();
        std::fs::write(dir.join("src/hidden.ts"), "export const hidden = 2;\n").unwrap();
        std::fs::write(dir.join("src/ignored.css"), ".b { color: blue; }\n").unwrap();
        std::fs::write(dir.join("src/new.ts"), "export const fresh = 1;\n").unwrap();

        let changed = read_changed_files(&dir, "HEAD", None).unwrap();
        let paths: Vec<&str> = changed.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"src/keep.ts"));
        assert!(paths.contains(&"src/new.ts"));
        assert!(paths.contains(&"package.json"));
        assert!(paths.contains(&"src/styles.css"));
        assert!(!paths.contains(&"src/ignored.ts"));
        assert!(!paths.contains(&"src/hidden.ts"));
        assert!(!paths.contains(&"src/ignored.css"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
