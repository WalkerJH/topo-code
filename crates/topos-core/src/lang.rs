use anyhow::{Result, anyhow};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use streaming_iterator::StreamingIterator;
use topos_protocol::{NodeKind, SourceSpan, Visibility};
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, Tree};

const TS_SYMBOLS_SCM: &str = include_str!("../queries/typescript/symbols.scm");
const TS_IMPORTS_SCM: &str = include_str!("../queries/typescript/imports.scm");
const TS_CALLS_SCM: &str = include_str!("../queries/typescript/calls.scm");

const RUST_SYMBOLS_SCM: &str = include_str!("../queries/rust/symbols.scm");
const RUST_IMPORTS_SCM: &str = include_str!("../queries/rust/imports.scm");
const RUST_CALLS_SCM: &str = include_str!("../queries/rust/calls.scm");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    TypeScript,
    Tsx,
    Rust,
}

impl LanguageId {
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit('.').next()?;
        match ext {
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::TypeScript | Self::Tsx => "ts",
            Self::Rust => "rust",
        }
    }

    pub fn ts_language(self) -> Language {
        match self {
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
        }
    }

    fn queries(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::TypeScript | Self::Tsx => (TS_SYMBOLS_SCM, TS_IMPORTS_SCM, TS_CALLS_SCM),
            Self::Rust => (RUST_SYMBOLS_SCM, RUST_IMPORTS_SCM, RUST_CALLS_SCM),
        }
    }

    fn compiled_queries(self) -> &'static CompiledQueries {
        static TS_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static TSX_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static RUST_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();

        let cell = match self {
            Self::TypeScript => &TS_QUERIES,
            Self::Tsx => &TSX_QUERIES,
            Self::Rust => &RUST_QUERIES,
        };
        cell.get_or_init(|| {
            let ts_lang = self.ts_language();
            let (symbols_scm, imports_scm, calls_scm) = self.queries();
            CompiledQueries {
                symbols: Query::new(&ts_lang, symbols_scm).expect("valid symbols.scm query"),
                imports: Query::new(&ts_lang, imports_scm).expect("valid imports.scm query"),
                calls: Query::new(&ts_lang, calls_scm).expect("valid calls.scm query"),
            }
        })
    }
}

struct CompiledQueries {
    symbols: Query,
    imports: Query,
    calls: Query,
}

#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    /// Compute normalized AST hashes and body token vectors used for entity matching
    /// and structural diffing. Can be disabled when indexing unchanged files for
    /// graph/codebase exploration.
    pub compute_diff_fingerprints: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            compute_diff_fingerprints: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractedSymbol {
    pub file: String,
    pub kind: NodeKind,
    pub subkind: Option<String>,
    pub name: String,
    pub qualified_name: String,
    pub owner_name: Option<String>,
    pub visibility: Visibility,
    pub span: SourceSpan,
    pub signature_text: String,
    pub body_span: Option<SourceSpan>,
    pub normalized_ast_hash: u64,
    pub body_ast_hash: Option<u64>,
    pub body_tokens: Vec<u64>,
}

impl ExtractedSymbol {
    pub fn canonical_id(&self) -> String {
        format!("sym:{}#{}", self.file, self.qualified_name)
    }
}

#[derive(Debug, Clone)]
pub struct ExtractedImport {
    pub source: String,
    pub span: SourceSpan,
}

#[derive(Debug, Clone)]
pub struct ExtractedCall {
    pub callee: String,
    pub byte_offset: usize,
    pub enclosing_symbol: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExtractedTypeRef {
    pub type_name: String,
    pub byte_offset: usize,
    pub enclosing_symbol: Option<String>,
}

pub struct ParsedFile {
    pub path: String,
    pub lang: LanguageId,
    pub source: String,
    pub tree: Tree,
    pub has_errors: bool,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<ExtractedImport>,
    pub calls: Vec<ExtractedCall>,
    pub type_refs: Vec<ExtractedTypeRef>,
}

pub fn parse_file(path: &str, lang: LanguageId, source: &str) -> Result<ParsedFile> {
    parse_file_with_options(path, lang, source, ParseOptions::default())
}

pub fn parse_file_with_options(
    path: &str,
    lang: LanguageId,
    source: &str,
    options: ParseOptions,
) -> Result<ParsedFile> {
    let ts_lang = lang.ts_language();
    let mut parser = Parser::new();
    parser
        .set_language(&ts_lang)
        .map_err(|e| anyhow!("failed to set tree-sitter language: {e}"))?;

    let tree = parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("tree-sitter failed to parse {path}"))?;

    let root = tree.root_node();
    let queries = lang.compiled_queries();

    let symbols = extract_symbols(
        path,
        lang,
        source,
        root,
        &queries.symbols,
        options.compute_diff_fingerprints,
    );
    let has_errors = has_fatal_parse_errors(lang, root, &symbols);
    let imports = extract_imports(path, lang, source, root, &queries.imports);
    let calls = extract_calls(lang, source, root, &queries.calls, &symbols);
    let type_refs = extract_type_refs(source, root, &symbols);

    Ok(ParsedFile {
        path: path.to_string(),
        lang,
        source: source.to_string(),
        tree,
        has_errors,
        symbols,
        imports,
        calls,
        type_refs,
    })
}

/// Returns true if the syntax tree has unrecoverable parse errors.
/// Tolerates benign leaf errors inside JSX text (e.g. bare `&` in TSX) when symbols parsed cleanly.
fn has_fatal_parse_errors(lang: LanguageId, root: Node, symbols: &[ExtractedSymbol]) -> bool {
    if !root.has_error() {
        return false;
    }
    if symbols.is_empty() {
        return true;
    }
    if lang != LanguageId::Tsx {
        return true;
    }
    fn has_non_jsx_error(node: Node, inside_jsx: bool) -> bool {
        if node.is_error() || node.is_missing() {
            return !inside_jsx;
        }
        let next_jsx = inside_jsx
            || matches!(node.kind(), "jsx_element" | "jsx_fragment");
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

fn extract_symbols(
    path: &str,
    lang: LanguageId,
    source: &str,
    root: Node,
    query: &Query,
    compute_diff_fingerprints: bool,
) -> Vec<ExtractedSymbol> {
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());

    let mut symbols = Vec::new();
    let mut seen_ranges = std::collections::HashSet::new();

    while let Some(m) = matches.next() {
        let mut sym_node: Option<Node> = None;
        let mut sym_capture = "";
        let mut name_node: Option<Node> = None;
        let mut body_node: Option<Node> = None;

        for cap in m.captures {
            let cap_name = &query.capture_names()[cap.index as usize];
            if cap_name.starts_with("symbol.") {
                sym_node = Some(cap.node);
                sym_capture = cap_name;
            } else if *cap_name == "name" {
                name_node = Some(cap.node);
            } else if *cap_name == "body" {
                body_node = Some(cap.node);
            }
        }

        let (Some(mut node), Some(name_n)) = (sym_node, name_node) else {
            continue;
        };

        // In TypeScript, if a declaration is wrapped in `export_statement`, include the export in span/visibility.
        let mut exported_ts = false;
        if matches!(lang, LanguageId::TypeScript | LanguageId::Tsx) {
            if let Some(parent) = node.parent() {
                if parent.kind() == "export_statement" {
                    exported_ts = true;
                    node = parent;
                }
            }
            // Skip nested local functions/closures (e.g. event handlers inside React components)
            // so they don't fragment the enclosing component into sibling symbols.
            if sym_capture == "symbol.function" {
                let is_top_level = node.parent().is_some_and(|p| {
                    matches!(p.kind(), "program" | "module" | "internal_module")
                });
                if !is_top_level {
                    continue;
                }
            }
        }

        if !seen_ranges.insert((node.start_byte(), node.end_byte())) {
            continue;
        }

        let name = node_text(name_n, source).to_string();
        let owner_name = find_owner_name(lang, node, source);

        let (mut kind, subkind) = match sym_capture {
            "symbol.function" => (NodeKind::Function, None),
            "symbol.method" => (NodeKind::Method, None),
            "symbol.class" => (NodeKind::Class, None),
            "symbol.interface" => (NodeKind::Type, Some("interface".to_string())),
            "symbol.struct" => (NodeKind::Type, Some("struct".to_string())),
            "symbol.enum" => (NodeKind::Type, Some("enum".to_string())),
            "symbol.trait" => (NodeKind::Type, Some("trait".to_string())),
            "symbol.type_alias" => (NodeKind::Type, Some("type_alias".to_string())),
            "symbol.const" => (NodeKind::Variable, Some("const".to_string())),
            "symbol.static" => (NodeKind::Variable, Some("static".to_string())),
            "symbol.macro" => (NodeKind::Macro, None),
            "symbol.module" => (NodeKind::Module, None),
            _ => (NodeKind::Variable, None),
        };

        // Rust functions inside `impl` or `trait` are methods.
        if lang == LanguageId::Rust && kind == NodeKind::Function && owner_name.is_some() {
            kind = NodeKind::Method;
        }

        let qualified_name = match &owner_name {
            Some(owner) => format!("{owner}.{name}"),
            None => name.clone(),
        };

        let visibility = detect_visibility(lang, node, source, exported_ts);
        let span = node_to_span(path, node);
        let body_span = body_node.map(|b| node_to_span(path, b));

        let signature_text = match body_node {
            Some(b) if b.start_byte() >= node.start_byte() => {
                normalize_ws(&source[node.start_byte()..b.start_byte()])
            }
            _ => normalize_ws(node_text(node, source)),
        };

        let (normalized_ast_hash, body_ast_hash, body_tokens) = if compute_diff_fingerprints {
            (
                hash_normalized_ast(node, source),
                body_node.map(|b| hash_normalized_ast(b, source)),
                collect_ast_tokens(body_node.unwrap_or(node), source),
            )
        } else {
            (0, None, Vec::new())
        };

        symbols.push(ExtractedSymbol {
            file: path.to_string(),
            kind,
            subkind,
            name,
            qualified_name,
            owner_name,
            visibility,
            span,
            signature_text,
            body_span,
            normalized_ast_hash,
            body_ast_hash,
            body_tokens,
        });
    }

    symbols.sort_by_key(|s| (s.span.start_byte, std::cmp::Reverse(s.span.end_byte)));
    symbols
}

fn extract_imports(
    path: &str,
    lang: LanguageId,
    source: &str,
    root: Node,
    query: &Query,
) -> Vec<ExtractedImport> {
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());

    let mut imports = Vec::new();
    while let Some(m) = matches.next() {
        let mut import_node = None;
        let mut src_node = None;
        for cap in m.captures {
            let cap_name = &query.capture_names()[cap.index as usize];
            if *cap_name == "import" {
                import_node = Some(cap.node);
            } else if *cap_name == "source" {
                src_node = Some(cap.node);
            }
        }
        if let (Some(imp), Some(src)) = (import_node, src_node) {
            let raw = node_text(src, source).trim();
            let span = node_to_span(path, imp);
            match lang {
                LanguageId::TypeScript | LanguageId::Tsx => {
                    let cleaned = raw
                        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
                        .to_string();
                    imports.push(ExtractedImport {
                        source: cleaned,
                        span,
                    });
                }
                LanguageId::Rust => {
                    for expanded in expand_rust_use(&normalize_ws(raw)) {
                        imports.push(ExtractedImport {
                            source: expanded,
                            span: span.clone(),
                        });
                    }
                }
            }
        }
    }
    imports
}

fn extract_calls(
    lang: LanguageId,
    source: &str,
    root: Node,
    query: &Query,
    symbols: &[ExtractedSymbol],
) -> Vec<ExtractedCall> {
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());

    let mut calls = Vec::new();
    while let Some(m) = matches.next() {
        for cap in m.captures {
            let cap_name = &query.capture_names()[cap.index as usize];
            if *cap_name == "callee" {
                let callee = node_text(cap.node, source).to_string();
                let byte_offset = cap.node.start_byte();
                let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
                calls.push(ExtractedCall {
                    callee,
                    byte_offset,
                    enclosing_symbol,
                });
            }
        }
    }

    // In Rust, calls inside macro invocations (e.g. `print!("{}", foo(x))`) live inside
    // unexpanded `token_tree` nodes rather than `call_expression` nodes.
    if lang == LanguageId::Rust {
        collect_rust_macro_calls(root, source, symbols, &mut calls);
    }

    // In TSX, React components compose via JSX elements (`<Child />`) rather than call expressions.
    if lang == LanguageId::Tsx {
        collect_tsx_jsx_calls(root, source, symbols, &mut calls);
    }

    calls
}

fn extract_type_refs(
    source: &str,
    root: Node,
    symbols: &[ExtractedSymbol],
) -> Vec<ExtractedTypeRef> {
    let mut refs = Vec::new();
    collect_type_refs(root, source, symbols, &mut refs);
    refs
}

fn is_type_declaration_name(node: Node) -> bool {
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
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "union_item"
    ) {
        if let Some(name_node) = parent.child_by_field_name("name") {
            return name_node.id() == node.id();
        }
    }
    false
}

fn collect_type_refs(
    node: Node,
    source: &str,
    symbols: &[ExtractedSymbol],
    out: &mut Vec<ExtractedTypeRef>,
) {
    if node.kind() == "type_identifier" && !is_type_declaration_name(node) {
        let type_name = node_text(node, source).trim();
        if !type_name.is_empty() {
            let byte_offset = node.start_byte();
            let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
            out.push(ExtractedTypeRef {
                type_name: type_name.to_string(),
                byte_offset,
                enclosing_symbol,
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_type_refs(child, source, symbols, out);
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
            let raw = node_text(name_node, source).trim();
            // Only treat capitalized JSX tags (components, not intrinsic HTML tags like `div`).
            let callee = raw.rsplit('.').next().unwrap_or(raw);
            if callee.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                let byte_offset = name_node.start_byte();
                let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
                out.push(ExtractedCall {
                    callee: callee.to_string(),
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

fn find_enclosing_symbol(symbols: &[ExtractedSymbol], byte_offset: usize) -> Option<String> {
    // Pick the innermost symbol containing this byte offset.
    symbols
        .iter()
        .filter(|s| s.span.start_byte <= byte_offset && byte_offset < s.span.end_byte)
        .min_by_key(|s| s.span.end_byte - s.span.start_byte)
        .map(|s| s.canonical_id())
}

fn find_owner_name(lang: LanguageId, node: Node, source: &str) -> Option<String> {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match lang {
            LanguageId::TypeScript | LanguageId::Tsx => {
                if parent.kind() == "class_declaration" {
                    if let Some(name_n) = parent.child_by_field_name("name") {
                        return Some(node_text(name_n, source).to_string());
                    }
                }
            }
            LanguageId::Rust => {
                if parent.kind() == "impl_item" {
                    if let Some(ty) = parent.child_by_field_name("type") {
                        return Some(normalize_ws(node_text(ty, source)));
                    }
                } else if parent.kind() == "trait_item" {
                    if let Some(name_n) = parent.child_by_field_name("name") {
                        return Some(node_text(name_n, source).to_string());
                    }
                }
            }
        }
        cur = parent.parent();
    }
    None
}

fn detect_visibility(
    lang: LanguageId,
    node: Node,
    source: &str,
    exported_ts: bool,
) -> Visibility {
    match lang {
        LanguageId::TypeScript | LanguageId::Tsx => {
            if exported_ts {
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
        LanguageId::Rust => {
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
    }
}

pub fn node_to_span(file: &str, node: Node) -> SourceSpan {
    let start = node.start_position();
    let end = node.end_position();
    SourceSpan {
        file: file.to_string(),
        start_line: start.row + 1,
        end_line: end.row + 1,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
    }
}

pub fn node_text<'a>(node: Node, source: &'a str) -> &'a str {
    source.get(node.start_byte()..node.end_byte()).unwrap_or("")
}

pub fn is_comment_kind(kind: &str) -> bool {
    kind.contains("comment")
}

/// Computes a deterministic hash of a normalized AST subtree (ignoring whitespace & comments).
pub fn hash_normalized_ast(node: Node, source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_node_rec(node, source, &mut hasher);
    hasher.finish()
}

fn hash_node_rec(node: Node, source: &str, hasher: &mut DefaultHasher) {
    if is_comment_kind(node.kind()) {
        return;
    }
    node.kind().hash(hasher);
    if node.child_count() == 0 {
        node_text(node, source).hash(hasher);
        return;
    }
    let mut cursor = node.walk();
    let mut prev: Option<Node> = None;
    for child in node.children(&mut cursor) {
        if is_comment_kind(child.kind()) {
            continue;
        }
        if let Some(p) = prev {
            // Ignore trailing commas before closing delimiters (purely cosmetic formatting)
            if !(p.kind() == "," && matches!(child.kind(), ")" | "]" | "}" | ">")) {
                hash_node_rec(p, source, hasher);
            }
        }
        prev = Some(child);
    }
    if let Some(p) = prev {
        hash_node_rec(p, source, hasher);
    }
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_ast_tokens(node: Node, source: &str) -> Vec<u64> {
    let mut tokens = Vec::new();
    collect_tokens_rec(node, source, &mut tokens);
    tokens
}

fn collect_tokens_rec(node: Node, source: &str, out: &mut Vec<u64>) {
    if is_comment_kind(node.kind()) {
        return;
    }
    if node.child_count() == 0 {
        let txt = node_text(node, source).trim();
        if !txt.is_empty() && !matches!(txt, "{" | "}" | "(" | ")" | ";" | ",") {
            let mut hasher = DefaultHasher::new();
            node.kind().hash(&mut hasher);
            txt.hash(&mut hasher);
            out.push(hasher.finish());
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tokens_rec(child, source, out);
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

/// Checks whether a target file's module stem, crate/package name, or callee symbol
/// appears in a file's import list.
pub fn file_matches_imports(target_file: &str, callee: &str, imports: &[&str]) -> bool {
    let path = std::path::Path::new(target_file);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");

    // Extract crate/package directory name if path looks like `crates/<name>/...` or `packages/<name>/...`
    let crate_ident: Option<String> = {
        let comps: Vec<&str> = target_file.split('/').collect();
        comps
            .windows(2)
            .find(|w| matches!(w[0], "crates" | "packages"))
            .map(|w| w[1].replace('-', "_"))
    };

    imports.iter().any(|imp| {
        let norm_imp = imp.trim_start_matches('@').replace(['/', '-'], "_");
        (!stem.is_empty() && stem != "lib" && stem != "mod" && stem != "index" && imp.contains(stem))
            || crate_ident.as_deref().is_some_and(|c| {
                imp.contains(c)
                    || norm_imp == c
                    || norm_imp.starts_with(&format!("{c}_"))
            })
            || imp.contains(callee)
    })
}
