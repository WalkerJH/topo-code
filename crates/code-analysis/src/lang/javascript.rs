use super::typescript::{
    collect_tsx_jsx_calls, ts_imp_matches_pkg, ts_module_key, ts_resolve_relative,
};
use super::{ExtractedCall, ExtractedSymbol, LanguageAdapter, LanguageId, node_text};
use crate::workspace::package_name_for_file;
use code_model::Visibility;
use tree_sitter::{Language, Node};

const JS_SYMBOLS_SCM: &str = include_str!("../../queries/javascript/symbols.scm");
const JS_IMPORTS_SCM: &str = include_str!("../../queries/javascript/imports.scm");
const JS_CALLS_SCM: &str = include_str!("../../queries/javascript/calls.scm");

pub struct JavaScriptAdapter {
    pub is_jsx: bool,
}

impl LanguageAdapter for JavaScriptAdapter {
    fn id(&self) -> LanguageId {
        if self.is_jsx {
            LanguageId::Jsx
        } else {
            LanguageId::JavaScript
        }
    }

    fn ts_language(&self) -> Language {
        tree_sitter_javascript::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (JS_SYMBOLS_SCM, JS_IMPORTS_SCM, JS_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        mut node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        // Function-valued `const`/`let`/`var` bindings are already captured as `symbol.function`;
        // skip them for variable captures so they aren't misclassified or duplicated.
        if matches!(sym_capture, "symbol.const" | "symbol.let" | "symbol.var") {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "variable_declarator"
                    && child.child_by_field_name("value").is_some_and(|v| {
                        matches!(
                            v.kind(),
                            "arrow_function" | "function_expression" | "generator_function"
                        )
                    })
                {
                    return None;
                }
            }
        }
        let mut exported = false;
        if let Some(parent) = node.parent()
            && parent.kind() == "export_statement"
        {
            exported = true;
            node = parent;
        }
        // Skip nested local functions/closures and local bindings inside functions/components
        // so they don't fragment the enclosing symbol.
        if matches!(
            sym_capture,
            "symbol.function" | "symbol.const" | "symbol.let" | "symbol.var"
        ) {
            let is_top_level = node.parent().is_some_and(|p| p.kind() == "program");
            if !is_top_level {
                return None;
            }
        }
        if sym_capture == "symbol.method" {
            let parent = node.parent()?;
            if parent.kind() == "class_body" {
                return Some((node, exported));
            }
            // Keep object-literal methods only when directly owned by a top-level variable
            // binding (e.g. `const handlers = { onClick() {} }`), inheriting its export status.
            if parent.kind() == "object"
                && let Some(binding) = parent.parent()
                && binding.kind() == "variable_declarator"
                && let Some(decl) = binding.parent()
                && let Some(scope) = decl.parent()
                && matches!(scope.kind(), "program" | "export_statement")
            {
                return Some((node, scope.kind() == "export_statement"));
            }
            return None;
        }
        Some((node, exported))
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let mut cur = node.parent();
        while let Some(parent) = cur {
            match parent.kind() {
                "class_declaration" => {
                    return parent
                        .child_by_field_name("name")
                        .map(|name_n| node_text(name_n, source).to_string());
                }
                "class" | "object" => {
                    return parent
                        .parent()
                        .filter(|binding| binding.kind() == "variable_declarator")
                        .and_then(|binding| binding.child_by_field_name("name"))
                        .map(|name_n| node_text(name_n, source).to_string());
                }
                _ => {}
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(
        &self,
        node: Node,
        name_node: Node,
        _source: &str,
        exported: bool,
    ) -> Visibility {
        if name_node.kind() == "private_property_identifier" {
            return Visibility::Private;
        }
        if exported {
            return Visibility::Public;
        }
        if node.kind() == "method_definition"
            && node.parent().is_some_and(|p| p.kind() == "class_body")
        {
            Visibility::Public
        } else {
            Visibility::Private
        }
    }

    fn has_fatal_parse_errors(&self, root: Node, symbols: &[ExtractedSymbol]) -> bool {
        if !root.has_error() {
            return false;
        }
        if symbols.is_empty() {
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
        // React components in both `.jsx` and `.js` files compose via JSX elements (`<Child />`).
        collect_tsx_jsx_calls(root, source, symbols, out);
    }

    fn type_ref_node_kinds(&self) -> &'static [&'static str] {
        &[]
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
            let alias = imp.trim_start_matches("@/").trim_start_matches('~');
            !alias.is_empty() && target_key.ends_with(alias.trim_start_matches('/'))
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        kind == "class_body"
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
                | "do_statement"
                | "switch_statement"
                | "arrow_function"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string" | "template_string" | "regex")
    }
}
