use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// A single semantic indexing target within a repository (e.g. a Cargo workspace root,
/// standalone crate, TypeScript project/workspace, or Go module).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndexTarget {
    /// Language server ID (`"typescript"`, `"rust"`, `"go"`).
    pub pack_id: &'static str,
    /// Directory relative to the repo root using forward slashes (`""` for the repo root).
    pub root: String,
}

impl IndexTarget {
    pub fn display_root(&self) -> &str {
        if self.root.is_empty() {
            "."
        } else {
            &self.root
        }
    }

    pub fn abs_dir(&self, repo: &Path) -> PathBuf {
        if self.root.is_empty() {
            repo.to_path_buf()
        } else {
            repo.join(&self.root)
        }
    }
}

/// Discovers ecosystem-aware semantic indexing targets in `repo` using a single directory walk.
///
/// Deduplicates nested manifests covered by a parent workspace so indexers are invoked once
/// per workspace/project rather than once per member crate or package.
pub fn discover_index_targets(repo: &Path) -> Vec<IndexTarget> {
    let mut cargo_workspaces = BTreeSet::new();
    let mut cargo_packages = BTreeSet::new();
    let mut ts_workspaces = BTreeSet::new();
    let mut ts_configs = BTreeSet::new();
    let mut go_mods = BTreeSet::new();
    let mut has_ts_files = false;

    let walker = ignore::WalkBuilder::new(repo)
        .hidden(true)
        .git_ignore(true)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            !matches!(name.as_ref(), ".git" | "node_modules" | "target")
        })
        .build();

    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(parent) = path.parent() else {
            continue;
        };
        let rel_dir = rel_dir_string(repo, parent);

        match file_name {
            "Cargo.toml" => {
                if let Ok(content) = std::fs::read_to_string(path) {
                    if has_toml_section(&content, "workspace") {
                        cargo_workspaces.insert(rel_dir);
                    } else if has_toml_section(&content, "package") {
                        cargo_packages.insert(rel_dir);
                    }
                }
            }
            "pnpm-workspace.yaml" => {
                ts_workspaces.insert(rel_dir);
            }
            "package.json" => {
                if let Ok(content) = std::fs::read_to_string(path)
                    && content.contains("\"workspaces\"")
                {
                    ts_workspaces.insert(rel_dir);
                }
            }
            "tsconfig.json" | "jsconfig.json" => {
                ts_configs.insert(rel_dir);
            }
            "go.mod" => {
                go_mods.insert(rel_dir);
            }
            _ => {
                if !has_ts_files
                    && let Some(ext) = path.extension().and_then(|e| e.to_str())
                    && matches!(
                        ext,
                        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs"
                    )
                {
                    has_ts_files = true;
                }
            }
        }
    }

    let mut targets = BTreeSet::new();

    // Rust: workspace roots (excluding nested workspaces) + standalone crates not inside a workspace.
    for ws in &cargo_workspaces {
        if !has_strict_ancestor(&cargo_workspaces, ws) {
            targets.insert(IndexTarget {
                pack_id: "rust",
                root: ws.clone(),
            });
        }
    }
    for pkg in &cargo_packages {
        if !has_ancestor_or_self(&cargo_workspaces, pkg) {
            targets.insert(IndexTarget {
                pack_id: "rust",
                root: pkg.clone(),
            });
        }
    }

    // TypeScript: prefer workspace roots with a tsconfig.json; otherwise top-level tsconfig dirs.
    if has_ts_files {
        let ts_workspace_roots: BTreeSet<String> = ts_workspaces
            .iter()
            .filter(|ws| ts_configs.contains(*ws))
            .cloned()
            .collect();
        let mut added_ts = false;
        for ws in &ts_workspace_roots {
            if !has_strict_ancestor(&ts_workspace_roots, ws) {
                targets.insert(IndexTarget {
                    pack_id: "typescript",
                    root: ws.clone(),
                });
                added_ts = true;
            }
        }
        for cfg in &ts_configs {
            if !has_ancestor_or_self(&ts_workspace_roots, cfg)
                && !has_strict_ancestor(&ts_configs, cfg)
            {
                targets.insert(IndexTarget {
                    pack_id: "typescript",
                    root: cfg.clone(),
                });
                added_ts = true;
            }
        }
        if !added_ts {
            targets.insert(IndexTarget {
                pack_id: "typescript",
                root: String::new(),
            });
        }
    }

    // Go: one target per go.mod module directory.
    for gm in go_mods {
        targets.insert(IndexTarget {
            pack_id: "go",
            root: gm,
        });
    }

    targets.into_iter().collect()
}

/// Returns the subset of `targets` that contain at least one path in `changed_paths`.
///
/// Paths are normalized to forward slashes before prefix matching; a target with an empty
/// `root` (the repo root) matches every non-empty changed path.
pub fn filter_targets_for_paths(
    targets: &[IndexTarget],
    changed_paths: &[String],
) -> Vec<IndexTarget> {
    if changed_paths.is_empty() {
        return Vec::new();
    }
    let normalized: Vec<String> = changed_paths
        .iter()
        .map(|p| {
            let s = p.replace('\\', "/");
            s.trim_start_matches("./")
                .trim_start_matches('/')
                .to_string()
        })
        .filter(|p| !p.is_empty())
        .collect();
    targets
        .iter()
        .filter(|target| {
            if target.root.is_empty() {
                return !normalized.is_empty();
            }
            let prefix = format!("{}/", target.root.trim_end_matches('/'));
            normalized
                .iter()
                .any(|p| p == &target.root || p.starts_with(&prefix))
        })
        .cloned()
        .collect()
}

fn rel_dir_string(repo: &Path, dir: &Path) -> String {
    let Ok(rel) = dir.strip_prefix(repo) else {
        return String::new();
    };
    let s = rel.to_string_lossy().replace('\\', "/");
    let s = s.trim_start_matches("./").trim_end_matches('/');
    if s == "." {
        String::new()
    } else {
        s.to_string()
    }
}

fn has_toml_section(content: &str, section: &str) -> bool {
    let header = format!("[{section}]");
    content.lines().any(|line| line.trim() == header)
}

fn has_ancestor_or_self(set: &BTreeSet<String>, dir: &str) -> bool {
    set.contains(dir) || has_strict_ancestor(set, dir)
}

fn has_strict_ancestor(set: &BTreeSet<String>, dir: &str) -> bool {
    if dir.is_empty() {
        return false;
    }
    if set.contains("") {
        return true;
    }
    let mut cur = dir;
    while let Some(idx) = cur.rfind('/') {
        cur = &cur[..idx];
        if set.contains(cur) {
            return true;
        }
    }
    false
}

/// Manifest filenames that mark the root of a package, crate, module, or service.
const PACKAGE_MARKERS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "composer.json",
    "Gemfile",
    "CMakeLists.txt",
];

/// Returns true when `path`'s filename is one of the package-root manifest markers.
pub(crate) fn is_package_marker_path(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| PACKAGE_MARKERS.contains(&name))
}

/// Well-known monorepo container directory names used as a structural fallback
/// when no manifest file is present on disk.
const CONTAINER_DIRS: &[&str] = &[
    "crates", "packages", "apps", "services", "libs", "modules", "cmd", "internal", "pkg",
];

/// Discovers non-root package directories (relative to `repo`, e.g. `"crates/code-analysis"`,
/// `"services/billing"`) by checking ancestor directories of `files` for ecosystem manifests.
pub fn discover_package_roots<'a>(
    repo: &Path,
    files: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut dir_cache: HashMap<String, bool> = HashMap::new();
    let mut roots = BTreeSet::new();

    for file in files {
        let mut cur = Path::new(file).parent();
        while let Some(dir) = cur {
            let rel = dir.to_string_lossy();
            if rel.is_empty() {
                break;
            }
            let rel_str = rel.as_ref();
            let is_pkg = *dir_cache.entry(rel_str.to_string()).or_insert_with(|| {
                let abs = repo.join(dir);
                PACKAGE_MARKERS.iter().any(|m| abs.join(m).is_file())
            });
            if is_pkg {
                roots.insert(rel_str.to_string());
                break;
            }
            cur = dir.parent();
        }
    }

    // Sort longest-first so nested packages match before parent packages.
    let mut out: Vec<String> = roots.into_iter().collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out
}

/// Finds the deepest discovered package root containing `file`, returning
/// `(root_rel_path, package_name, remainder_path)`.
pub fn match_package_root<'a>(
    file: &'a str,
    package_roots: &[String],
) -> Option<(&'a str, &'a str, &'a str)> {
    for root in package_roots {
        if let Some(rest) = file
            .strip_prefix(root.as_str())
            .and_then(|r| r.strip_prefix('/'))
        {
            let matched_root = &file[..root.len()];
            let pkg_name = matched_root.rsplit('/').next().unwrap_or(matched_root);
            return Some((matched_root, pkg_name, rest));
        }
    }
    None
}

/// Returns a compact, human-readable label for `file`, using discovered `package_roots`
/// when available and falling back to a generic monorepo/src heuristic.
pub fn compact_file_label(file: &str, package_roots: &[String]) -> String {
    if let Some((_, pkg, rest)) = match_package_root(file, package_roots) {
        let trimmed = rest.strip_prefix("src/").unwrap_or(rest);
        return format!("{pkg}/{trimmed}");
    }

    let parts: Vec<&str> = file.split('/').collect();
    if parts.len() >= 4 && parts[2] == "src" {
        return format!("{}/{}", parts[1], parts[3..].join("/"));
    }
    if parts.len() >= 3 && CONTAINER_DIRS.contains(&parts[0]) {
        return format!("{}/{}", parts[1], parts[2..].join("/"));
    }
    if parts.len() >= 3 && parts[0] == "src" {
        return parts[1..].join("/");
    }
    if parts.len() > 2 {
        return parts[parts.len() - 2..].join("/");
    }
    file.to_string()
}

/// Returns the logical scope bucket (package, service, or top-level module) for `file`.
pub fn scope_bucket(file: &str, package_roots: &[String]) -> String {
    if let Some((_, pkg, _)) = match_package_root(file, package_roots) {
        return pkg.to_string();
    }

    let parts: Vec<&str> = file.split('/').collect();
    if parts.len() >= 4 && parts[2] == "src" {
        return parts[1].to_string();
    }
    if parts.len() >= 2 && CONTAINER_DIRS.contains(&parts[0]) {
        return parts[1].to_string();
    }
    if parts.len() >= 3 && parts[0] == "src" {
        return format!("src/{}", parts[1]);
    }
    if parts.len() >= 2 {
        return parts[0].to_string();
    }
    file.to_string()
}

/// Extracts the raw package/crate directory segment for `target_file` if it lives in a
/// discovered package root or a `<container>/<pkg>/...` layout, without allocating.
pub fn package_name_for_file<'a>(
    target_file: &'a str,
    package_roots: &[String],
) -> Option<&'a str> {
    if let Some((_, pkg, _)) = match_package_root(target_file, package_roots) {
        return Some(pkg);
    }
    let mut iter = target_file.split('/');
    let c0 = iter.next()?;
    let c1 = iter.next()?;
    let c2 = iter.next()?;
    if c2 == "src" && iter.next().is_some() {
        return Some(c1);
    }
    let mut prev = c0;
    for cur in [c1, c2].into_iter().chain(target_file.split('/').skip(3)) {
        if CONTAINER_DIRS.contains(&prev) {
            return Some(cur);
        }
        prev = cur;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovers_package_roots_from_manifests_and_formats_labels() {
        let dir = std::env::temp_dir().join(format!("topo_code_ws_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("services/billing/handlers")).unwrap();
        fs::write(dir.join("services/billing/go.mod"), "module billing\n").unwrap();
        fs::create_dir_all(dir.join("backend/auth")).unwrap();
        fs::write(
            dir.join("backend/auth/pyproject.toml"),
            "[project]\nname = \"auth\"\n",
        )
        .unwrap();

        let files = [
            "services/billing/handlers/invoice.go",
            "backend/auth/tokens.py",
        ];
        let roots = discover_package_roots(&dir, files);
        assert_eq!(roots, vec!["services/billing", "backend/auth"]);

        assert_eq!(
            compact_file_label("services/billing/handlers/invoice.go", &roots),
            "billing/handlers/invoice.go"
        );
        assert_eq!(
            scope_bucket("services/billing/handlers/invoice.go", &roots),
            "billing"
        );
        assert_eq!(
            compact_file_label("backend/auth/tokens.py", &roots),
            "auth/tokens.py"
        );
        assert_eq!(scope_bucket("backend/auth/tokens.py", &roots), "auth");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_handles_generic_src_and_container_paths() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            compact_file_label("domains/orders/src/sync.ts", &empty),
            "orders/sync.ts"
        );
        assert_eq!(scope_bucket("domains/orders/src/sync.ts", &empty), "orders");
        assert_eq!(
            scope_bucket("services/payments/handler.go", &empty),
            "payments"
        );
    }

    #[test]
    fn discovers_multi_language_monorepo_index_targets_and_deduplicates_workspaces() {
        let dir =
            std::env::temp_dir().join(format!("topo_code_targets_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // Rust: a workspace with a member crate (deduplicated) + a standalone crate.
        fs::create_dir_all(dir.join("backend/crates/core")).unwrap();
        fs::write(
            dir.join("backend/Cargo.toml"),
            "[workspace]\nmembers = [\"crates/core\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("backend/crates/core/Cargo.toml"),
            "[package]\nname = \"core\"\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("tools/cli")).unwrap();
        fs::write(
            dir.join("tools/cli/Cargo.toml"),
            "[package]\nname = \"cli\"\n",
        )
        .unwrap();

        // Go: two independent modules.
        fs::create_dir_all(dir.join("services/billing")).unwrap();
        fs::write(dir.join("services/billing/go.mod"), "module billing\n").unwrap();
        fs::create_dir_all(dir.join("services/auth")).unwrap();
        fs::write(dir.join("services/auth/go.mod"), "module auth\n").unwrap();

        // TypeScript: two independent apps with tsconfig.json and TS files (no root workspace).
        fs::create_dir_all(dir.join("apps/web/src")).unwrap();
        fs::write(dir.join("apps/web/tsconfig.json"), "{}\n").unwrap();
        fs::write(dir.join("apps/web/src/index.ts"), "export const x = 1;\n").unwrap();
        fs::create_dir_all(dir.join("apps/admin/src")).unwrap();
        fs::write(dir.join("apps/admin/tsconfig.json"), "{}\n").unwrap();
        fs::write(
            dir.join("apps/admin/src/index.tsx"),
            "export const y = 2;\n",
        )
        .unwrap();

        let targets = discover_index_targets(&dir);
        assert_eq!(
            targets,
            vec![
                IndexTarget {
                    pack_id: "go",
                    root: "services/auth".to_string(),
                },
                IndexTarget {
                    pack_id: "go",
                    root: "services/billing".to_string(),
                },
                IndexTarget {
                    pack_id: "rust",
                    root: "backend".to_string(),
                },
                IndexTarget {
                    pack_id: "rust",
                    root: "tools/cli".to_string(),
                },
                IndexTarget {
                    pack_id: "typescript",
                    root: "apps/admin".to_string(),
                },
                IndexTarget {
                    pack_id: "typescript",
                    root: "apps/web".to_string(),
                },
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ts_workspace_root_covers_nested_tsconfigs_when_root_has_tsconfig() {
        let dir = std::env::temp_dir().join(format!("topo_code_ts_ws_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        fs::create_dir_all(dir.join("packages/ui/src")).unwrap();
        fs::write(
            dir.join("package.json"),
            "{\"private\":true,\"workspaces\":[\"packages/*\"]}\n",
        )
        .unwrap();
        fs::write(dir.join("tsconfig.json"), "{}\n").unwrap();
        fs::write(dir.join("packages/ui/tsconfig.json"), "{}\n").unwrap();
        fs::write(
            dir.join("packages/ui/src/index.ts"),
            "export const a = 1;\n",
        )
        .unwrap();

        let targets = discover_index_targets(&dir);
        assert_eq!(
            targets,
            vec![IndexTarget {
                pack_id: "typescript",
                root: String::new(),
            }]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ts_workspace_without_root_tsconfig_discovers_nested_tsconfig_dirs() {
        let dir = std::env::temp_dir().join(format!(
            "topo_code_ts_ws_no_root_tsconfig_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        fs::create_dir_all(dir.join("apps/web/src")).unwrap();
        fs::write(
            dir.join("package.json"),
            "{\"private\":true,\"workspaces\":[\"apps/*\"]}\n",
        )
        .unwrap();
        fs::write(dir.join("apps/web/tsconfig.json"), "{}\n").unwrap();
        fs::write(dir.join("apps/web/src/index.ts"), "export const a = 1;\n").unwrap();

        let targets = discover_index_targets(&dir);
        assert_eq!(
            targets,
            vec![IndexTarget {
                pack_id: "typescript",
                root: "apps/web".to_string(),
            }]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_targets_to_those_containing_changed_paths() {
        let targets = vec![
            IndexTarget {
                pack_id: "go",
                root: "services/auth".to_string(),
            },
            IndexTarget {
                pack_id: "go",
                root: "services/billing".to_string(),
            },
            IndexTarget {
                pack_id: "rust",
                root: "backend".to_string(),
            },
        ];
        let changed = vec![
            "services/billing/handlers/invoice.go".to_string(),
            "README.md".to_string(),
        ];
        assert_eq!(
            filter_targets_for_paths(&targets, &changed),
            vec![IndexTarget {
                pack_id: "go",
                root: "services/billing".to_string(),
            }]
        );
        // Ensure prefix match respects directory boundaries (`services/auth` != `services/auth-v2`).
        let boundary = vec!["services/auth-v2/main.go".to_string()];
        assert!(filter_targets_for_paths(&targets, &boundary).is_empty());
    }
}
