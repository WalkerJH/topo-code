use super::{LanguageAdapter, LanguageId, node_text};
use code_model::Visibility;
use tree_sitter::{Language, Node};

const KOTLIN_SYMBOLS_SCM: &str = include_str!("../../queries/kotlin/symbols.scm");
const KOTLIN_IMPORTS_SCM: &str = include_str!("../../queries/kotlin/imports.scm");
const KOTLIN_CALLS_SCM: &str = include_str!("../../queries/kotlin/calls.scm");

pub struct KotlinAdapter;

impl LanguageAdapter for KotlinAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Kotlin
    }

    fn ts_language(&self) -> Language {
        tree_sitter_kotlin_ng::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (KOTLIN_SYMBOLS_SCM, KOTLIN_IMPORTS_SCM, KOTLIN_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        if !is_valid_symbol_scope(node) {
            return None;
        }
        match sym_capture {
            "symbol.class" => (!has_modifier(node, "enum") && !has_modifier(node, "annotation"))
                .then_some((node, false)),
            "symbol.interface" | "symbol.enum" | "symbol.function" | "symbol.type_alias" => {
                Some((node, false))
            }
            "symbol.const" => (has_modifier(node, "const") && is_property_symbol_scope(node))
                .then_some((node, false)),
            "symbol.let" => (!has_modifier(node, "const") && is_property_symbol_scope(node))
                .then_some((node, false)),
            "symbol.var" => is_property_symbol_scope(node).then_some((node, false)),
            _ => None,
        }
    }

    fn refine_symbol_kind(
        &self,
        kind: code_model::NodeKind,
        owner_name: Option<&str>,
    ) -> code_model::NodeKind {
        if kind == code_model::NodeKind::Function && owner_name.is_some() {
            code_model::NodeKind::Method
        } else {
            kind
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        if matches!(node.kind(), "function_declaration" | "property_declaration")
            && let Some(receiver) = receiver_type_name(node, source)
        {
            return Some(receiver);
        }

        let mut cur = node.parent();
        while let Some(parent) = cur {
            if matches!(parent.kind(), "class_declaration" | "object_declaration") {
                return parent
                    .child_by_field_name("name")
                    .map(|n| node_text(n, source).trim().to_string())
                    .filter(|s| !s.is_empty());
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        _source: &str,
        _exported: bool,
    ) -> Visibility {
        if has_modifier(node, "private") {
            return Visibility::Private;
        }
        if has_modifier(node, "protected") || has_modifier(node, "internal") {
            return Visibility::Internal;
        }
        Visibility::Public
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let stripped = raw
            .trim()
            .strip_prefix("import")
            .unwrap_or(raw)
            .trim()
            .trim_end_matches(';')
            .trim();
        if stripped.is_empty() {
            return Vec::new();
        }
        let target = stripped
            .split_whitespace()
            .next()
            .unwrap_or("")
            .replace('`', "");
        if target.is_empty() {
            Vec::new()
        } else {
            vec![target]
        }
    }

    fn type_ref_node_kinds(&self) -> &'static [&'static str] {
        &["user_type"]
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

        let target_class = kotlin_class_key(target_file);
        let target_pkg = file_dir(target_file).replace('/', ".");

        imports.iter().any(|raw_imp| {
            let imp = raw_imp.trim().trim_end_matches(';').trim();
            let imp = imp.replace("::", ".");
            if imp.is_empty() {
                return false;
            }
            if let Some(pkg) = imp.strip_suffix(".*") {
                return fqn_matches(&target_pkg, pkg) || fqn_matches(&target_class, pkg);
            }
            if fqn_matches(&target_class, &imp) {
                return true;
            }
            let mut prefix = imp.as_str();
            while let Some((owner, _member)) = prefix.rsplit_once('.') {
                if fqn_matches(&target_class, owner) {
                    return true;
                }
                prefix = owner;
            }
            if let Some((owner, member)) = imp.rsplit_once('.')
                && !symbol_name.is_empty()
                && member == symbol_name
                && member.starts_with(char::is_lowercase)
                && fqn_matches(&target_pkg, owner)
            {
                return true;
            }
            false
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(kind, "class_body" | "enum_class_body")
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        matches!(kind, "block")
    }

    fn block_contents_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        if node.kind() == "function_body" {
            let mut cursor = node.walk();
            if let Some(block) = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "block")
            {
                return block;
            }
        }
        node
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "if_expression"
                | "when_expression"
                | "try_expression"
                | "for_statement"
                | "while_statement"
                | "do_while_statement"
                | "lambda_literal"
                | "annotated_lambda"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "string_literal" | "multiline_string_literal" | "character_literal"
        )
    }

    fn extract_type_ref_name(&self, node: Node, source: &str) -> Option<String> {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|child| child.kind() == "identifier")
            .last()
            .map(|child| node_text(child, source).trim().to_string())
            .filter(|name| !name.is_empty())
    }
}

fn is_valid_symbol_scope(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "source_file" => true,
        "class_body" | "enum_class_body" => parent.parent().is_some_and(is_valid_symbol_scope),
        "companion_object" => is_valid_symbol_scope(parent),
        _ => false,
    }
}

fn is_property_symbol_scope(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "source_file" => true,
        "class_body" | "enum_class_body" => parent.parent().is_some_and(|gp| match gp.kind() {
            "companion_object" | "object_declaration" => true,
            "class_declaration" => is_interface_declaration(gp),
            _ => false,
        }),
        _ => false,
    }
}

fn is_interface_declaration(node: Node) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| !child.is_named() && child.kind() == "interface")
}

fn receiver_type_name(node: Node, source: &str) -> Option<String> {
    let name_start = match node.kind() {
        "function_declaration" => node.child_by_field_name("name")?.start_byte(),
        "property_declaration" => {
            let mut cursor = node.walk();
            let variable = node
                .named_children(&mut cursor)
                .find(|child| child.kind() == "variable_declaration")?;
            let mut variable_cursor = variable.walk();
            variable
                .named_children(&mut variable_cursor)
                .find(|child| child.kind() == "identifier")?
                .start_byte()
        }
        _ => return None,
    };

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.end_byte() > name_start {
            break;
        }
        if matches!(
            child.kind(),
            "user_type" | "nullable_type" | "parenthesized_type"
        ) && let Some(name) = receiver_type_from_type_node(child, source)
        {
            return Some(name);
        }
    }
    None
}

fn receiver_type_from_type_node(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "user_type" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .filter(|child| child.kind() == "identifier")
                .last()
                .map(|child| node_text(child, source).trim().to_string())
                .filter(|name| !name.is_empty())
        }
        "nullable_type" | "parenthesized_type" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find_map(|child| receiver_type_from_type_node(child, source))
        }
        _ => None,
    }
}

fn has_modifier(node: Node, keyword: &str) -> bool {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() != "modifiers" {
            continue;
        }
        let mut modifier_cursor = child.walk();
        for modifier in child.children(&mut modifier_cursor) {
            if modifier.kind() == keyword {
                return true;
            }
            if modifier.kind().ends_with("_modifier") {
                let mut token_cursor = modifier.walk();
                if modifier
                    .children(&mut token_cursor)
                    .any(|token| token.kind() == keyword)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn file_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn kotlin_class_key(file: &str) -> String {
    let stem = file
        .strip_suffix(".kt")
        .or_else(|| file.strip_suffix(".kts"))
        .unwrap_or(file);
    stem.replace('/', ".")
}

fn fqn_matches(target: &str, imp: &str) -> bool {
    !target.is_empty() && !imp.is_empty() && (target == imp || target.ends_with(&format!(".{imp}")))
}
