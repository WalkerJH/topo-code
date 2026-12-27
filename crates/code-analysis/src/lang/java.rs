use super::{LanguageAdapter, LanguageId, node_text};
use code_model::Visibility;
use tree_sitter::{Language, Node};

const JAVA_SYMBOLS_SCM: &str = include_str!("../../queries/java/symbols.scm");
const JAVA_IMPORTS_SCM: &str = include_str!("../../queries/java/imports.scm");
const JAVA_CALLS_SCM: &str = include_str!("../../queries/java/calls.scm");

pub struct JavaAdapter;

impl LanguageAdapter for JavaAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Java
    }

    fn ts_language(&self) -> Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (JAVA_SYMBOLS_SCM, JAVA_IMPORTS_SCM, JAVA_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        let parent = node.parent()?;
        match sym_capture {
            "symbol.class" | "symbol.interface" | "symbol.enum" => {
                if parent.kind() == "program" || is_named_type_member_container(parent) {
                    Some((node, false))
                } else {
                    None
                }
            }
            "symbol.method" => {
                if parent.kind() == "program" || is_named_type_member_container(parent) {
                    Some((node, false))
                } else {
                    None
                }
            }
            "symbol.const" => match node.kind() {
                "constant_declaration" => {
                    matches!(parent.kind(), "interface_body" | "annotation_type_body")
                        .then_some((node, false))
                }
                "field_declaration" => (is_named_type_member_container(parent)
                    && has_modifier(node, "static")
                    && has_modifier(node, "final"))
                .then_some((node, false)),
                _ => None,
            },
            _ => None,
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let parent = node.parent()?;
        let owner_decl = match parent.kind() {
            "class_body" => {
                let gp = parent.parent()?;
                if matches!(gp.kind(), "class_declaration" | "record_declaration") {
                    gp
                } else {
                    return None;
                }
            }
            "interface_body" => {
                let gp = parent.parent()?;
                if gp.kind() == "interface_declaration" {
                    gp
                } else {
                    return None;
                }
            }
            "annotation_type_body" => {
                let gp = parent.parent()?;
                if gp.kind() == "annotation_type_declaration" {
                    gp
                } else {
                    return None;
                }
            }
            "enum_body_declarations" => {
                let enum_body = parent.parent()?;
                if enum_body.kind() != "enum_body" {
                    return None;
                }
                let enum_decl = enum_body.parent()?;
                if enum_decl.kind() == "enum_declaration" {
                    enum_decl
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        owner_decl
            .child_by_field_name("name")
            .map(|n| node_text(n, source).trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        _source: &str,
        _exported: bool,
    ) -> Visibility {
        if has_modifier(node, "public") {
            return Visibility::Public;
        }
        if has_modifier(node, "private") {
            return Visibility::Private;
        }
        if has_modifier(node, "protected") {
            return Visibility::Internal;
        }
        // Members of interfaces and annotation types are implicitly public unless marked private.
        if node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "interface_body" | "annotation_type_body"))
        {
            return Visibility::Public;
        }
        // Package-private default visibility.
        Visibility::Internal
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
        let (is_static, rest) = match stripped.strip_prefix("static") {
            Some(r) if r.starts_with(char::is_whitespace) => (true, r),
            _ => (false, stripped),
        };
        let target: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        if target.is_empty() {
            return Vec::new();
        }
        if is_static {
            vec![format!("static {target}")]
        } else {
            vec![target]
        }
    }

    fn import_matches_file(
        &self,
        importing_file: &str,
        target_file: &str,
        _symbol_name: &str,
        imports: &[&str],
        _package_roots: &[String],
    ) -> bool {
        // Classes in the same directory/package can reference each other without imports.
        if file_dir(importing_file) == file_dir(target_file) {
            return true;
        }

        let target_class = java_class_key(target_file);
        let target_pkg = file_dir(target_file).replace('/', ".");

        imports.iter().any(|raw_imp| {
            let imp = raw_imp.trim().trim_end_matches(';').trim();
            if imp.is_empty() {
                return false;
            }
            if let Some(rest) = imp.strip_prefix("static ") {
                let rest = rest.trim();
                if let Some(prefix) = rest.strip_suffix(".*") {
                    return fqn_matches(&target_class, prefix);
                }
                if fqn_matches(&target_class, rest) {
                    return true;
                }
                return rest
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| fqn_matches(&target_class, owner));
            }
            if let Some(pkg) = imp.strip_suffix(".*") {
                return fqn_matches(&target_pkg, pkg) || fqn_matches(&target_class, pkg);
            }
            fqn_matches(&target_class, imp)
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "class_body"
                | "interface_body"
                | "enum_body"
                | "enum_body_declarations"
                | "annotation_type_body"
        )
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        matches!(kind, "block" | "constructor_body")
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "try_with_resources_statement"
                | "try_statement"
                | "synchronized_statement"
                | "if_statement"
                | "for_statement"
                | "enhanced_for_statement"
                | "while_statement"
                | "do_statement"
                | "switch_expression"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string_literal" | "character_literal")
    }
}

fn is_named_type_member_container(parent: Node) -> bool {
    match parent.kind() {
        "interface_body" | "annotation_type_body" | "enum_body_declarations" => true,
        "class_body" => parent
            .parent()
            .is_some_and(|gp| matches!(gp.kind(), "class_declaration" | "record_declaration")),
        _ => false,
    }
}

fn has_modifier(node: Node, keyword: &str) -> bool {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "modifiers" {
            let mut m_cursor = child.walk();
            for m in child.children(&mut m_cursor) {
                if m.kind() == keyword {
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

fn java_class_key(file: &str) -> String {
    file.strip_suffix(".java").unwrap_or(file).replace('/', ".")
}

fn fqn_matches(target: &str, imp: &str) -> bool {
    !target.is_empty() && !imp.is_empty() && (target == imp || target.ends_with(&format!(".{imp}")))
}
