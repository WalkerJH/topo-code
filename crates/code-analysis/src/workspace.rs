use std::collections::{BTreeSet, HashMap};
use std::path::Path;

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
    "Package.swift",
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
    "crates",
    "packages",
    "apps",
    "services",
    "libs",
    "modules",
    "cmd",
    "internal",
    "pkg",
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
        if let Some(rest) = file.strip_prefix(root.as_str()).and_then(|r| r.strip_prefix('/')) {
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

/// Extracts a package/crate identifier for `target_file` if it lives in a discovered
/// package root or a `<container>/<pkg>/...` layout.
pub fn package_ident_for_file(target_file: &str, package_roots: &[String]) -> Option<String> {
    package_name_for_file(target_file, package_roots).map(|pkg| pkg.replace('-', "_"))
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
        fs::write(dir.join("backend/auth/pyproject.toml"), "[project]\nname = \"auth\"\n").unwrap();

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
}
