use super::{LanguageAdapter, LanguageId, node_text};
use code_model::{NodeKind, Visibility};
use tree_sitter::{Language, Node};

const PY_SYMBOLS_SCM: &str = include_str!("../../queries/python/symbols.scm");
const PY_IMPORTS_SCM: &str = include_str!("../../queries/python/imports.scm");
const PY_CALLS_SCM: &str = include_str!("../../queries/python/calls.scm");

pub struct PythonAdapter;

impl LanguageAdapter for PythonAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Python
    }

    fn ts_language(&self) -> Language {
        tree_sitter_python::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (PY_SYMBOLS_SCM, PY_IMPORTS_SCM, PY_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        mut node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        if sym_capture == "symbol.var" {
            // Keep module-level assignments only so local variables and class attributes
            // do not fragment enclosing functions/classes.
            return node
                .parent()
                .is_some_and(|p| p.kind() == "module")
                .then_some((node, false));
        }

        if let Some(parent) = node.parent()
            && parent.kind() == "decorated_definition"
        {
            node = parent;
        }

        let parent = node.parent()?;
        match parent.kind() {
            "module" => Some((node, false)),
            // Allow methods and nested classes directly inside a class body; skip nested
            // functions/classes inside functions so they don't fragment the enclosing symbol.
            "block"
                if parent
                    .parent()
                    .is_some_and(|gp| gp.kind() == "class_definition") =>
            {
                Some((node, false))
            }
            _ => None,
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let parent = node.parent()?;
        if parent.kind() != "block" {
            return None;
        }
        let class_node = parent.parent()?;
        if class_node.kind() != "class_definition" {
            return None;
        }
        class_node
            .child_by_field_name("name")
            .map(|n| node_text(n, source).trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn refine_symbol_kind(&self, kind: NodeKind, owner_name: Option<&str>) -> NodeKind {
        if kind == NodeKind::Function && owner_name.is_some() {
            NodeKind::Method
        } else {
            kind
        }
    }

    fn detect_visibility(
        &self,
        _node: Node,
        name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        let name = node_text(name_node, source).trim();
        // Python dunder hooks (`__init__`, `__repr__`, `__all__`) are part of the public
        // protocol; single-underscore (`_helper`) and name-mangled (`__secret`) names are private.
        if name.starts_with("__") && name.ends_with("__") && name.len() >= 4 {
            Visibility::Public
        } else if name.starts_with('_') {
            Visibility::Private
        } else {
            Visibility::Public
        }
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        vec![raw.trim().to_string()]
    }

    fn type_ref_node_kinds(&self) -> &'static [&'static str] {
        &[]
    }

    fn import_matches_file(
        &self,
        importing_file: &str,
        target_file: &str,
        symbol_name: &str,
        imports: &[&str],
        _package_roots: &[String],
    ) -> bool {
        let target_mod = py_module_key(target_file);
        let base_dir = importing_file
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");

        imports.iter().any(|raw_imp| {
            let imp = raw_imp.trim();
            if imp.is_empty() {
                return false;
            }
            if imp.starts_with('.') {
                let Some(resolved) = py_resolve_relative(base_dir, imp) else {
                    return false;
                };
                if resolved == target_mod {
                    return true;
                }
                // `from . import helper` can refer to a sibling module `helper.py`.
                let imp_rest = imp.trim_start_matches('.');
                if imp_rest.is_empty() && !symbol_name.is_empty() {
                    let candidate = if resolved.is_empty() {
                        symbol_name.to_string()
                    } else {
                        format!("{resolved}.{symbol_name}")
                    };
                    return candidate == target_mod;
                }
                return false;
            }
            if target_mod == imp || target_mod.ends_with(&format!(".{imp}")) {
                return true;
            }
            // `from pkg.sub import mod` where `mod.py` is the target file.
            if !symbol_name.is_empty() {
                let with_sym = format!("{imp}.{symbol_name}");
                if target_mod == with_sym || target_mod.ends_with(&format!(".{with_sym}")) {
                    return true;
                }
            }
            false
        })
    }

    fn is_member_container_kind(&self, _kind: &str) -> bool {
        false
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        kind == "block"
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "with_statement"
                | "try_statement"
                | "if_statement"
                | "for_statement"
                | "while_statement"
                | "match_statement"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        kind == "string"
    }
}

fn py_module_key(file: &str) -> String {
    let trimmed = file.strip_suffix(".py").unwrap_or(file);
    let trimmed = trimmed.strip_suffix("/__init__").unwrap_or(trimmed);
    let trimmed = if trimmed == "__init__" { "" } else { trimmed };
    trimmed.replace('/', ".")
}

fn py_resolve_relative(base_dir: &str, specifier: &str) -> Option<String> {
    let level = specifier.bytes().take_while(|&b| b == b'.').count();
    if level == 0 {
        return None;
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    // level 1 (`.`) stays in `base_dir`; level 2 (`..`) pops one directory.
    let pops = level - 1;
    if pops > parts.len() {
        return None;
    }
    parts.truncate(parts.len() - pops);
    let rest = &specifier[level..];
    for seg in rest.split('.').filter(|s| !s.is_empty()) {
        parts.push(seg);
    }
    Some(parts.join("."))
}
