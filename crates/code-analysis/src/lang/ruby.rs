use super::{LanguageAdapter, LanguageId, node_text};
use code_model::{NodeKind, Visibility};
use tree_sitter::{Language, Node};

const RUBY_SYMBOLS_SCM: &str = include_str!("../../queries/ruby/symbols.scm");
const RUBY_IMPORTS_SCM: &str = include_str!("../../queries/ruby/imports.scm");
const RUBY_CALLS_SCM: &str = include_str!("../../queries/ruby/calls.scm");

pub struct RubyAdapter;

impl LanguageAdapter for RubyAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Ruby
    }

    fn ts_language(&self) -> Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (RUBY_SYMBOLS_SCM, RUBY_IMPORTS_SCM, RUBY_CALLS_SCM)
    }

    fn accepts_symbol(
        &self,
        node: Node,
        _name_decl: Node,
        _source: &str,
        sym_capture: &str,
    ) -> bool {
        match sym_capture {
            "symbol.class" => node.kind() == "class" && is_declaration_scope(node),
            "symbol.module" => node.kind() == "module" && is_declaration_scope(node),
            "symbol.function" => {
                matches!(node.kind(), "method" | "singleton_method")
                    && is_declaration_scope(node)
            }
            "symbol.const" => node.kind() == "assignment" && is_declaration_scope(node),
            _ => true,
        }
    }

    fn resolve_symbol_name_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        if node.kind() == "scope_resolution" {
            return node.child_by_field_name("name").unwrap_or(node);
        }
        node
    }

    fn refine_symbol_kind(&self, kind: NodeKind, owner_name: Option<&str>) -> NodeKind {
        if kind == NodeKind::Function && owner_name.is_some() {
            NodeKind::Method
        } else {
            kind
        }
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        if node.kind() == "singleton_method"
            && let Some(object) = node.child_by_field_name("object")
        {
            if object.kind() == "self" {
                // Fall through to the enclosing class/module below.
            } else {
                let owner = ruby_owner_text(node_text(object, source));
                if !owner.is_empty() {
                    return Some(owner);
                }
            }
        }

        // `class Foo::Bar` / `module Foo::Bar` are owned by the leading scope.
        if matches!(node.kind(), "class" | "module")
            && let Some(name) = node.child_by_field_name("name")
            && name.kind() == "scope_resolution"
            && let Some(scope) = name.child_by_field_name("scope")
        {
            let owner = ruby_owner_text(node_text(scope, source));
            if !owner.is_empty() {
                return Some(owner);
            }
        }

        let mut cur = node.parent();
        while let Some(parent) = cur {
            if matches!(parent.kind(), "class" | "module" | "singleton_class") {
                let owner_node = if parent.kind() == "singleton_class" {
                    parent.parent()
                } else {
                    Some(parent)
                };
                if let Some(owner_decl) = owner_node
                    && matches!(owner_decl.kind(), "class" | "module")
                    && let Some(name) = owner_decl.child_by_field_name("name")
                {
                    let owner = ruby_owner_text(node_text(name, source));
                    if !owner.is_empty() {
                        return Some(owner);
                    }
                }
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(
        &self,
        node: Node,
        name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        if !matches!(node.kind(), "method" | "singleton_method") {
            return Visibility::Public;
        }

        let name = node_text(name_node, source).trim();
        if name.starts_with('_') {
            return Visibility::Private;
        }

        if let Some(visibility) = wrapper_call_visibility(node, source) {
            return visibility;
        }

        // Ruby access modifiers apply to subsequent instance methods in their class/module
        // body until another section marker appears.
        if node.kind() == "method"
            && let Some(visibility) = section_visibility(node, source)
        {
            return visibility;
        }

        Visibility::Public
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let Some((method, arg)) = parse_require_call(raw) else {
            return Vec::new();
        };
        if arg.is_empty() {
            return Vec::new();
        }
        let normalized = if method == "require_relative" {
            if arg.starts_with('.') {
                arg
            } else {
                format!("./{arg}")
            }
        } else {
            arg
        };
        vec![normalized]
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
        _package_roots: &[String],
    ) -> bool {
        let target_key = ruby_file_key(target_file);
        let importer_dir = file_dir(importing_file);

        imports.iter().any(|raw_imp| {
            let imp = raw_imp.trim();
            if imp.is_empty() {
                return false;
            }
            if imp.starts_with("./") || imp.starts_with("../") {
                return resolve_relative_ruby(importer_dir, imp)
                    .is_some_and(|resolved| resolved == target_key);
            }
            let imp_key = imp.strip_suffix(".rb").unwrap_or(imp);
            !imp_key.is_empty()
                && (target_key == imp_key || target_key.ends_with(&format!("/{imp_key}")))
        })
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "body_statement"
                | "block_body"
                | "begin"
                | "then"
                | "else"
                | "ensure"
                | "do"
        )
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "begin"
                | "if"
                | "unless"
                | "case"
                | "case_match"
                | "while"
                | "until"
                | "for"
                | "do_block"
                | "block"
                | "lambda"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string")
    }
}

fn is_declaration_scope(node: Node) -> bool {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.kind() {
            "program" | "class" | "module" | "singleton_class" => return true,
            "method" | "singleton_method" | "block" | "do_block" | "lambda" => return false,
            _ => cur = parent.parent(),
        }
    }
    false
}

fn ruby_owner_text(text: &str) -> String {
    text.trim().trim_start_matches("::").replace("::", ".")
}

fn wrapper_call_visibility(node: Node, source: &str) -> Option<Visibility> {
    let parent = node.parent()?;
    if parent.kind() != "argument_list" {
        return None;
    }
    let call = parent.parent()?;
    if call.kind() != "call" || call.child_by_field_name("receiver").is_some() {
        return None;
    }
    let method = call.child_by_field_name("method")?;
    if method.kind() != "identifier" {
        return None;
    }
    parse_visibility_keyword(node_text(method, source))
}

fn section_visibility(node: Node, source: &str) -> Option<Visibility> {
    let parent = node.parent()?;
    let mut visibility = None;
    let mut cursor = parent.walk();
    for child in parent.named_children(&mut cursor) {
        if child.start_byte() >= node.start_byte() {
            break;
        }
        if child.kind() == "identifier"
            && let Some(parsed) = parse_visibility_keyword(node_text(child, source))
        {
            visibility = Some(parsed);
        }
    }
    visibility
}

fn parse_visibility_keyword(text: &str) -> Option<Visibility> {
    match text.trim() {
        "private" => Some(Visibility::Private),
        "protected" => Some(Visibility::Internal),
        "public" => Some(Visibility::Public),
        _ => None,
    }
}

fn parse_require_call(raw: &str) -> Option<(&str, String)> {
    let trimmed = raw.trim();
    for method in ["require_relative", "require", "load"] {
        let Some(rest) = trimmed.strip_prefix(method) else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) && !rest.starts_with('(') {
            continue;
        }
        let rest = rest.trim();
        let rest = rest.strip_prefix('(').unwrap_or(rest).trim();
        let rest = rest.strip_suffix(')').unwrap_or(rest).trim();
        let quote = rest.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let inner = rest
            .strip_prefix(quote)?
            .strip_suffix(quote)?;
        return Some((method, inner.to_string()));
    }

    // Tolerate raw string literals captured without the surrounding call.
    let quote = trimmed.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = trimmed.strip_prefix(quote)?.strip_suffix(quote)?;
    Some(("require", inner.to_string()))
}

fn file_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn ruby_file_key(file: &str) -> String {
    file.strip_suffix(".rb").unwrap_or(file).to_string()
}

fn resolve_relative_ruby(base_dir: &str, specifier: &str) -> Option<String> {
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for segment in specifier.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    Some(joined.strip_suffix(".rb").unwrap_or(&joined).to_string())
}
