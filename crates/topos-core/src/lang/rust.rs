use super::{
    ExtractedCall, ExtractedSymbol, LanguageAdapter, LanguageId, find_enclosing_symbol, node_text,
    normalize_ws,
};
use crate::workspace::package_name_for_file;
use topos_protocol::{NodeKind, Visibility};
use tree_sitter::{Language, Node};

const RUST_SYMBOLS_SCM: &str = include_str!("../../queries/rust/symbols.scm");
const RUST_IMPORTS_SCM: &str = include_str!("../../queries/rust/imports.scm");
const RUST_CALLS_SCM: &str = include_str!("../../queries/rust/calls.scm");

pub struct RustAdapter;

impl LanguageAdapter for RustAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Rust
    }

    fn ts_language(&self) -> Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (RUST_SYMBOLS_SCM, RUST_IMPORTS_SCM, RUST_CALLS_SCM)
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
            if parent.kind() == "impl_item" {
                if let Some(ty) = parent.child_by_field_name("type") {
                    return Some(normalize_ws(node_text(ty, source)));
                }
            } else if parent.kind() == "trait_item" {
                if let Some(name_n) = parent.child_by_field_name("name") {
                    return Some(node_text(name_n, source).to_string());
                }
            }
            cur = parent.parent();
        }
        None
    }

    fn detect_visibility(&self, node: Node, source: &str, _exported: bool) -> Visibility {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "visibility_modifier" {
                let vis = node_text(child, source).trim();
                return if vis == "pub" {
                    Visibility::Public
                } else {
                    Visibility::Internal
                };
            }
        }
        Visibility::Private
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        expand_rust_use(&normalize_ws(raw))
    }

    fn collect_extra_calls(
        &self,
        root: Node,
        source: &str,
        symbols: &[ExtractedSymbol],
        out: &mut Vec<ExtractedCall>,
    ) {
        // Calls inside macro invocations (e.g. `print!("{}", foo(x))`) live inside
        // unexpanded `token_tree` nodes rather than `call_expression` nodes.
        collect_rust_macro_calls(root, source, symbols, out);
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
            "struct_item" | "enum_item" | "trait_item" | "type_item" | "union_item"
        ) {
            if let Some(name_node) = parent.child_by_field_name("name") {
                return name_node.id() == node.id();
            }
        }
        false
    }

    fn import_matches_file(
        &self,
        target_file: &str,
        symbol_name: &str,
        imports: &[&str],
        package_roots: &[String],
    ) -> bool {
        let path = std::path::Path::new(target_file);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let pkg_name = package_name_for_file(target_file, package_roots);

        imports.iter().any(|imp| {
            (!stem.is_empty() && stem != "lib" && stem != "mod" && imp.contains(stem))
                || pkg_name.is_some_and(|pkg| {
                    imp_contains_pkg_ident(imp, pkg) || rust_imp_starts_with_pkg(imp, pkg)
                })
                || imp.contains(symbol_name)
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "field_declaration_list"
                | "ordered_field_declaration_list"
                | "enum_variant_list"
                | "declaration_list"
        )
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        kind == "block"
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "if_expression"
                | "for_expression"
                | "while_expression"
                | "loop_expression"
                | "match_expression"
                | "closure_expression"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "string_literal" | "raw_string_literal")
    }
}

fn collect_rust_macro_calls(
    node: Node,
    source: &str,
    symbols: &[ExtractedSymbol],
    out: &mut Vec<ExtractedCall>,
) {
    if node.kind() == "token_tree" {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for pair in children.windows(2) {
            let (curr, next) = (pair[0], pair[1]);
            if curr.kind() == "identifier"
                && next.kind() == "token_tree"
                && node_text(next, source).starts_with('(')
            {
                let callee = node_text(curr, source).to_string();
                let byte_offset = curr.start_byte();
                let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
                out.push(ExtractedCall {
                    callee,
                    qualifier: None,
                    byte_offset,
                    enclosing_symbol,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_rust_macro_calls(child, source, symbols, out);
    }
}

/// Expands grouped Rust `use` paths like `crate::lang::{A, B}` into `["crate::lang::A", "crate::lang::B"]`.
fn expand_rust_use(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if open < close {
            let prefix = trimmed[..open].trim().trim_end_matches("::");
            let inner = &trimmed[open + 1..close];
            let mut out = Vec::new();
            for part in split_top_level_commas(inner) {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                for sub in expand_rust_use(p) {
                    if sub == "self" {
                        out.push(prefix.to_string());
                    } else if prefix.is_empty() {
                        out.push(sub);
                    } else {
                        out.push(format!("{prefix}::{sub}"));
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    vec![trimmed.to_string()]
}

fn imp_contains_pkg_ident(imp: &str, pkg: &str) -> bool {
    if !pkg.contains('-') {
        return imp.contains(pkg);
    }
    let pb = pkg.as_bytes();
    let ib = imp.as_bytes();
    if pb.len() > ib.len() {
        return false;
    }
    ib.windows(pb.len()).any(|w| {
        w.iter()
            .zip(pb.iter())
            .all(|(&a, &b)| a == if b == b'-' { b'_' } else { b })
    })
}

fn rust_imp_starts_with_pkg(imp: &str, pkg: &str) -> bool {
    let mut ib = imp.as_bytes();
    let mut pb = pkg.as_bytes();
    while !pb.is_empty() {
        let p = if pb[0] == b'-' { b'_' } else { pb[0] };
        if p == b'_' && ib.starts_with(b"::") {
            ib = &ib[2..];
            pb = &pb[1..];
        } else if !ib.is_empty() && ib[0] == p {
            ib = &ib[1..];
            pb = &pb[1..];
        } else {
            return false;
        }
    }
    ib.is_empty() || ib.starts_with(b"_") || ib.starts_with(b"::")
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= s.len() {
        parts.push(&s[start..]);
    }
    parts
}
