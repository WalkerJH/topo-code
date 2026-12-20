use super::{
    ExtractedCall, ExtractedSymbol, LanguageAdapter, LanguageId, find_enclosing_symbol, node_text,
    normalize_ws,
};
use crate::workspace::{match_package_root, package_name_for_file};
use code_model::{NodeKind, Visibility};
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

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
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
        importing_file: &str,
        target_file: &str,
        symbol_name: &str,
        imports: &[&str],
        package_roots: &[String],
    ) -> bool {
        let importing_root = match_package_root(importing_file, package_roots).map(|(r, _, _)| r);
        let target_root = match_package_root(target_file, package_roots).map(|(r, _, _)| r);
        let same_crate = importing_root == target_root;
        let target_mod = rust_module_segments(target_file, package_roots);
        let target_pkg_ident =
            package_name_for_file(target_file, package_roots).map(|p| p.replace('-', "_"));

        imports.iter().any(|raw_imp| {
            let imp = raw_imp
                .trim()
                .trim_start_matches("::")
                .split(" as ")
                .next()
                .unwrap_or(raw_imp)
                .trim();
            if imp.is_empty() {
                return false;
            }
            let segs: Vec<&str> = imp
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if segs.is_empty() {
                return false;
            }

            if segs[0] == "crate" {
                if !same_crate {
                    return false;
                }
                return rust_path_matches_module(&segs[1..], &target_mod, symbol_name, false);
            }
            if segs[0] == "self" || segs[0] == "super" {
                if !same_crate {
                    return false;
                }
                let importing_mod = rust_module_segments(importing_file, package_roots);
                let mut resolved = importing_mod.clone();
                let mut idx = 0usize;
                while idx < segs.len() && matches!(segs[idx], "self" | "super") {
                    if segs[idx] == "super" {
                        resolved.pop();
                    }
                    idx += 1;
                }
                for seg in &segs[idx..] {
                    resolved.push((*seg).to_string());
                }
                let resolved: Vec<&str> = resolved.iter().map(String::as_str).collect();
                return rust_path_matches_module(&resolved, &target_mod, symbol_name, false);
            }

            if let Some(pkg_ident) = target_pkg_ident.as_deref()
                && segs[0] == pkg_ident
            {
                if same_crate && segs.len() > 1 {
                    // Prefer crate-relative resolution for the current package.
                    return rust_path_matches_module(&segs[1..], &target_mod, symbol_name, true);
                }
                return rust_path_matches_module(&segs[1..], &target_mod, symbol_name, true);
            }

            if same_crate {
                if rust_path_matches_module(&segs, &target_mod, symbol_name, false) {
                    return true;
                }
                // Rust 2018 uniform paths allow imports relative to the current module
                // (e.g. `use symbol::helper` from `read/mod.rs`).
                let importing_mod = rust_module_segments(importing_file, package_roots);
                let mut combined: Vec<String> = importing_mod;
                combined.extend(segs.iter().map(|s| (*s).to_string()));
                let combined_refs: Vec<&str> = combined.iter().map(String::as_str).collect();
                return rust_path_matches_module(
                    &combined_refs,
                    &target_mod,
                    symbol_name,
                    false,
                );
            }
            false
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

fn rust_module_segments(file: &str, package_roots: &[String]) -> Vec<String> {
    let rel = if let Some((_, _, rest)) = match_package_root(file, package_roots) {
        rest.strip_prefix("src/").unwrap_or(rest)
    } else if let Some(rest) = file.strip_prefix("src/") {
        rest
    } else {
        file
    };
    let mut segs: Vec<String> = rel
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let Some(last) = segs.last_mut() else {
        return Vec::new();
    };
    let stem = last
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(last.as_str())
        .to_string();
    if matches!(stem.as_str(), "lib" | "main" | "mod") {
        segs.pop();
    } else {
        *last = stem;
    }
    segs
}

fn rust_path_matches_module(
    resolved: &[&str],
    target_mod: &[String],
    symbol_name: &str,
    external_crate_prefix: bool,
) -> bool {
    if resolved.is_empty() {
        return external_crate_prefix && !target_mod.is_empty() && symbol_name.is_empty();
    }
    let target_segs: Vec<&str> = target_mod.iter().map(String::as_str).collect();
    let last = resolved[resolved.len() - 1];
    if resolved == target_segs.as_slice() {
        return true;
    }
    if last == "*"
        && resolved.len() == target_segs.len() + 1
        && resolved[..target_segs.len()] == target_segs
    {
        return true;
    }
    if !symbol_name.is_empty()
        && last == symbol_name
        && resolved.len() == target_segs.len() + 1
        && resolved[..target_segs.len()] == target_segs
    {
        return true;
    }
    // Re-exports at a crate root can make a symbol importable without exposing its
    // defining module path (e.g. `use code_analysis::compute_delta`).
    external_crate_prefix && !symbol_name.is_empty() && last == symbol_name && resolved.len() == 1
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
