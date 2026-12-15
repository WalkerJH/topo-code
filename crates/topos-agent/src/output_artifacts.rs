use anyhow::{Context, Result};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Session-scoped directory of full tool outputs that were too large to inline.
/// Artifacts are plain text files so existing `read_text` and `grep` tools can inspect them.
#[derive(Debug, Clone)]
pub struct OutputArtifacts {
    dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SavedOutput {
    pub path: PathBuf,
    pub raw_bytes: usize,
    pub total_lines: usize,
}

impl SavedOutput {
    pub fn display_path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl OutputArtifacts {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn for_session(root: &Path, session_id: &str) -> Self {
        Self::new(root.join(sanitize_component(session_id)))
    }

    pub fn temp_for_session(session_id: &str) -> Self {
        let root = std::env::temp_dir().join("topo-code-outputs");
        Self::for_session(&root, session_id)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write a full tool output to a uniquely named file inside the artifact directory.
    /// `kind` is a short label such as `shell`; `extension` is e.g. `txt` or `md`.
    pub fn save(&self, kind: &str, extension: &str, content: &str) -> Result<SavedOutput> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("failed to create output dir {}", self.dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }

        let prefix = sanitize_component(kind);
        let extension = sanitize_component(extension);

        let (path, mut file) = {
            let mut next = 1usize;
            loop {
                let candidate = self.dir.join(format!("{prefix}-{next}.{extension}"));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(file) => break (candidate, file),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        next += 1;
                    }
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("failed to create output file {}", candidate.display())
                        });
                    }
                }
            }
        };

        file.write_all(content.as_bytes())
            .with_context(|| format!("failed to write output file {}", path.display()))?;
        drop(file);

        let path = path.canonicalize().unwrap_or(path);
        Ok(SavedOutput {
            path,
            raw_bytes: content.len(),
            total_lines: content.lines().count(),
        })
    }
}

fn sanitize_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "output".to_string()
    } else {
        cleaned
    }
}
