use super::{LanguageAdapter, LanguageId, node_text};
use code_model::Visibility;
use tree_sitter::{Language, Node};

const C_SYMBOLS_SCM: &str = include_str!("../../queries/c/symbols.scm");
const C_IMPORTS_SCM: &str = include_str!("../../queries/c/imports.scm");
const C_CALLS_SCM: &str = include_str!("../../queries/c/calls.scm");

pub struct CAdapter;

impl LanguageAdapter for CAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::C
    }

    fn ts_language(&self) -> Language {
        tree_sitter_c::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (C_SYMBOLS_SCM, C_IMPORTS_SCM, C_CALLS_SCM)
    }

    fn accepts_symbol(&self, node: Node, name_decl: Node, source: &str, sym_capture: &str) -> bool {
        if sym_capture != "symbol.macro" && !is_file_scope(node) {
            return false;
        }

        match sym_capture {
            "symbol.function" => {
                if node.kind() == "function_definition" {
                    return true;
                }
                node.kind() == "declaration" && declarator_is_function_prototype(name_decl)
            }
            "symbol.var" | "symbol.const" | "symbol.static" => {
                if node.kind() != "declaration" || declarator_is_function_prototype(name_decl) {
                    return false;
                }
                let is_static = has_storage_class(node, source, "static");
                let is_const = declaration_is_const(node, name_decl, source);
                match sym_capture {
                    "symbol.static" => is_static,
                    "symbol.const" => !is_static && is_const,
                    _ => !is_static && !is_const,
                }
            }
            "symbol.type_alias" => {
                if node.kind() != "type_definition" {
                    return false;
                }
                // `typedef struct Foo { ... } Foo;` defines one type; keep the
                // struct/union/enum symbol and suppress the duplicate alias.
                if let Some(specifier) = named_definition_specifier(node)
                    && let Some(tag) = specifier.child_by_field_name("name")
                {
                    let alias = resolve_declarator_name(name_decl);
                    if node_text(tag, source).trim() == node_text(alias, source).trim() {
                        return false;
                    }
                }
                true
            }
            "symbol.struct" | "symbol.enum" => {
                matches!(
                    node.kind(),
                    "struct_specifier" | "union_specifier" | "enum_specifier"
                )
            }
            "symbol.macro" => matches!(node.kind(), "preproc_def" | "preproc_function_def"),
            _ => true,
        }
    }

    fn resolve_symbol_name_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        find_name_node(node).unwrap_or(node)
    }

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        if has_storage_class(node, source, "static") {
            Visibility::Private
        } else {
            Visibility::Public
        }
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let mut s = raw.trim();
        if let Some(rest) = s.strip_prefix("#include") {
            s = rest.trim();
        }
        if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
            || (s.starts_with('<') && s.ends_with('>') && s.len() >= 2)
        {
            s = &s[1..s.len() - 1];
        }
        let cleaned = s.trim().replace('\\', "/");
        if cleaned.is_empty() {
            Vec::new()
        } else {
            vec![cleaned]
        }
    }

    fn is_type_declaration_name(&self, node: Node) -> bool {
        if node.kind() != "type_identifier" {
            return false;
        }
        let Some(parent) = node.parent() else {
            return false;
        };
        if matches!(
            parent.kind(),
            "struct_specifier" | "union_specifier" | "enum_specifier"
        ) {
            return parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == node.id())
                && parent.child_by_field_name("body").is_some();
        }

        let mut cur = node.parent();
        while let Some(ancestor) = cur {
            if ancestor.kind() == "type_definition" {
                return ancestor
                    .child_by_field_name("declarator")
                    .map(resolve_declarator_name)
                    .is_some_and(|name| name.id() == node.id());
            }
            if matches!(
                ancestor.kind(),
                "function_definition" | "declaration" | "compound_statement"
            ) {
                break;
            }
            cur = ancestor.parent();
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
        let importing_norm = normalize_path(importing_file);
        let target_norm = normalize_path(target_file);
        let importer_dir = dir_of(&importing_norm);

        for raw in imports {
            let imp = clean_include_path(raw);
            if imp.is_empty() {
                continue;
            }

            // Direct resolution relative to the including file.
            let resolved = join_path(importer_dir, &imp);
            if target_matches_import_path(&resolved, &target_norm) {
                return true;
            }

            // Resolution relative to each package root.
            for root in package_roots {
                let resolved = join_path(root, &imp);
                if target_matches_import_path(&resolved, &target_norm) {
                    return true;
                }
            }

            // Suffix matching for include-root layouts where package root metadata
            // is unavailable (e.g. `#include "billing/invoice.h"` resolving to
            // `include/billing/invoice.h`). Header includes also link to the
            // corresponding source file with the same relative stem.
            let imp_norm = normalize_path(&imp);
            if imp_norm.is_empty()
                || imp_norm.starts_with('/')
                || imp_norm.split('/').any(|segment| segment == "..")
            {
                continue;
            }
            if !same_package_scope(&importing_norm, &target_norm, package_roots) {
                continue;
            }
            if matches_path_suffix(&target_norm, &imp_norm) {
                return true;
            }
            let ext = extension_of(&imp_norm);
            let target_swapped = target_with_extension(&target_norm, ext);
            let cross_extension_allowed = imp_norm.contains('/')
                || dir_of(&target_norm) == importer_dir
                || package_roots.iter().any(|root| {
                    under_root(&importing_norm, root) && under_root(&target_norm, root)
                });
            if cross_extension_allowed && matches_path_suffix(&target_swapped, &imp_norm) {
                return true;
            }
        }
        false
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        kind == "field_declaration_list"
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        kind == "compound_statement"
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "if_statement"
                | "for_statement"
                | "while_statement"
                | "do_statement"
                | "switch_statement"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string_literal" | "char_literal")
    }
}

fn is_name_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "type_identifier" | "field_identifier" | "statement_identifier"
    )
}

fn find_name_node<'a>(node: Node<'a>) -> Option<Node<'a>> {
    if is_name_kind(node.kind()) {
        return Some(node);
    }
    if let Some(declarator) = node.child_by_field_name("declarator")
        && let Some(name) = find_name_node(declarator)
    {
        return Some(name);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "parameter_list"
                | "preproc_params"
                | "argument_list"
                | "initializer_list"
                | "field_declaration_list"
                | "enumerator_list"
        ) {
            continue;
        }
        if let Some(name) = find_name_node(child) {
            return Some(name);
        }
    }
    None
}

fn resolve_declarator_name<'a>(node: Node<'a>) -> Node<'a> {
    find_name_node(node).unwrap_or(node)
}

fn is_file_scope(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "translation_unit" => return true,
            "compound_statement"
            | "field_declaration_list"
            | "function_definition"
            | "parameter_list"
            | "enumerator_list"
            | "initializer_list" => return false,
            _ => {}
        }
        cur = parent.parent();
    }
    false
}

/// Returns true when a declaration declarator introduces a function rather than
/// a function-pointer variable. Examples:
/// - `int add(int);` -> function
/// - `char *format(int);` -> function
/// - `int (*callback)(int);` -> variable (false)
fn declarator_is_function_prototype(node: Node) -> bool {
    match node.kind() {
        "function_declarator" => node
            .child_by_field_name("declarator")
            .is_some_and(|inner| inner.kind() == "identifier"),
        "pointer_declarator" => node
            .child_by_field_name("declarator")
            .is_some_and(declarator_is_function_prototype),
        "attributed_declarator" => node
            .named_child(0)
            .is_some_and(declarator_is_function_prototype),
        _ => false,
    }
}

fn has_storage_class(node: Node, source: &str, value: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|child| {
        child.kind() == "storage_class_specifier" && node_text(child, source).trim() == value
    })
}

fn declaration_is_const(node: Node, name_decl: Node, source: &str) -> bool {
    if has_type_qualifier(node, source, "const") {
        return true;
    }
    declarator_has_type_qualifier(name_decl, source, "const")
}

fn has_type_qualifier(node: Node, source: &str, value: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| child.kind() == "type_qualifier" && node_text(child, source).trim() == value)
}

fn declarator_has_type_qualifier(node: Node, source: &str, value: &str) -> bool {
    if has_type_qualifier(node, source, value) {
        return true;
    }
    match node.kind() {
        "init_declarator" => node
            .child_by_field_name("declarator")
            .is_some_and(|inner| declarator_has_type_qualifier(inner, source, value)),
        "pointer_declarator"
        | "function_declarator"
        | "array_declarator"
        | "parenthesized_declarator"
        | "attributed_declarator" => {
            node.child_by_field_name("declarator")
                .is_some_and(|inner| declarator_has_type_qualifier(inner, source, value))
                || node
                    .named_child(0)
                    .filter(|inner| inner.kind() != "type_qualifier")
                    .is_some_and(|inner| declarator_has_type_qualifier(inner, source, value))
        }
        _ => false,
    }
}

fn named_definition_specifier(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|child| {
        matches!(
            child.kind(),
            "struct_specifier" | "union_specifier" | "enum_specifier"
        ) && child.child_by_field_name("name").is_some()
            && child.child_by_field_name("body").is_some()
    })
}

pub(crate) fn clean_include_path(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("#include") {
        s = rest.trim();
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('<') && s.ends_with('>') && s.len() >= 2)
    {
        s = &s[1..s.len() - 1];
    }
    s.trim().replace('\\', "/")
}

pub(crate) fn normalize_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let absolute = replaced.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in replaced.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last() {
                    if *last != ".." {
                        parts.pop();
                    } else if !absolute {
                        parts.push("..");
                    }
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

pub(crate) fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_stem(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name)
}

pub(crate) fn extension_of(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}

pub(crate) fn join_path(base: &str, rel: &str) -> String {
    if rel.starts_with('/') {
        normalize_path(rel)
    } else if base.is_empty() {
        normalize_path(rel)
    } else {
        normalize_path(&format!("{base}/{rel}"))
    }
}

pub(crate) fn target_with_extension(target: &str, ext: &str) -> String {
    if ext.is_empty() {
        return target.to_string();
    }
    let dir = dir_of(target);
    let stem = file_stem(target);
    if dir.is_empty() {
        format!("{stem}.{ext}")
    } else {
        format!("{dir}/{stem}.{ext}")
    }
}

pub(crate) fn target_matches_import_path(resolved: &str, target: &str) -> bool {
    if resolved == target {
        return true;
    }
    // A header include also links to the corresponding implementation file
    // located alongside it with the same stem.
    dir_of(resolved) == dir_of(target) && file_stem(resolved) == file_stem(target)
}

pub(crate) fn matches_path_suffix(path: &str, imp: &str) -> bool {
    path == imp || path.ends_with(&format!("/{imp}"))
}

pub(crate) fn under_root(file: &str, root: &str) -> bool {
    let normalized = normalize_path(root);
    normalized.is_empty() || file == normalized || file.starts_with(&format!("{normalized}/"))
}

pub(crate) fn same_package_scope(importing: &str, target: &str, package_roots: &[String]) -> bool {
    if package_roots.is_empty() {
        return true;
    }
    let importing_root = package_roots
        .iter()
        .filter(|root| under_root(importing, root))
        .max_by_key(|root| root.len());
    let target_root = package_roots
        .iter()
        .filter(|root| under_root(target, root))
        .max_by_key(|root| root.len());
    match (importing_root, target_root) {
        (Some(a), Some(b)) => normalize_path(a) == normalize_path(b),
        _ => true,
    }
}
