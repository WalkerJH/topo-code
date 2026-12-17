use super::{
    ExtractedCall, ExtractedSymbol, LanguageAdapter, LanguageId, find_enclosing_symbol, node_text,
};
use crate::workspace::package_name_for_file;
use code_model::Visibility;
use tree_sitter::{Language, Node};

const TS_SYMBOLS_SCM: &str = include_str!("../../queries/typescript/symbols.scm");
const TS_IMPORTS_SCM: &str = include_str!("../../queries/typescript/imports.scm");
const TS_CALLS_SCM: &str = include_str!("../../queries/typescript/calls.scm");

pub struct TypeScriptAdapter {
    pub is_tsx: bool,
}

impl LanguageAdapter for TypeScriptAdapter {
    fn id(&self) -> LanguageId {
        if self.is_tsx {
            LanguageId::Tsx
        } else {
            LanguageId::TypeScript
        }
    }

    fn ts_language(&self) -> Language {
        if self.is_tsx {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        }
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (TS_SYMBOLS_SCM, TS_IMPORTS_SCM, TS_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        mut node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        // Arrow-function `const`/`let` bindings are already captured as `symbol.function`;
        // skip them for `symbol.const`/`symbol.let` so they aren't misclassified or duplicated.
        if matches!(sym_capture, "symbol.const" | "symbol.let") {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "variable_declarator"
                    && child
                        .child_by_field_name("value")
                        .is_some_and(|v| v.kind() == "arrow_function")
                {
                    return None;
                }
            }
        }
        let mut exported = false;
        if let Some(parent) = node.parent() {
            if parent.kind() == "export_statement" {
                exported = true;
                node = parent;
            }
        }
        // Skip nested local functions/closures and local `const`/`let` bindings inside
        // functions/components so they don't fragment the enclosing symbol.
        if matches!(
            sym_capture,
            "symbol.function" | "symbol.const" | "symbol.let"
        ) {
            let is_top_level = node
                .parent()
                .is_some_and(|p| matches!(p.kind(), "program" | "module" | "internal_module"));
            if !is_top_level {
                return None;
            }
        }
        Some((node, exported))
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let mut cur = node.parent();
        while let Some(parent) = cur {
            if parent.kind() == "class_declaration" {
                if let Some(name_n) = parent.child_by_field_name("name") {
                    return Some(node_text(name_n, source).to_string());
                }
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(&self, node: Node, source: &str, exported: bool) -> Visibility {
        if exported {
            return Visibility::Public;
        }
        let text = node_text(node, source).trim_start();
        if text.starts_with("public ") {
            Visibility::Public
        } else if text.starts_with("protected ") {
            Visibility::Internal
        } else if text.starts_with("private ") {
            Visibility::Private
        } else if node.kind() == "method_definition" {
            Visibility::Public
        } else {
            Visibility::Private
        }
    }

    fn has_fatal_parse_errors(&self, root: Node, symbols: &[ExtractedSymbol]) -> bool {
        if !root.has_error() {
            return false;
        }
        if symbols.is_empty() || !self.is_tsx {
            return true;
        }
        fn has_non_jsx_error(node: Node, inside_jsx: bool) -> bool {
            if node.is_error() || node.is_missing() {
                return !inside_jsx;
            }
            let next_jsx = inside_jsx || matches!(node.kind(), "jsx_element" | "jsx_fragment");
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if has_non_jsx_error(child, next_jsx) {
                    return true;
                }
            }
            false
        }
        has_non_jsx_error(root, false)
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let cleaned = raw
            .trim()
            .trim_matches(|c| c == '"' || c == '\'' || c == '`')
            .to_string();
        vec![cleaned]
    }

    fn collect_extra_calls(
        &self,
        root: Node,
        source: &str,
        symbols: &[ExtractedSymbol],
        out: &mut Vec<ExtractedCall>,
    ) {
        if self.is_tsx {
            // React components compose via JSX elements (`<Child />`) rather than call expressions.
            collect_tsx_jsx_calls(root, source, symbols, out);
        }
    }

    fn is_type_declaration_name(&self, node: Node) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        let pk = parent.kind();
        if matches!(
            pk,
            "type_parameter" | "constrained_type_parameter" | "optional_type_parameter"
        ) {
            return true;
        }
        if matches!(
            pk,
            "interface_declaration"
                | "type_alias_declaration"
                | "class_declaration"
                | "enum_declaration"
        ) {
            if let Some(name_node) = parent.child_by_field_name("name") {
                return name_node.id() == node.id();
            }
        }
        false
    }

    fn import_matches_file(
        &self,
        importing_file: &str,
        target_file: &str,
        _symbol_name: &str,
        imports: &[&str],
        package_roots: &[String],
    ) -> bool {
        let target_key = ts_module_key(target_file);
        let base_dir = importing_file
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let pkg_name = package_name_for_file(target_file, package_roots);

        imports.iter().any(|raw_imp| {
            let imp = raw_imp
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == '`');
            if imp.is_empty() {
                return false;
            }
            if imp.starts_with('.') {
                return ts_resolve_relative(base_dir, imp) == target_key;
            }
            if pkg_name.is_some_and(|pkg| ts_imp_matches_pkg(imp, pkg)) {
                return true;
            }
            // Path aliases such as `@/lib/foo` or monorepo-root imports.
            let alias = imp.trim_start_matches("@/").trim_start_matches('~');
            !alias.is_empty() && target_key.ends_with(alias.trim_start_matches('/'))
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "interface_body" | "class_body" | "enum_body" | "object_type"
        )
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        kind == "statement_block"
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "try_statement"
                | "if_statement"
                | "for_statement"
                | "for_in_statement"
                | "while_statement"
                | "switch_statement"
                | "arrow_function"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string" | "template_string" | "regex")
    }
}

fn collect_tsx_jsx_calls(
    node: Node,
    source: &str,
    symbols: &[ExtractedSymbol],
    out: &mut Vec<ExtractedCall>,
) {
    let kind = node.kind();
    if kind == "jsx_opening_element" || kind == "jsx_self_closing_element" {
        if let Some(name_node) = node.child_by_field_name("name") {
            let raw_untrimmed = node_text(name_node, source);
            let raw = raw_untrimmed.trim();
            // Only treat capitalized JSX tags (components, not intrinsic HTML tags like `div`).
            let callee = raw.rsplit('.').next().unwrap_or(raw);
            if callee
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
            {
                let trimmed_end = raw_untrimmed.trim_end().len();
                let byte_offset = name_node.start_byte() + trimmed_end.saturating_sub(callee.len());
                let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
                out.push(ExtractedCall {
                    callee: callee.to_string(),
                    qualifier: None,
                    byte_offset,
                    enclosing_symbol,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tsx_jsx_calls(child, source, symbols, out);
    }
}

fn ts_module_key(file: &str) -> String {
    let mut key = file.trim_start_matches("./").to_string();
    for ext in [".tsx", ".ts", ".mts", ".cts", ".jsx", ".js", ".mjs", ".cjs"] {
        if let Some(stripped) = key.strip_suffix(ext) {
            key = stripped.to_string();
            break;
        }
    }
    if let Some(stripped) = key.strip_suffix("/index") {
        key = stripped.to_string();
    }
    key
}

fn ts_resolve_relative(base_dir: &str, specifier: &str) -> String {
    let mut parts: Vec<&str> = base_dir
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    for part in specifier.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    ts_module_key(&joined)
}

fn ts_imp_matches_pkg(imp: &str, pkg: &str) -> bool {
    let ib = imp.trim_start_matches('@').as_bytes();
    let pb = pkg.as_bytes();
    if ib.len() < pb.len() {
        return false;
    }
    for i in 0..pb.len() {
        let p = if pb[i] == b'-' { b'_' } else { pb[i] };
        let c = if matches!(ib[i], b'/' | b'-') {
            b'_'
        } else {
            ib[i]
        };
        if p != c {
            return false;
        }
    }
    ib.len() == pb.len() || matches!(ib[pb.len()], b'_' | b'/' | b'-')
}
