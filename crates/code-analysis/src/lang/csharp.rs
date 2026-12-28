use super::{LanguageAdapter, LanguageId, node_text};
use code_model::{NodeKind, Visibility};
use tree_sitter::{Language, Node};

const CSHARP_SYMBOLS_SCM: &str = include_str!("../../queries/csharp/symbols.scm");
const CSHARP_IMPORTS_SCM: &str = include_str!("../../queries/csharp/imports.scm");
const CSHARP_CALLS_SCM: &str = include_str!("../../queries/csharp/calls.scm");

pub struct CSharpAdapter;

impl LanguageAdapter for CSharpAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::CSharp
    }

    fn ts_language(&self) -> Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (CSHARP_SYMBOLS_SCM, CSHARP_IMPORTS_SCM, CSHARP_CALLS_SCM)
    }

    fn accepts_symbol(
        &self,
        node: Node,
        _name_decl: Node,
        source: &str,
        sym_capture: &str,
    ) -> bool {
        match sym_capture {
            "symbol.class" => {
                matches!(node.kind(), "class_declaration" | "record_declaration")
                    && is_type_declaration_scope(node)
            }
            "symbol.struct" => {
                node.kind() == "struct_declaration" && is_type_declaration_scope(node)
            }
            "symbol.interface" => {
                node.kind() == "interface_declaration" && is_type_declaration_scope(node)
            }
            "symbol.enum" => node.kind() == "enum_declaration" && is_type_declaration_scope(node),
            "symbol.type_alias" => {
                node.kind() == "delegate_declaration" && is_type_declaration_scope(node)
            }
            "symbol.function" => {
                matches!(
                    node.kind(),
                    "method_declaration" | "constructor_declaration"
                ) && is_type_member_scope(node)
            }
            "symbol.const" => {
                node.kind() == "field_declaration"
                    && is_type_member_scope(node)
                    && has_modifier(node, source, "const")
            }
            "symbol.static" => {
                node.kind() == "field_declaration"
                    && is_type_member_scope(node)
                    && has_modifier(node, source, "static")
                    && !has_modifier(node, source, "const")
            }
            "symbol.var" => {
                node.kind() == "property_declaration"
                    && is_type_member_scope(node)
                    && (is_interface_member(node)
                        || has_modifier(node, source, "abstract")
                        || has_modifier(node, source, "static"))
            }
            _ => true,
        }
    }

    fn refine_symbol_kind(&self, kind: NodeKind, owner_name: Option<&str>) -> NodeKind {
        if kind == NodeKind::Function && owner_name.is_some() {
            NodeKind::Method
        } else {
            kind
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let mut cur = node.parent();
        while let Some(parent) = cur {
            if is_type_declaration_kind(parent.kind())
                && let Some(name) = parent.child_by_field_name("name")
            {
                let owner = node_text(name, source).trim();
                if !owner.is_empty() {
                    return Some(owner.to_string());
                }
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        if is_type_declaration_kind(node.kind()) {
            return type_visibility(node, source);
        }
        if let Some(owner) = containing_type(node)
            && owner.kind() == "interface_declaration"
        {
            if has_modifier(node, source, "private") && !has_modifier(node, source, "protected") {
                return Visibility::Private;
            }
            if has_modifier(node, source, "protected") || has_modifier(node, source, "internal") {
                return Visibility::Internal;
            }
            return Visibility::Public;
        }
        member_visibility(node, source)
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let mut s = raw.trim().trim_end_matches(';').trim();
        if let Some(rest) = s.strip_prefix("global")
            && rest.starts_with(char::is_whitespace)
        {
            s = rest.trim();
        }
        if let Some(rest) = s.strip_prefix("using")
            && rest.starts_with(char::is_whitespace)
        {
            s = rest.trim();
        }
        if let Some((_, rhs)) = s.split_once('=') {
            s = rhs.trim();
        }
        if let Some(rest) = s.strip_prefix("static")
            && rest.starts_with(char::is_whitespace)
        {
            s = rest.trim();
        }
        let target: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let target = target.replace("::", ".");
        let target = target
            .strip_prefix("global.")
            .unwrap_or(&target)
            .to_string();
        if target.is_empty() {
            Vec::new()
        } else {
            vec![target]
        }
    }

    fn is_type_ref_node(&self, node: Node) -> bool {
        csharp_is_type_ref_identifier(node)
    }

    fn is_type_declaration_name(&self, node: Node) -> bool {
        if node.kind() != "identifier" {
            return false;
        }
        let Some(parent) = node.parent() else {
            return false;
        };
        if is_type_declaration_kind(parent.kind()) {
            return parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == node.id());
        }
        matches!(parent.kind(), "type_parameter" | "enum_member_declaration")
    }

    fn import_matches_file(
        &self,
        importing_file: &str,
        target_file: &str,
        symbol_name: &str,
        imports: &[&str],
        _package_roots: &[String],
    ) -> bool {
        if file_dir(importing_file) == file_dir(target_file) {
            return true;
        }

        let target_class = csharp_type_key(target_file);
        let target_pkg = file_dir(target_file).replace('/', ".");

        imports.iter().any(|raw_imp| {
            let imp = raw_imp
                .trim()
                .trim_end_matches(';')
                .trim()
                .strip_prefix("static ")
                .unwrap_or(raw_imp.trim())
                .trim();
            if imp.is_empty() {
                return false;
            }
            if fqn_matches(&target_class, imp)
                || target_class.starts_with(&format!("{imp}."))
                || fqn_matches(&target_pkg, imp)
            {
                return true;
            }
            if let Some(pkg) = imp.strip_suffix(".*") {
                return fqn_matches(&target_pkg, pkg) || fqn_matches(&target_class, pkg);
            }
            if let Some((owner, member)) = imp.rsplit_once('.')
                && !symbol_name.is_empty()
                && member == symbol_name
                && fqn_matches(&target_pkg, owner)
            {
                return true;
            }
            let mut prefix = imp;
            while let Some((owner, _member)) = prefix.rsplit_once('.') {
                if fqn_matches(&target_class, owner) {
                    return true;
                }
                prefix = owner;
            }
            false
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(kind, "declaration_list" | "enum_member_declaration_list")
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        kind == "block"
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "if_statement"
                | "for_statement"
                | "foreach_statement"
                | "while_statement"
                | "do_statement"
                | "switch_statement"
                | "switch_expression"
                | "lambda_expression"
                | "try_statement"
                | "catch_clause"
                | "using_statement"
                | "lock_statement"
                | "fixed_statement"
                | "checked_statement"
                | "unsafe_statement"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "string_literal"
                | "verbatim_string_literal"
                | "raw_string_literal"
                | "character_literal"
                | "interpolated_string_expression"
        )
    }
}

fn is_type_declaration_kind(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "delegate_declaration"
    )
}

fn containing_type(node: Node) -> Option<Node> {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        if is_type_declaration_kind(parent.kind()) {
            return Some(parent);
        }
        cur = parent.parent();
    }
    None
}

fn is_type_declaration_scope(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "compilation_unit" | "file_scoped_namespace_declaration" | "namespace_declaration" => {
                return true;
            }
            "declaration_list" => {
                if let Some(gp) = parent.parent()
                    && (gp.kind() == "namespace_declaration" || is_type_declaration_kind(gp.kind()))
                {
                    return true;
                }
            }
            "block"
            | "accessor_declaration"
            | "method_declaration"
            | "constructor_declaration"
            | "local_function_statement"
            | "lambda_expression"
            | "anonymous_method_expression" => return false,
            _ => {}
        }
        cur = parent.parent();
    }
    false
}

fn is_type_member_scope(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    parent.kind() == "declaration_list"
        && parent
            .parent()
            .is_some_and(|gp| is_type_declaration_kind(gp.kind()))
}

fn is_interface_member(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == "declaration_list"
            && p.parent()
                .is_some_and(|gp| gp.kind() == "interface_declaration")
    })
}

fn has_modifier(node: Node, source: &str, keyword: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| child.kind() == "modifier" && node_text(child, source).trim() == keyword)
}

fn type_visibility(node: Node, source: &str) -> Visibility {
    if has_modifier(node, source, "private") && !has_modifier(node, source, "protected") {
        return Visibility::Private;
    }
    if has_modifier(node, source, "file") {
        return Visibility::Private;
    }
    if has_modifier(node, source, "protected") || has_modifier(node, source, "internal") {
        return Visibility::Internal;
    }
    if has_modifier(node, source, "public") {
        return Visibility::Public;
    }
    if containing_type(node).is_some() {
        Visibility::Private
    } else {
        Visibility::Internal
    }
}

fn member_visibility(node: Node, source: &str) -> Visibility {
    if has_modifier(node, source, "private") && !has_modifier(node, source, "protected") {
        return Visibility::Private;
    }
    if has_modifier(node, source, "protected") || has_modifier(node, source, "internal") {
        return Visibility::Internal;
    }
    if has_modifier(node, source, "public") {
        return Visibility::Public;
    }
    Visibility::Private
}

fn file_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn csharp_type_key(file: &str) -> String {
    file.strip_suffix(".cs").unwrap_or(file).replace('/', ".")
}

fn fqn_matches(target: &str, imp: &str) -> bool {
    !target.is_empty() && !imp.is_empty() && (target == imp || target.ends_with(&format!(".{imp}")))
}

fn csharp_is_type_ref_identifier(node: Node) -> bool {
    if node.kind() != "identifier" {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent
        .child_by_field_name("type")
        .is_some_and(|ty| ty.id() == node.id())
    {
        return true;
    }
    if parent
        .child_by_field_name("returns")
        .is_some_and(|ty| ty.id() == node.id())
    {
        return true;
    }
    if matches!(parent.kind(), "is_expression" | "as_expression")
        && parent
            .child_by_field_name("right")
            .is_some_and(|right| right.id() == node.id())
    {
        return true;
    }
    match parent.kind() {
        "type_argument_list" | "base_list" | "tuple_type" | "tuple_element" => true,
        "generic_name" => csharp_type_wrapper_is_type_context(parent),
        "qualified_name" | "alias_qualified_name" => {
            let mut top = parent;
            while let Some(grandparent) = top.parent()
                && matches!(
                    grandparent.kind(),
                    "qualified_name" | "alias_qualified_name"
                )
            {
                top = grandparent;
            }
            let mut leaf = top;
            while leaf.kind() != "identifier" {
                let Some(name) = leaf.child_by_field_name("name") else {
                    return false;
                };
                leaf = name;
            }
            leaf.id() == node.id() && csharp_type_wrapper_is_type_context(top)
        }
        "nullable_type" | "array_type" | "pointer_type" => {
            csharp_type_wrapper_is_type_context(parent)
        }
        _ => false,
    }
}

fn csharp_type_wrapper_is_type_context(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent
        .child_by_field_name("type")
        .is_some_and(|ty| ty.id() == node.id())
    {
        return true;
    }
    if parent
        .child_by_field_name("returns")
        .is_some_and(|ty| ty.id() == node.id())
    {
        return true;
    }
    if matches!(parent.kind(), "is_expression" | "as_expression")
        && parent
            .child_by_field_name("right")
            .is_some_and(|right| right.id() == node.id())
    {
        return true;
    }
    match parent.kind() {
        "type_argument_list" | "base_list" | "tuple_type" | "tuple_element" => true,
        "generic_name"
        | "qualified_name"
        | "alias_qualified_name"
        | "nullable_type"
        | "array_type"
        | "pointer_type" => csharp_type_wrapper_is_type_context(parent),
        _ => false,
    }
}
