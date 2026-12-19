//! Optional SCIP Language Packs: distribution, health checks, and indexer invocation.
//!
//! Tree-sitter grammars ship built-in; SCIP indexers are opt-in packs stored under Topo Code's
//! data directory. Packs are never installed by default. Each pack validates its prerequisites
//! and degrades cleanly to syntax fidelity when unavailable.

use anyhow::{Context, Result, anyhow, bail};
use code_analysis::scip::{ScipIndex, ScipSourceMetadata};
use code_analysis::workspace::{IndexTarget, discover_index_targets};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePackStatus {
    Ready,
    MissingPrerequisite,
    NotInstalled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrerequisiteStatus {
    pub name: String,
    pub found: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguagePackInfo {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub description: String,
    /// Distribution pattern (managed npm package, system toolchain binary, standalone binary).
    pub distribution: String,
    pub indexer: String,
    pub installed: bool,
    pub status: LanguagePackStatus,
    pub prerequisites: Vec<PrerequisiteStatus>,
    pub indexer_path: Option<String>,
    pub diagnostics: Vec<String>,
    pub can_install: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetIndexStatus {
    pub pack_id: String,
    pub root: String,
    /// `"ready"`, `"failed"`, or `"skipped"`.
    pub status: String,
    pub error: Option<String>,
}

/// Progress snapshot emitted immediately before indexing a runnable target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetIndexProgress {
    pub pack_id: String,
    pub root: String,
    /// 1-based position of the target currently being indexed.
    pub current: usize,
    /// Total number of runnable targets in this pass.
    pub total: usize,
}

/// Outcome of indexing all discovered targets in a repository.
#[derive(Debug, Default)]
pub struct RepoIndexReport {
    /// Successfully produced indexes paired with their target provenance, with repo-relative paths.
    pub indexes: Vec<(ScipSourceMetadata, ScipIndex)>,
    /// Per-target status outcomes for diagnostics and UI reporting.
    pub targets: Vec<TargetIndexStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguagePacksResponse {
    pub packs: Vec<LanguagePackInfo>,
    /// True until the user has completed the first-launch language selection.
    pub needs_setup: bool,
    pub data_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PackState {
    initialized: bool,
    installed: BTreeMap<String, bool>,
}

struct PackSpec {
    id: &'static str,
    name: &'static str,
    languages: &'static [&'static str],
    description: &'static str,
    distribution: &'static str,
    indexer: &'static str,
    prerequisites: &'static [&'static str],
    npm_package: Option<&'static str>,
    standalone_url: Option<&'static str>,
}

const PACK_SPECS: &[PackSpec] = &[
    PackSpec {
        id: "typescript",
        name: "TypeScript / TSX",
        languages: &["typescript", "tsx"],
        description: "Compiler-grade SCIP resolution via scip-typescript (managed npm package).",
        distribution: "managed npm package",
        indexer: "scip-typescript",
        prerequisites: &["node", "npm"],
        npm_package: Some("@sourcegraph/scip-typescript"),
        standalone_url: None,
    },
    PackSpec {
        id: "rust",
        name: "Rust",
        languages: &["rust"],
        description: "Compiler-grade SCIP resolution via rust-analyzer's SCIP subcommand (system toolchain).",
        distribution: "system toolchain binary",
        indexer: "rust-analyzer",
        prerequisites: &["cargo", "rustc", "rust-analyzer"],
        npm_package: None,
        standalone_url: None,
    },
    PackSpec {
        id: "go",
        name: "Go",
        languages: &["go"],
        description: "Compiler-grade SCIP resolution via scip-go (standalone downloaded binary).",
        distribution: "standalone downloaded binary",
        indexer: "scip-go",
        prerequisites: &["go"],
        npm_package: None,
        standalone_url: Some(
            "https://github.com/sourcegraph/scip-go/releases/latest/download/scip-go.tar.gz",
        ),
    },
];

pub fn default_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TOPO_CODE_DATA_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir.trim());
    }
    if let Some(base) = dirs::data_dir() {
        return base.join("topo-code");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".topo-code");
    }
    PathBuf::from(".topo-code")
}

/// Registry of Language Packs rooted in `data_dir`.
#[derive(Debug, Clone)]
pub struct LanguagePackRegistry {
    data_dir: PathBuf,
    state: PackState,
}

impl LanguagePackRegistry {
    pub fn open_default() -> Self {
        let data_dir = default_data_dir();
        match Self::open(data_dir.clone()) {
            Ok(registry) => registry,
            Err(err) => {
                eprintln!(
                    "topo-code: failed to load language packs from {}: {err:#}",
                    data_dir.display()
                );
                Self {
                    data_dir,
                    state: PackState::default(),
                }
            }
        }
    }

    pub fn open(data_dir: PathBuf) -> Result<Self> {
        let path = Self::state_path(&data_dir);
        let state = match std::fs::read_to_string(&path) {
            Ok(contents) => serde_json::from_str(&contents).unwrap_or_default(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => PackState::default(),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { data_dir, state })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn state_path(data_dir: &Path) -> PathBuf {
        data_dir.join("language-packs").join("state.json")
    }

    fn packs_dir(&self) -> PathBuf {
        self.data_dir.join("language-packs")
    }

    fn pack_dir(&self, id: &str) -> PathBuf {
        self.packs_dir().join(id)
    }

    fn log_path(&self, id: &str) -> PathBuf {
        self.packs_dir().join("logs").join(format!("{id}.log"))
    }

    fn save(&self) -> Result<()> {
        let path = Self::state_path(&self.data_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.state)?;
        std::fs::write(&path, json)
            .with_context(|| format!("writing language pack state {}", path.display()))
    }

    pub fn is_initialized(&self) -> bool {
        self.state.initialized
    }

    fn is_installed(&self, id: &str) -> bool {
        self.state.installed.get(id).copied().unwrap_or(false)
    }

    pub fn list(&self, repo: Option<&Path>) -> LanguagePacksResponse {
        let packs = PACK_SPECS
            .iter()
            .map(|spec| self.inspect(spec, repo))
            .collect();
        LanguagePacksResponse {
            packs,
            needs_setup: !self.state.initialized,
            data_dir: self.data_dir.to_string_lossy().to_string(),
        }
    }

    pub fn pack_info(&self, id: &str, repo: Option<&Path>) -> Option<LanguagePackInfo> {
        PACK_SPECS
            .iter()
            .find(|spec| spec.id == id)
            .map(|spec| self.inspect(spec, repo))
    }

    fn inspect(&self, spec: &PackSpec, repo: Option<&Path>) -> LanguagePackInfo {
        let prerequisites: Vec<PrerequisiteStatus> = spec
            .prerequisites
            .iter()
            .map(|name| {
                let path = find_in_path(name)
                    .filter(|p| is_binary_runnable(name, p))
                    .map(|p| p.to_string_lossy().to_string());
                PrerequisiteStatus {
                    name: (*name).to_string(),
                    found: path.is_some(),
                    path,
                }
            })
            .collect();
        let installed = self.is_installed(spec.id);
        let indexer_path = self.resolve_indexer(spec).map(|p| p.to_string_lossy().to_string());
        let diagnostics = self.read_log(spec.id)
            .map(|log| {
                log.lines()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let missing_prereq = prerequisites.iter().any(|p| !p.found);
        // Pack status reflects installation and prerequisite health, not per-repo target failures.
        let status = if !installed {
            LanguagePackStatus::NotInstalled
        } else if indexer_path.is_none() || missing_prereq {
            LanguagePackStatus::MissingPrerequisite
        } else {
            LanguagePackStatus::Ready
        };
        let _ = repo;
        LanguagePackInfo {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            languages: spec.languages.iter().map(|l| (*l).to_string()).collect(),
            description: spec.description.to_string(),
            distribution: spec.distribution.to_string(),
            indexer: spec.indexer.to_string(),
            installed,
            status,
            prerequisites,
            indexer_path,
            diagnostics,
            can_install: true,
        }
    }

    fn resolve_indexer(&self, spec: &PackSpec) -> Option<PathBuf> {
        let managed = match spec.id {
            "typescript" => Some(
                self.pack_dir("typescript")
                    .join("node_modules")
                    .join(".bin")
                    .join("scip-typescript"),
            ),
            "go" => Some(self.pack_dir("go").join("scip-go")),
            _ => None,
        };
        // Reuse a managed binary when present, otherwise fall back to a system binary on PATH.
        if let Some(path) = managed
            && path.is_file()
        {
            return Some(path);
        }
        find_in_path(spec.indexer).filter(|p| is_binary_runnable(spec.indexer, p))
    }

    fn read_log(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.log_path(id)).ok()
    }

    fn write_log(&self, id: &str, contents: &str) {
        let path = self.log_path(id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, contents);
    }

    fn append_log(&self, id: &str, line: &str) {
        let previous = self.read_log(id).unwrap_or_default();
        let mut next = previous;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(line);
        next.push('\n');
        self.write_log(id, &next);
    }

    fn spec(id: &str) -> Option<&'static PackSpec> {
        PACK_SPECS.iter().find(|spec| spec.id == id)
    }

    /// Installs or enables a language pack. Returns the updated pack info even when
    /// installation reports missing prerequisites or indexer errors.
    pub fn install(&mut self, id: &str) -> Result<LanguagePackInfo> {
        let spec = Self::spec(id).ok_or_else(|| anyhow!("unknown language pack '{id}'"))?;
        self.state.installed.insert(id.to_string(), true);
        self.state.initialized = true;
        self.save()?;

        if let Some(package) = spec.npm_package {
            self.install_npm_pack(spec, package);
        } else if let Some(url) = spec.standalone_url {
            self.install_standalone_pack(spec, url);
        } else {
            // System toolchain packs require no download; prerequisite checks determine status.
            let _ = self.append_log(
                id,
                "INFO: using system toolchain binary from PATH (no download required)",
            );
        }
        self.save()?;
        Ok(self.inspect(spec, None))
    }

    fn install_npm_pack(&self, spec: &PackSpec, package: &str) {
        let npm = find_in_path("npm");
        let Some(npm) = npm else {
            self.write_log(
                spec.id,
                "ERROR: npm not found on PATH; install Node.js to install this pack\n",
            );
            return;
        };
        let dir = self.pack_dir(spec.id);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.write_log(
                spec.id,
                &format!("ERROR: failed to create pack directory: {err}\n"),
            );
            return;
        }
        let output = Command::new(npm)
            .arg("install")
            .arg("--prefix")
            .arg(&dir)
            .arg("--no-audit")
            .arg("--no-fund")
            .arg(package)
            .output();
        match output {
            Ok(out) => {
                let mut log = format!(
                    "INFO: npm install {package} exited with {}\n",
                    out.status
                );
                log.push_str(&String::from_utf8_lossy(&out.stdout));
                log.push_str(&String::from_utf8_lossy(&out.stderr));
                if !out.status.success() {
                    log.push_str("ERROR: npm install failed\n");
                }
                self.write_log(spec.id, &log);
            }
            Err(err) => self.write_log(
                spec.id,
                &format!("ERROR: failed to run npm install: {err}\n"),
            ),
        }
    }

    fn install_standalone_pack(&self, spec: &PackSpec, url: &str) {
        // Reuse a system binary when available.
        if find_in_path(spec.indexer).is_some() {
            self.append_log(
                spec.id,
                "INFO: reusing system scip-go binary from PATH",
            );
            return;
        }
        let dir = self.pack_dir(spec.id);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.write_log(
                spec.id,
                &format!("ERROR: failed to create pack directory: {err}\n"),
            );
            return;
        }
        let archive = dir.join("scip-go.tar.gz");
        let curl = find_in_path("curl").or_else(|| find_in_path("wget"));
        let Some(downloader) = curl else {
            self.write_log(
                spec.id,
                "ERROR: neither curl nor wget found on PATH to download scip-go\n",
            );
            return;
        };
        let download = if downloader.file_name().and_then(|n| n.to_str()) == Some("wget") {
            Command::new(&downloader)
                .arg("-q")
                .arg("-O")
                .arg(&archive)
                .arg(url)
                .output()
        } else {
            Command::new(&downloader)
                .arg("-fsSL")
                .arg("-o")
                .arg(&archive)
                .arg(url)
                .output()
        };
        let mut log = String::new();
        match download {
            Ok(out) if out.status.success() => {
                log.push_str("INFO: downloaded scip-go release archive\n");
                let tar = find_in_path("tar");
                let Some(tar) = tar else {
                    log.push_str("ERROR: tar not found on PATH\n");
                    self.write_log(spec.id, &log);
                    return;
                };
                match Command::new(tar)
                    .arg("-xzf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(&dir)
                    .output()
                {
                    Ok(out) if out.status.success() => {
                        log.push_str("INFO: extracted scip-go\n");
                        let binary = dir.join("scip-go");
                        #[cfg(unix)]
                        if binary.is_file() {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = std::fs::set_permissions(
                                &binary,
                                std::fs::Permissions::from_mode(0o755),
                            );
                        }
                    }
                    Ok(out) => {
                        log.push_str(&String::from_utf8_lossy(&out.stderr));
                        log.push_str("ERROR: failed to extract scip-go archive\n");
                    }
                    Err(err) => log.push_str(&format!("ERROR: failed to run tar: {err}\n")),
                }
            }
            Ok(out) => {
                log.push_str(&String::from_utf8_lossy(&out.stderr));
                log.push_str("ERROR: failed to download scip-go\n");
            }
            Err(err) => log.push_str(&format!("ERROR: failed to run downloader: {err}\n")),
        }
        self.write_log(spec.id, &log);
    }

    /// Removes a pack and its managed artifacts.
    pub fn remove(&mut self, id: &str) -> Result<LanguagePackInfo> {
        let spec = Self::spec(id).ok_or_else(|| anyhow!("unknown language pack '{id}'"))?;
        self.state.installed.insert(id.to_string(), false);
        self.state.initialized = true;
        let dir = self.pack_dir(id);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        self.save()?;
        Ok(self.inspect(spec, None))
    }

    /// Records the first-launch language selection and installs the selected packs.
    pub fn configure(&mut self, selected_ids: &[String]) -> Result<LanguagePacksResponse> {
        for spec in PACK_SPECS {
            let selected = selected_ids.iter().any(|id| id == spec.id);
            if !selected {
                self.state.installed.insert(spec.id.to_string(), false);
            }
        }
        self.state.initialized = true;
        self.save()?;
        for id in selected_ids {
            if let Some(spec) = Self::spec(id)
                && !self.is_installed(spec.id)
            {
                let _ = self.install(id)?;
            }
        }
        Ok(self.list(None))
    }

    /// Returns true when `languages` are covered by a Ready pack.
    pub fn ready_for_language(&self, language_key: &str) -> Option<&'static str> {
        PACK_SPECS.iter().find_map(|spec| {
            if !spec.languages.contains(&language_key) || !self.is_installed(spec.id) {
                return None;
            }
            let indexer = self.resolve_indexer(spec)?;
            if !indexer.is_file() {
                return None;
            }
            if spec
                .prerequisites
                .iter()
                .any(|name| find_in_path(name).is_none())
            {
                return None;
            }
            Some(spec.id)
        })
    }

    /// Runs the SCIP indexer for `id` in `repo`, writing its output to `output` and capturing
    /// indexer logs. Callers should treat any error as non-fatal and fall back to syntax.
    pub fn run_indexer(&mut self, repo: &Path, id: &str, output: &Path) -> Result<ScipIndex> {
        let spec = Self::spec(id).ok_or_else(|| anyhow!("unknown language pack '{id}'"))?;
        let target = IndexTarget {
            pack_id: spec.id,
            root: String::new(),
        };
        self.run_indexer_target(repo, &target, output)
    }

    /// Runs the SCIP indexer for a single discovered `target`, normalizing all emitted document
    /// paths to be relative to `repo`.
    pub fn run_indexer_target(
        &mut self,
        repo: &Path,
        target: &IndexTarget,
        output: &Path,
    ) -> Result<ScipIndex> {
        let id = target.pack_id;
        let spec = Self::spec(id).ok_or_else(|| anyhow!("unknown language pack '{id}'"))?;
        let info = self.inspect(spec, Some(repo));
        if info.status != LanguagePackStatus::Ready {
            bail!(
                "language pack '{}' is not ready ({:?})",
                id,
                info.status
            );
        }
        let binary = self
            .resolve_indexer(spec)
            .ok_or_else(|| anyhow!("indexer binary for '{id}' not found"))?;
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(output);
        let work_dir = target.abs_dir(repo);
        let mut cmd = Command::new(&binary);
        cmd.current_dir(&work_dir);
        match id {
            "typescript" => {
                cmd.arg("index").arg("--output").arg(output);
            }
            "rust" => {
                cmd.arg("scip").arg(".").arg("--output").arg(output);
            }
            "go" => {
                cmd.arg("--output").arg(output);
            }
            _ => bail!("unsupported language pack '{id}'"),
        }
        let started = format!(
            "INFO: invoking {} for target '{}' in {}",
            binary.display(),
            target.display_root(),
            work_dir.display()
        );
        let out = cmd.output();
        match out {
            Ok(out) => {
                let mut log = format!("{started}\n");
                log.push_str(&format!("INFO: exit status {}\n", out.status));
                log.push_str(&String::from_utf8_lossy(&out.stdout));
                log.push_str(&String::from_utf8_lossy(&out.stderr));
                if !out.status.success() {
                    log.push_str("ERROR: indexer exited with non-zero status\n");
                    self.write_log(id, &log);
                    bail!(
                        "SCIP indexer '{id}' failed for target '{}': {}",
                        target.display_root(),
                        out.status
                    );
                }
                self.write_log(id, &log);
            }
            Err(err) => {
                let log = format!("{started}\nERROR: failed to launch indexer: {err}\n");
                self.write_log(id, &log);
                bail!(
                    "failed to launch SCIP indexer '{id}' for target '{}': {err}",
                    target.display_root()
                );
            }
        }
        let bytes = std::fs::read(output)
            .with_context(|| format!("reading SCIP index output {}", output.display()))?;
        if bytes.is_empty() {
            bail!(
                "SCIP indexer '{id}' produced an empty index for target '{}'",
                target.display_root()
            );
        }
        let mut index = ScipIndex::from_bytes(&bytes)?;
        index.normalize_paths(&target.root);
        Ok(index)
    }

    /// Discovers all ecosystem targets in `repo`, runs each Ready pack's targets independently,
    /// and returns normalized indexes alongside per-target outcomes. Failures are logged and
    /// skipped so semantic indexing never blocks the caller or invalidates other targets.
    pub fn index_repo(&mut self, repo: &Path, output_dir: &Path) -> RepoIndexReport {
        let targets = discover_index_targets(repo);
        self.index_targets(repo, output_dir, &targets)
    }

    /// Runs the specified `targets` in `repo`, skipping packs that are not installed/ready.
    /// Useful for changed-target-only re-indexing in multi-language monorepos.
    pub fn index_targets(
        &mut self,
        repo: &Path,
        output_dir: &Path,
        targets: &[IndexTarget],
    ) -> RepoIndexReport {
        self.index_targets_with_progress(repo, output_dir, targets, |_| {})
    }

    /// Same as [`Self::index_targets`], but invokes `on_progress` before each runnable target
    /// starts. Non-runnable targets are still reported as `"skipped"` in the returned report.
    pub fn index_targets_with_progress<F>(
        &mut self,
        repo: &Path,
        output_dir: &Path,
        targets: &[IndexTarget],
        mut on_progress: F,
    ) -> RepoIndexReport
    where
        F: FnMut(TargetIndexProgress),
    {
        let runnable_total = targets
            .iter()
            .filter(|target| {
                Self::spec(target.pack_id).is_some_and(|spec| {
                    self.is_installed(spec.id)
                        && self.ready_for_language(spec.languages[0]).is_some()
                })
            })
            .count();
        let mut current = 0;
        let mut report = RepoIndexReport::default();
        for target in targets {
            let Some(spec) = Self::spec(target.pack_id) else {
                continue;
            };
            if !self.is_installed(spec.id) || self.ready_for_language(spec.languages[0]).is_none() {
                report.targets.push(TargetIndexStatus {
                    pack_id: target.pack_id.to_string(),
                    root: target.display_root().to_string(),
                    status: "skipped".to_string(),
                    error: None,
                });
                continue;
            }
            current += 1;
            on_progress(TargetIndexProgress {
                pack_id: target.pack_id.to_string(),
                root: target.display_root().to_string(),
                current,
                total: runnable_total,
            });
            let output = output_dir
                .join(target.pack_id)
                .join(format!("{}.scip", sanitize_target_name(&target.root)));
            match self.run_indexer_target(repo, target, &output) {
                Ok(index) => {
                    let source = ScipSourceMetadata {
                        pack_id: target.pack_id.to_string(),
                        root: target.root.clone(),
                        metadata: index.metadata.clone(),
                    };
                    report.indexes.push((source, index));
                    report.targets.push(TargetIndexStatus {
                        pack_id: target.pack_id.to_string(),
                        root: target.display_root().to_string(),
                        status: "ready".to_string(),
                        error: None,
                    });
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    self.append_log(target.pack_id, &format!("ERROR: {msg}"));
                    report.targets.push(TargetIndexStatus {
                        pack_id: target.pack_id.to_string(),
                        root: target.display_root().to_string(),
                        status: "failed".to_string(),
                        error: Some(msg),
                    });
                }
            }
        }
        report
    }
}

fn sanitize_target_name(root: &str) -> String {
    if root.is_empty() {
        return "root".to_string();
    }
    root.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn is_binary_runnable(tool: &str, path: &Path) -> bool {
    if tool != "rust-analyzer" {
        return true;
    }
    // rustup places proxy shims on PATH even when the rust-analyzer component is not installed.
    Command::new(path)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub fn find_in_path(tool: &str) -> Option<PathBuf> {
    if tool.contains(std::path::MAIN_SEPARATOR) {
        let path = PathBuf::from(tool);
        return path.is_file().then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(tool);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{tool}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}
