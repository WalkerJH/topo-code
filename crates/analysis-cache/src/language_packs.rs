//! Optional LSP Language Packs: distribution, health checks, and server resolution.
//!
//! Tree-sitter grammars ship built-in; persistent LSP servers are opt-in packs stored under
//! Topo Code's data directory. Packs are never installed by default. Each pack validates its
//! prerequisites and degrades cleanly to syntax fidelity when unavailable.

use anyhow::{Context, Result, anyhow};
use code_analysis::workspace::IndexTarget;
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
    /// Distribution pattern (managed npm package, system toolchain binary, managed Go binary).
    pub distribution: String,
    /// Language server binary name (kept as `indexer` on the wire for UI compatibility).
    pub indexer: String,
    pub installed: bool,
    pub status: LanguagePackStatus,
    pub prerequisites: Vec<PrerequisiteStatus>,
    pub indexer_path: Option<String>,
    pub diagnostics: Vec<String>,
    pub can_install: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguagePacksResponse {
    pub packs: Vec<LanguagePackInfo>,
    /// True until the user has completed the first-launch language selection.
    pub needs_setup: bool,
    pub data_dir: String,
}

/// Resolved executable configuration for a language server pack.
#[derive(Debug, Clone)]
pub struct LspServerSpec {
    pub pack_id: &'static str,
    pub language_keys: Vec<&'static str>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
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
    server: &'static str,
    prerequisites: &'static [&'static str],
    npm_packages: &'static [&'static str],
    go_install: Option<&'static str>,
}

const PACK_SPECS: &[PackSpec] = &[
    PackSpec {
        id: "typescript",
        name: "TypeScript / TSX",
        languages: &["typescript", "tsx"],
        description: "Uses typescript-language-server.",
        distribution: "managed npm package",
        server: "typescript-language-server",
        prerequisites: &["node", "npm"],
        npm_packages: &["typescript-language-server", "typescript"],
        go_install: None,
    },
    PackSpec {
        id: "rust",
        name: "Rust",
        languages: &["rust"],
        description: "Uses rust-analyzer.",
        distribution: "system toolchain binary",
        server: "rust-analyzer",
        prerequisites: &["cargo", "rustc", "rust-analyzer"],
        npm_packages: &[],
        go_install: None,
    },
    PackSpec {
        id: "go",
        name: "Go",
        languages: &["go"],
        description: "Uses gopls.",
        distribution: "managed Go binary",
        server: "gopls",
        prerequisites: &["go"],
        npm_packages: &[],
        go_install: Some("golang.org/x/tools/gopls@latest"),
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
        let server_path = self.resolve_server(spec).map(|p| p.to_string_lossy().to_string());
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
        } else if server_path.is_none() || missing_prereq {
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
            indexer: spec.server.to_string(),
            installed,
            status,
            prerequisites,
            indexer_path: server_path,
            diagnostics,
            can_install: true,
        }
    }

    fn resolve_server(&self, spec: &PackSpec) -> Option<PathBuf> {
        let managed = match spec.id {
            "typescript" => Some(
                self.pack_dir("typescript")
                    .join("node_modules")
                    .join(".bin")
                    .join("typescript-language-server"),
            ),
            "go" => Some(self.pack_dir("go").join("gopls")),
            _ => None,
        };
        // Reuse a managed binary when present, otherwise fall back to a system binary on PATH.
        if let Some(path) = managed
            && path.is_file()
        {
            return Some(path);
        }
        find_in_path(spec.server).filter(|p| is_binary_runnable(spec.server, p))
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
    /// installation reports missing prerequisites or server errors.
    pub fn install(&mut self, id: &str) -> Result<LanguagePackInfo> {
        let spec = Self::spec(id).ok_or_else(|| anyhow!("unknown language pack '{id}'"))?;
        self.state.installed.insert(id.to_string(), true);
        self.state.initialized = true;
        self.save()?;

        if !spec.npm_packages.is_empty() {
            self.install_npm_pack(spec);
        } else if let Some(target) = spec.go_install {
            self.install_go_pack(spec, target);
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

    fn install_npm_pack(&self, spec: &PackSpec) {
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
        let mut cmd = Command::new(npm);
        cmd.arg("install")
            .arg("--prefix")
            .arg(&dir)
            .arg("--no-audit")
            .arg("--no-fund");
        for package in spec.npm_packages {
            cmd.arg(package);
        }
        match cmd.output() {
            Ok(out) => {
                let mut log = format!(
                    "INFO: npm install {} exited with {}\n",
                    spec.npm_packages.join(" "),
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

    fn install_go_pack(&self, spec: &PackSpec, target: &str) {
        // Reuse a system gopls when available.
        if find_in_path(spec.server).is_some() {
            self.append_log(spec.id, "INFO: reusing system gopls binary from PATH");
            return;
        }
        let Some(go) = find_in_path("go") else {
            self.write_log(
                spec.id,
                "ERROR: go not found on PATH; install Go to install gopls\n",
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
        let mut cmd = Command::new(go);
        cmd.arg("install")
            .arg(target)
            .env("GOBIN", &dir)
            .env("GOPATH", self.packs_dir().join("go-path"));
        match cmd.output() {
            Ok(out) => {
                let mut log = format!("INFO: go install {target} exited with {}\n", out.status);
                log.push_str(&String::from_utf8_lossy(&out.stdout));
                log.push_str(&String::from_utf8_lossy(&out.stderr));
                if !out.status.success() {
                    log.push_str("ERROR: go install failed\n");
                }
                self.write_log(spec.id, &log);
            }
            Err(err) => self.write_log(
                spec.id,
                &format!("ERROR: failed to run go install: {err}\n"),
            ),
        }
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
        let key = normalize_language_key(language_key);
        PACK_SPECS.iter().find_map(|spec| {
            if !spec
                .languages
                .iter()
                .any(|lang| normalize_language_key(lang) == key)
                || !self.is_installed(spec.id)
            {
                return None;
            }
            let server = self.resolve_server(spec)?;
            if !server.is_file() {
                return None;
            }
            if spec
                .prerequisites
                .iter()
                .any(|name| find_in_path(name).is_none_or(|p| !is_binary_runnable(name, &p)))
            {
                return None;
            }
            Some(spec.id)
        })
    }

    /// Resolves the language server executable for a pack id, if installed and ready.
    pub fn server_spec(&self, pack_id: &str, repo: Option<&Path>) -> Option<LspServerSpec> {
        let spec = Self::spec(pack_id)?;
        if !self.is_installed(spec.id) {
            return None;
        }
        if spec
            .prerequisites
            .iter()
            .any(|name| find_in_path(name).is_none_or(|p| !is_binary_runnable(name, &p)))
        {
            return None;
        }
        let program = self.resolve_server(spec)?;
        let mut args = Vec::new();
        let mut env = Vec::new();
        match spec.id {
            "typescript" => {
                args.push("--stdio".to_string());
                // Prefer a repository-local TypeScript installation when present.
                if let Some(repo) = repo
                    && let Some(tsserver) = find_local_typescript(repo)
                {
                    args.push("--tsserver-path".to_string());
                    args.push(tsserver.to_string_lossy().to_string());
                }
            }
            _ => {}
        }
        let _ = &mut env;
        Some(LspServerSpec {
            pack_id: spec.id,
            language_keys: spec.languages.iter().map(|key| normalize_language_key(key)).collect(),
            program,
            args,
            env,
        })
    }

    /// Resolves the language server for a Topo Code language key (`ts`, `rust`, `go`).
    pub fn server_spec_for_language(
        &self,
        language_key: &str,
        repo: Option<&Path>,
    ) -> Option<LspServerSpec> {
        let pack_id = self.ready_for_language(language_key)?;
        self.server_spec(pack_id, repo)
    }

    /// Resolves the language server for a target, applying target-aware preferences.
    pub fn server_spec_for_target(
        &self,
        repo: &Path,
        target: &IndexTarget,
    ) -> Option<LspServerSpec> {
        if target.pack_id == "typescript"
            && let Some(spec) = self.server_spec_for_language("ts", Some(repo))
        {
            let target_dir = target.abs_dir(repo);
            if let Some(tsserver) = find_local_typescript(&target_dir) {
                let mut args = vec!["--stdio".to_string()];
                args.push("--tsserver-path".to_string());
                args.push(tsserver.to_string_lossy().to_string());
                return Some(LspServerSpec { args, ..spec });
            }
            return Some(spec);
        }
        let language = match target.pack_id {
            "rust" => "rust",
            "go" => "go",
            "typescript" => "ts",
            _ => return None,
        };
        self.server_spec_for_language(language, Some(repo))
    }
}

fn normalize_language_key(key: &str) -> &str {
    match key.to_ascii_lowercase().as_str() {
        "typescript" | "tsx" | "ts" | "javascript" | "js" => "ts",
        "rust" | "rs" => "rust",
        "go" | "golang" => "go",
        _ => key,
    }
}

fn find_local_typescript(root: &Path) -> Option<PathBuf> {
    let candidate = root
        .join("node_modules")
        .join("typescript")
        .join("lib")
        .join("tsserver.js");
    candidate.is_file().then_some(candidate)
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
