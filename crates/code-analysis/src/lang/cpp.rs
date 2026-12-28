use super::c::{
    clean_include_path, dir_of, extension_of, join_path, matches_path_suffix, normalize_path,
    same_package_scope, target_matches_import_path, target_with_extension, under_root,
};
use super::{LanguageAdapter, LanguageId, node_text};
use code_model::{NodeKind, Visibility};
use tree_sitter::{Language, Node};

const CPP_SYMBOLS_SCM: &str = include_str!("../../queries/cpp/symbols.scm");
const CPP_IMPORTS_SCM: &str = include_str!("../../queries/cpp/imports.scm");
const CPP_CALLS_SCM: &str = include_str!("../../queries/cpp/calls.scm");

pub struct CppAdapter;

impl LanguageAdapter for CppAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Cpp
    }

    fn ts_language(&self) -> Language {
        tree_sitter_cpp::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (CPP_SYMBOLS_SCM, CPP_IMPORTS_SCM, CPP_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        node: Node<'a>,
        _sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        if let Some(parent) = node.parent()
            && parent.kind() == "template_declaration"
        {
            return Some((parent, false));
        }
        Some((node, false))
    }

    fn accepts_symbol(&self, node: Node, name_decl: Node, source: &str, sym_capture: &str) -> bool {
        let inner = effective_inner(node);
        match sym_capture {
            "symbol.function" => {
                if inner.kind() == "function_definition" {
                    return !is_inside_function_body(node);
                }
                if !matches!(inner.kind(), "declaration" | "field_declaration") {
                    return false;
                }
                if !declarator_is_function(name_decl) {
                    return false;
                }
                if is_inside_function_body(node) {
                    return false;
                }
                if !is_global_declaration_scope(node) && !is_class_member_scope(node) {
                    return false;
                }
                !has_matching_definition(node, name_decl, source)
            }
            "symbol.var" | "symbol.const" | "symbol.static" => match inner.kind() {
                "field_declaration" => {
                    if !is_class_member_scope(node) || is_inside_function_body(node) {
                        return false;
                    }
                    if declarator_is_function(name_decl) {
                        return false;
                    }
                    if !has_storage_class(inner, source, "static") {
                        return false;
                    }
                    let is_const = declaration_is_const(inner, name_decl, source);
                    match sym_capture {
                        "symbol.const" => is_const,
                        "symbol.static" => !is_const,
                        _ => false,
                    }
                }
                "declaration" => {
                    if declarator_is_function(name_decl) {
                        return false;
                    }
                    if is_inside_function_body(node) || !is_global_declaration_scope(node) {
                        return false;
                    }
                    let is_static = has_storage_class(inner, source, "static");
                    let is_const = declaration_is_const(inner, name_decl, source);
                    match sym_capture {
                        "symbol.static" => is_static,
                        "symbol.const" => !is_static && is_const,
                        _ => !is_static && !is_const,
                    }
                }
                _ => false,
            },
            "symbol.class" => {
                inner.kind() == "class_specifier"
                    && !is_inside_function_body(node)
                    && inner.child_by_field_name("body").is_some()
            }
            "symbol.struct" => {
                matches!(inner.kind(), "struct_specifier" | "union_specifier")
                    && !is_inside_function_body(node)
                    && inner.child_by_field_name("body").is_some()
            }
            "symbol.enum" => {
                inner.kind() == "enum_specifier"
                    && !is_inside_function_body(node)
                    && inner.child_by_field_name("body").is_some()
            }
            "symbol.type_alias" => {
                if is_inside_function_body(node) {
                    return false;
                }
                match inner.kind() {
                    "alias_declaration" => true,
                    "type_definition" => {
                        if let Some(specifier) = named_tag_specifier(inner)
                            && let Some(tag) = specifier.child_by_field_name("name")
                        {
                            let alias = find_name_node(name_decl).unwrap_or(name_decl);
                            if node_text(tag, source).trim() == node_text(alias, source).trim() {
                                return false;
                            }
                        }
                        true
                    }
                    _ => false,
                }
            }
            "symbol.macro" => matches!(inner.kind(), "preproc_def" | "preproc_function_def"),
            _ => true,
        }
    }

    fn resolve_symbol_name_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        find_name_node(node).unwrap_or(node)
    }

    fn refine_symbol_kind(&self, kind: NodeKind, owner_name: Option<&str>) -> NodeKind {
        if kind == NodeKind::Function && owner_name.is_some() {
            NodeKind::Method
        } else {
            kind
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        find_owner_name_impl(node, source)
    }

    fn detect_visibility(
        &self,
        node: Node,
        name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        let inner = effective_inner(node);
        if let Some(visibility) = class_member_visibility_from_ancestors(node, source) {
            return visibility;
        }

        if matches!(
            inner.kind(),
            "function_definition" | "declaration" | "field_declaration"
        ) && let Some(owner) = out_of_line_owner(node, source)
        {
            let member_name = node_text(name_node, source).trim();
            let root = root_of(node);
            if let Some(visibility) =
                find_declared_member_visibility(root, &owner, member_name, source)
            {
                return visibility;
            }
            if let Some(visibility) = find_class_default_visibility(root, &owner, source) {
                return visibility;
            }
            return Visibility::Public;
        }

        if has_storage_class(inner, source, "static") {
            Visibility::Private
        } else {
            Visibility::Public
        }
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let cleaned = clean_include_path(raw);
        if cleaned.is_empty() {
            Vec::new()
        } else {
            vec![cleaned]
        }
    }

    fn callee_name(&self, node: Node, source: &str) -> Option<String> {
        if matches!(
            node.kind(),
            "qualified_identifier" | "template_function" | "template_method"
        ) {
            let leaf = find_name_node(node).unwrap_or(node);
            let name = node_text(leaf, source).trim();
            return (!name.is_empty()).then(|| name.to_string());
        }
        let name = node_text(node, source).trim();
        (!name.is_empty()).then(|| name.to_string())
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
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier"
        ) {
            return parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == node.id());
        }
        if parent.kind() == "type_parameter_declaration" {
            return true;
        }
        if parent.kind() == "alias_declaration" {
            return parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == node.id());
        }
        let mut cur = node.parent();
        while let Some(ancestor) = cur {
            if ancestor.kind() == "type_definition" {
                return ancestor
                    .child_by_field_name("declarator")
                    .map(|d| find_name_node(d).unwrap_or(d))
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
            let resolved = join_path(importer_dir, &imp);
            if target_matches_import_path(&resolved, &target_norm) {
                return true;
            }
            for root in package_roots {
                let resolved = join_path(root, &imp);
                if target_matches_import_path(&resolved, &target_norm) {
                    return true;
                }
            }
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
                | "for_range_loop"
                | "while_statement"
                | "do_statement"
                | "switch_statement"
                | "lambda_expression"
                | "try_statement"
                | "catch_clause"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "string_literal" | "raw_string_literal" | "char_literal" | "concatenated_string"
        )
    }
}

fn effective_inner<'a>(node: Node<'a>) -> Node<'a> {
    if node.kind() == "template_declaration" {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if matches!(
                child.kind(),
                "function_definition"
                    | "declaration"
                    | "field_declaration"
                    | "class_specifier"
                    | "struct_specifier"
                    | "union_specifier"
                    | "enum_specifier"
                    | "alias_declaration"
                    | "type_definition"
            ) {
                return child;
            }
        }
    }
    node
}

fn is_name_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "type_identifier" | "field_identifier" | "destructor_name" | "operator_name"
    )
}

fn find_name_node<'a>(node: Node<'a>) -> Option<Node<'a>> {
    if is_name_kind(node.kind()) {
        return Some(node);
    }
    if matches!(
        node.kind(),
        "qualified_identifier" | "template_type" | "template_function" | "template_method"
    ) {
        if let Some(name) = node.child_by_field_name("name")
            && let Some(found) = find_name_node(name)
        {
            return Some(found);
        }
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
                | "template_parameter_list"
                | "template_argument_list"
                | "argument_list"
                | "initializer_list"
                | "field_declaration_list"
                | "enumerator_list"
                | "base_class_clause"
                | "compound_statement"
        ) {
            continue;
        }
        if let Some(name) = find_name_node(child) {
            return Some(name);
        }
    }
    None
}

fn declarator_is_function(node: Node) -> bool {
    match node.kind() {
        "function_declarator" => node.child_by_field_name("declarator").is_some_and(|inner| {
            matches!(
                inner.kind(),
                "identifier"
                    | "field_identifier"
                    | "destructor_name"
                    | "operator_name"
                    | "qualified_identifier"
                    | "template_function"
                    | "template_method"
                    | "type_identifier"
            )
        }),
        "pointer_declarator" | "reference_declarator" | "attributed_declarator" => node
            .child_by_field_name("declarator")
            .is_some_and(declarator_is_function),
        _ => false,
    }
}

fn find_function_declarator<'a>(node: Node<'a>) -> Option<Node<'a>> {
    match node.kind() {
        "function_declarator" => Some(node),
        "declaration"
        | "field_declaration"
        | "function_definition"
        | "init_declarator"
        | "pointer_declarator"
        | "reference_declarator"
        | "attributed_declarator"
        | "parenthesized_declarator" => node
            .child_by_field_name("declarator")
            .and_then(find_function_declarator),
        _ => None,
    }
}

fn has_storage_class(node: Node, source: &str, value: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|child| {
        child.kind() == "storage_class_specifier" && node_text(child, source).trim() == value
    })
}

fn has_const_qualifier(node: Node, source: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|child| {
        child.kind() == "type_qualifier"
            && matches!(
                node_text(child, source).trim(),
                "const" | "constexpr" | "consteval" | "constinit"
            )
    })
}

fn declaration_is_const(node: Node, name_decl: Node, source: &str) -> bool {
    if has_const_qualifier(node, source) {
        return true;
    }
    declarator_has_const_qualifier(name_decl, source)
}

fn declarator_has_const_qualifier(node: Node, source: &str) -> bool {
    if has_const_qualifier(node, source) {
        return true;
    }
    match node.kind() {
        "init_declarator"
        | "pointer_declarator"
        | "reference_declarator"
        | "array_declarator"
        | "function_declarator"
        | "parenthesized_declarator"
        | "attributed_declarator" => {
            node.child_by_field_name("declarator")
                .is_some_and(|inner| declarator_has_const_qualifier(inner, source))
                || {
                    let mut cursor = node.walk();
                    node.named_children(&mut cursor).any(|child| {
                        child.kind() == "type_qualifier"
                            && matches!(
                                node_text(child, source).trim(),
                                "const" | "constexpr" | "consteval" | "constinit"
                            )
                    })
                }
        }
        _ => false,
    }
}

fn named_tag_specifier(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|child| {
        matches!(
            child.kind(),
            "struct_specifier" | "union_specifier" | "enum_specifier"
        ) && child.child_by_field_name("name").is_some()
            && child.child_by_field_name("body").is_some()
    })
}

fn is_inside_function_body(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        if matches!(
            parent.kind(),
            "function_definition" | "compound_statement" | "lambda_expression"
        ) {
            return true;
        }
        cur = parent.parent();
    }
    false
}

fn is_global_declaration_scope(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "translation_unit" => return true,
            "namespace_definition"
            | "declaration_list"
            | "linkage_specification"
            | "template_declaration" => {}
            "field_declaration_list"
            | "function_definition"
            | "compound_statement"
            | "lambda_expression" => return false,
            "class_specifier" | "struct_specifier" | "union_specifier" => return false,
            _ => {}
        }
        cur = parent.parent();
    }
    false
}

fn is_class_member_scope(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "field_declaration_list" => {
                return parent.parent().is_some_and(|owner| {
                    matches!(
                        owner.kind(),
                        "class_specifier" | "struct_specifier" | "union_specifier"
                    )
                });
            }
            "function_definition"
            | "compound_statement"
            | "lambda_expression"
            | "translation_unit"
            | "namespace_definition" => return false,
            _ => {}
        }
        cur = parent.parent();
    }
    false
}

fn root_of(node: Node) -> Node {
    let mut cur = node;
    while let Some(parent) = cur.parent() {
        cur = parent;
    }
    cur
}

fn clean_scope_segment(text: &str) -> Option<String> {
    let cleaned: Vec<String> = text
        .trim()
        .split("::")
        .map(|segment| {
            let segment = segment.trim();
            match segment.find('<') {
                Some(idx) => segment[..idx].trim().to_string(),
                None => segment.to_string(),
            }
        })
        .filter(|segment| !segment.is_empty())
        .collect();
    (!cleaned.is_empty()).then(|| cleaned.join("::"))
}

fn qualified_owner_node(node: Node, source: &str) -> Option<String> {
    let mut cur = node;
    let mut last_scope: Option<String> = None;
    loop {
        if cur.kind() != "qualified_identifier" {
            break;
        }
        if let Some(scope) = cur.child_by_field_name("scope")
            && let Some(cleaned) = clean_scope_segment(node_text(scope, source))
        {
            last_scope = Some(cleaned);
        }
        match cur.child_by_field_name("name") {
            Some(name) if name.kind() == "qualified_identifier" => cur = name,
            _ => break,
        }
    }
    last_scope.map(|scope| {
        scope
            .rsplit("::")
            .next()
            .unwrap_or(scope.as_str())
            .trim()
            .to_string()
    })
}

fn out_of_line_owner(node: Node, source: &str) -> Option<String> {
    let inner = effective_inner(node);
    if !matches!(
        inner.kind(),
        "function_definition" | "declaration" | "field_declaration"
    ) {
        return None;
    }
    let fd = find_function_declarator(inner)?;
    let declarator = fd.child_by_field_name("declarator")?;
    if declarator.kind() != "qualified_identifier" {
        return None;
    }
    qualified_owner_node(declarator, source)
}

fn has_matching_definition(node: Node, name_decl: Node, source: &str) -> bool {
    let name_node = find_name_node(name_decl).unwrap_or(name_decl);
    let name = node_text(name_node, source).trim();
    let owner = find_owner_name_impl(node, source);
    let root = root_of(node);
    contains_matching_definition(root, owner.as_deref(), name, source)
}

fn contains_matching_definition(node: Node, owner: Option<&str>, name: &str, source: &str) -> bool {
    if node.kind() == "function_definition"
        && let Some(fd) = find_function_declarator(node)
        && let Some(declarator) = fd.child_by_field_name("declarator")
    {
        let leaf = find_name_node(declarator).unwrap_or(declarator);
        let def_name = node_text(leaf, source).trim();
        if def_name == name {
            let def_owner = find_owner_name_impl(node, source);
            if def_owner.as_deref() == owner {
                return true;
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if contains_matching_definition(child, owner, name, source) {
            return true;
        }
    }
    false
}

fn class_member_visibility_from_ancestors(node: Node, source: &str) -> Option<Visibility> {
    let mut member = node;
    while let Some(parent) = member.parent() {
        if parent.kind() == "field_declaration_list" {
            let owner = parent.parent()?;
            if !matches!(
                owner.kind(),
                "class_specifier" | "struct_specifier" | "union_specifier"
            ) {
                return None;
            }
            let default = if owner.kind() == "class_specifier" {
                Visibility::Private
            } else {
                Visibility::Public
            };
            return Some(scan_access_in_class_body(parent, member, default, source));
        }
        member = parent;
    }
    None
}

fn scan_access_in_class_body(
    body: Node,
    member: Node,
    default: Visibility,
    source: &str,
) -> Visibility {
    let mut current = default;
    let mut cursor = body.walk();
    for child in body.named_children(&mut cursor) {
        if child.id() == member.id()
            || (child.start_byte() <= member.start_byte() && member.end_byte() <= child.end_byte())
        {
            return current;
        }
        if child.kind() == "access_specifier" {
            current = parse_access_text(&node_text(child, source));
        }
    }
    current
}

fn parse_access_text(text: &str) -> Visibility {
    let text = text.trim().trim_end_matches(':').trim();
    match text {
        "public" => Visibility::Public,
        "protected" => Visibility::Internal,
        _ => Visibility::Private,
    }
}

fn find_class_default_visibility(root: Node, owner: &str, source: &str) -> Option<Visibility> {
    if matches!(
        root.kind(),
        "class_specifier" | "struct_specifier" | "union_specifier"
    ) && let Some(name_node) = root.child_by_field_name("name")
    {
        let leaf = find_name_node(name_node).unwrap_or(name_node);
        if node_text(leaf, source).trim() == owner {
            return Some(if root.kind() == "class_specifier" {
                Visibility::Private
            } else {
                Visibility::Public
            });
        }
    }
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if let Some(found) = find_class_default_visibility(child, owner, source) {
            return Some(found);
        }
    }
    None
}

fn find_declared_member_visibility(
    root: Node,
    owner: &str,
    member_name: &str,
    source: &str,
) -> Option<Visibility> {
    if matches!(
        root.kind(),
        "class_specifier" | "struct_specifier" | "union_specifier"
    ) && let Some(name_node) = root.child_by_field_name("name")
    {
        let leaf = find_name_node(name_node).unwrap_or(name_node);
        if node_text(leaf, source).trim() == owner
            && let Some(body) = root
                .child_by_field_name("body")
                .and_then(|body| (body.kind() == "field_declaration_list").then_some(body))
        {
            let default = if root.kind() == "class_specifier" {
                Visibility::Private
            } else {
                Visibility::Public
            };
            let mut current = default;
            let mut cursor = body.walk();
            for child in body.named_children(&mut cursor) {
                if child.kind() == "access_specifier" {
                    current = parse_access_text(&node_text(child, source));
                    continue;
                }
                let inner = effective_inner(child);
                if matches!(
                    inner.kind(),
                    "declaration" | "field_declaration" | "function_definition"
                ) && let Some(fd) = find_function_declarator(inner)
                    && let Some(declarator) = fd.child_by_field_name("declarator")
                {
                    let leaf = find_name_node(declarator).unwrap_or(declarator);
                    if node_text(leaf, source).trim() == member_name {
                        return Some(current);
                    }
                }
            }
        }
    }
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if let Some(found) = find_declared_member_visibility(child, owner, member_name, source) {
            return Some(found);
        }
    }
    None
}

fn find_owner_name_impl(node: Node, source: &str) -> Option<String> {
    let inner = effective_inner(node);
    if matches!(
        inner.kind(),
        "class_specifier" | "struct_specifier" | "union_specifier"
    ) && let Some(name) = inner.child_by_field_name("name")
        && name.kind() == "qualified_identifier"
    {
        return qualified_owner_node(name, source);
    }
    if matches!(
        inner.kind(),
        "function_definition" | "declaration" | "field_declaration"
    ) && let Some(fd) = find_function_declarator(inner)
        && let Some(declarator) = fd.child_by_field_name("declarator")
        && declarator.kind() == "qualified_identifier"
        && let Some(owner) = qualified_owner_node(declarator, source)
    {
        return Some(owner);
    }

    let mut cur = node.parent();
    while let Some(parent) = cur {
        if matches!(
            parent.kind(),
            "class_specifier" | "struct_specifier" | "union_specifier"
        ) && let Some(name) = parent.child_by_field_name("name")
        {
            let leaf = find_name_node(name).unwrap_or(name);
            let owner = node_text(leaf, source).trim();
            if !owner.is_empty() {
                return Some(owner.to_string());
            }
        }
        cur = parent.parent();
    }
    None
}
