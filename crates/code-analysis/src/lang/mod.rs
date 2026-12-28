pub mod c;
pub mod cpp;
pub mod csharp;
pub mod go;
pub mod java;
pub mod javascript;
pub mod kotlin;
pub mod python;
pub mod ruby;
pub mod rust;
pub mod typescript;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use streaming_iterator::StreamingIterator;
use code_model::{NodeKind, SourceSpan, Visibility};
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, Tree};

use self::c::CAdapter;
use self::cpp::CppAdapter;
use self::csharp::CSharpAdapter;
use self::go::GoAdapter;
use self::java::JavaAdapter;
use self::javascript::JavaScriptAdapter;
use self::kotlin::KotlinAdapter;
use self::python::PythonAdapter;
use self::ruby::RubyAdapter;
use self::rust::RustAdapter;
use self::typescript::TypeScriptAdapter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LanguageId {
    TypeScript,
    Tsx,
    JavaScript,
    Jsx,
    Python,
    Java,
    Kotlin,
    Rust,
    Go,
    C,
    Cpp,
    CSharp,
    Ruby,
}

impl LanguageId {
    /// Returns true if two languages share the same type/module ecosystem (e.g. TS, TSX, JS, JSX).
    pub fn is_compatible_with(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Rust, Self::Rust)
                | (Self::Go, Self::Go)
                | (Self::C, Self::C)
                | (Self::Cpp, Self::Cpp)
                | (Self::CSharp, Self::CSharp)
                | (Self::Ruby, Self::Ruby)
                | (Self::Python, Self::Python)
                | (Self::Java, Self::Java)
                | (Self::Kotlin, Self::Kotlin)
                | (
                    Self::TypeScript | Self::Tsx | Self::JavaScript | Self::Jsx,
                    Self::TypeScript | Self::Tsx | Self::JavaScript | Self::Jsx
                )
        )
    }
}

pub trait LanguageAdapter: Sync {
    fn id(&self) -> LanguageId;
    fn ts_language(&self) -> Language;
    fn queries(&self) -> (&'static str, &'static str, &'static str);

    fn unwrap_symbol_node<'a>(
        &self,
        node: Node<'a>,
        _sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        Some((node, false))
    }

    /// Optional per-language filter evaluated before a captured symbol is emitted.
    /// `name_decl` is the raw node captured as `@name`, before name resolution.
    fn accepts_symbol(
        &self,
        _node: Node,
        _name_decl: Node,
        _source: &str,
        _sym_capture: &str,
    ) -> bool {
        true
    }

    /// Resolves the raw `@name` capture (which may be a declarator node) to the
    /// actual identifier node whose text and span should be used as the symbol name.
    fn resolve_symbol_name_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        node
    }

    fn refine_symbol_kind(&self, kind: NodeKind, _owner_name: Option<&str>) -> NodeKind {
        kind
    }

    fn find_owner_name(&self, _node: Node, _source: &str) -> Option<String> {
        None
    }

    fn detect_visibility(
        &self,
        node: Node,
        _name_node: Node,
        source: &str,
        exported: bool,
    ) -> Visibility;

    fn has_fatal_parse_errors(&self, root: Node, _symbols: &[ExtractedSymbol]) -> bool {
        root.has_error()
    }

    fn normalize_import(&self, raw: &str) -> Vec<String>;

    fn collect_extra_calls(
        &self,
        _root: Node,
        _source: &str,
        _symbols: &[ExtractedSymbol],
        _out: &mut Vec<ExtractedCall>,
    ) {
    }

    fn callee_name(&self, node: Node, source: &str) -> Option<String> {
        let name = node_text(node, source).trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    fn is_type_declaration_name(&self, _node: Node) -> bool {
        false
    }

    fn type_ref_node_kinds(&self) -> &'static [&'static str] {
        &["type_identifier"]
    }

    fn is_type_ref_node(&self, node: Node) -> bool {
        self.type_ref_node_kinds().contains(&node.kind())
    }

    fn extract_type_ref_name(&self, node: Node, source: &str) -> Option<String> {
        let name = node_text(node, source).trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    fn import_matches_file(
        &self,
        importing_file: &str,
        target_file: &str,
        symbol_name: &str,
        imports: &[&str],
        package_roots: &[String],
    ) -> bool;

    fn is_member_container_kind(&self, _kind: &str) -> bool {
        false
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        matches!(kind, "statement_block" | "block")
    }

    /// Returns the node whose direct children are the statements of a block-like node.
    /// Grammars with an intermediate statement-list node (e.g. Go) override this so
    /// wrapper and extraction analysis see individual statements.
    fn block_contents_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        node
    }

    fn is_wrapper_kind(&self, _kind: &str) -> bool {
        false
    }

    fn is_literal_kind(&self, _kind: &str) -> bool {
        false
    }
}

/// Returns true when a call qualifier names `owner` (e.g. `Owner`, `path::Owner`,
/// or `path.Owner`).
pub fn qualifier_matches_owner(qualifier: &str, owner: &str) -> bool {
    let qualifier = qualifier.strip_suffix("()").unwrap_or(qualifier);
    qualifier == owner
        || qualifier.ends_with(&format!("::{owner}"))
        || qualifier.ends_with(&format!(".{owner}"))
}

/// Resolves a call site to a candidate symbol using import scoping, qualifier/owner
/// matching, and a conservative fallback for unique method names called through values.
#[allow(clippy::too_many_arguments)]
pub fn call_matches_symbol(
    importing_file: &str,
    target_file: &str,
    target_name: &str,
    target_owner: Option<&str>,
    enclosing_owner: Option<&str>,
    call: &ExtractedCall,
    imports: &[&str],
    package_roots: &[String],
    lang: LanguageId,
    unique_name: bool,
) -> bool {
    if call.callee != target_name {
        return false;
    }
    let same_file = importing_file == target_file;
    let adapter = lang.adapter();
    if let Some(owner) = target_owner {
        let imported = !same_file
            && adapter.import_matches_file(
                importing_file,
                target_file,
                owner,
                imports,
                package_roots,
            );
        match call.qualifier.as_deref() {
            Some(q) if qualifier_matches_owner(q, owner) => {
                if same_file || imported {
                    return true;
                }
                if q.contains("::") || q.contains('.') {
                    return adapter.import_matches_file(
                        importing_file,
                        target_file,
                        owner,
                        &[q],
                        package_roots,
                    );
                }
                false
            }
            Some(q) if matches!(q, "Self" | "self" | "this") => {
                enclosing_owner == Some(owner) && (same_file || imported)
            }
            Some(_) | None => unique_name && (same_file || imported),
        }
    } else {
        if same_file {
            return true;
        }
        if adapter.import_matches_file(
            importing_file,
            target_file,
            target_name,
            imports,
            package_roots,
        ) {
            return true;
        }
        if let Some(q) = call.qualifier.as_deref()
            && !matches!(q, "Self" | "self" | "this")
        {
            let path = format!("{q}::{target_name}");
            if adapter.import_matches_file(
                importing_file,
                target_file,
                target_name,
                &[path.as_str()],
                package_roots,
            ) {
                return true;
            }
        }
        false
    }
}

/// Resolves a type reference to a candidate symbol using import scoping.
pub fn type_ref_matches_symbol(
    importing_file: &str,
    target_file: &str,
    target_name: &str,
    imports: &[&str],
    package_roots: &[String],
    lang: LanguageId,
) -> bool {
    importing_file == target_file
        || lang.adapter().import_matches_file(
            importing_file,
            target_file,
            target_name,
            imports,
            package_roots,
        )
}

/// Extracts the owner type name from a canonical symbol id such as
/// `sym:path:Type.method`.
pub fn canonical_owner_name(canonical_id: &str) -> Option<&str> {
    let qualified = canonical_id.rsplit_once(':').map(|(_, q)| q)?;
    qualified.rsplit_once('.').map(|(owner, _)| owner)
}

static TS_ADAPTER: TypeScriptAdapter = TypeScriptAdapter { is_tsx: false };
static TSX_ADAPTER: TypeScriptAdapter = TypeScriptAdapter { is_tsx: true };
static JS_ADAPTER: JavaScriptAdapter = JavaScriptAdapter { is_jsx: false };
static JSX_ADAPTER: JavaScriptAdapter = JavaScriptAdapter { is_jsx: true };
static PY_ADAPTER: PythonAdapter = PythonAdapter;
static JAVA_ADAPTER: JavaAdapter = JavaAdapter;
static KOTLIN_ADAPTER: KotlinAdapter = KotlinAdapter;
static RUST_ADAPTER: RustAdapter = RustAdapter;
static GO_ADAPTER: GoAdapter = GoAdapter;
static C_ADAPTER: CAdapter = CAdapter;
static CPP_ADAPTER: CppAdapter = CppAdapter;
static CSHARP_ADAPTER: CSharpAdapter = CSharpAdapter;
static RUBY_ADAPTER: RubyAdapter = RubyAdapter;

impl LanguageId {
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit('.').next()?;
        match ext {
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "jsx" => Some(Self::Jsx),
            "py" => Some(Self::Python),
            "java" => Some(Self::Java),
            "kt" | "kts" => Some(Self::Kotlin),
            "rs" => Some(Self::Rust),
            "go" => Some(Self::Go),
            "c" | "h" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h++" | "ipp" | "tpp" => Some(Self::Cpp),
            "cs" => Some(Self::CSharp),
            "rb" | "rake" | "gemspec" => Some(Self::Ruby),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::TypeScript | Self::Tsx => "ts",
            Self::JavaScript | Self::Jsx => "js",
            Self::Python => "py",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Rust => "rust",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "csharp",
            Self::Ruby => "ruby",
        }
    }

    pub fn adapter(self) -> &'static dyn LanguageAdapter {
        match self {
            Self::TypeScript => &TS_ADAPTER,
            Self::Tsx => &TSX_ADAPTER,
            Self::JavaScript => &JS_ADAPTER,
            Self::Jsx => &JSX_ADAPTER,
            Self::Python => &PY_ADAPTER,
            Self::Java => &JAVA_ADAPTER,
            Self::Kotlin => &KOTLIN_ADAPTER,
            Self::Rust => &RUST_ADAPTER,
            Self::Go => &GO_ADAPTER,
            Self::C => &C_ADAPTER,
            Self::Cpp => &CPP_ADAPTER,
            Self::CSharp => &CSHARP_ADAPTER,
            Self::Ruby => &RUBY_ADAPTER,
        }
    }

    pub fn ts_language(self) -> Language {
        self.adapter().ts_language()
    }

    fn compiled_queries(self) -> &'static CompiledQueries {
        static TS_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static TSX_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static JS_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static PY_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static JAVA_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static KOTLIN_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static RUST_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static GO_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static C_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static CPP_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static CSHARP_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();
        static RUBY_QUERIES: OnceLock<CompiledQueries> = OnceLock::new();

        let cell = match self {
            Self::TypeScript => &TS_QUERIES,
            Self::Tsx => &TSX_QUERIES,
            Self::JavaScript | Self::Jsx => &JS_QUERIES,
            Self::Python => &PY_QUERIES,
            Self::Java => &JAVA_QUERIES,
            Self::Kotlin => &KOTLIN_QUERIES,
            Self::Rust => &RUST_QUERIES,
            Self::Go => &GO_QUERIES,
            Self::C => &C_QUERIES,
            Self::Cpp => &CPP_QUERIES,
            Self::CSharp => &CSHARP_QUERIES,
            Self::Ruby => &RUBY_QUERIES,
        };
        cell.get_or_init(|| {
            let adapter = self.adapter();
            let ts_lang = adapter.ts_language();
            let (symbols_scm, imports_scm, calls_scm) = adapter.queries();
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
    /// Whether to compute normalized AST hashes and body token vectors for matching and diffing.
    pub compute_diff_fingerprints: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            compute_diff_fingerprints: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedSymbol {
    pub file: String,
    pub kind: NodeKind,
    pub subkind: Option<String>,
    pub name: String,
    pub qualified_name: String,
    pub owner_name: Option<String>,
    pub visibility: Visibility,
    pub span: SourceSpan,
    /// Source span of the declaration's identifier/name node (not the whole symbol body).
    pub name_span: SourceSpan,
    pub signature_text: String,
    pub body_span: Option<SourceSpan>,
    pub normalized_ast_hash: u64,
    pub body_ast_hash: Option<u64>,
    pub body_tokens: Vec<u64>,
}

impl ExtractedSymbol {
    pub fn canonical_id(&self) -> String {
        format!("sym:{}:{}", self.file, self.qualified_name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedImport {
    pub source: String,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedCall {
    pub callee: String,
    pub qualifier: Option<String>,
    pub byte_offset: usize,
    pub enclosing_symbol: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

pub fn ensure_symbol_fingerprints(pf: &ParsedFile, sym: &mut ExtractedSymbol) {
    if sym.normalized_ast_hash != 0 || !sym.body_tokens.is_empty() {
        return;
    }
    let root = pf.tree.root_node();
    if let Some(node) = root.descendant_for_byte_range(sym.span.start_byte, sym.span.end_byte) {
        sym.normalized_ast_hash = hash_normalized_ast(node, &pf.source);
        let body_node = sym
            .body_span
            .as_ref()
            .and_then(|bs| root.descendant_for_byte_range(bs.start_byte, bs.end_byte));
        sym.body_ast_hash = body_node.map(|b| hash_normalized_ast(b, &pf.source));
        sym.body_tokens = collect_ast_tokens(body_node.unwrap_or(node), &pf.source);
    }
}

pub fn parse_file_with_options(
    path: &str,
    lang: LanguageId,
    source: &str,
    options: ParseOptions,
) -> Result<ParsedFile> {
    let adapter = lang.adapter();
    let ts_lang = adapter.ts_language();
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
        adapter,
        source,
        root,
        &queries.symbols,
        options.compute_diff_fingerprints,
    );
    let has_errors = adapter.has_fatal_parse_errors(root, &symbols);
    let imports = extract_imports(path, adapter, source, root, &queries.imports);
    let calls = extract_calls(adapter, source, root, &queries.calls, &symbols);
    let type_refs = extract_type_refs(adapter, source, root, &symbols);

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

fn extract_symbols(
    path: &str,
    adapter: &dyn LanguageAdapter,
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

        let (Some(raw_node), Some(name_n)) = (sym_node, name_node) else {
            continue;
        };

        let Some((node, exported)) = adapter.unwrap_symbol_node(raw_node, sym_capture) else {
            continue;
        };

        if !adapter.accepts_symbol(node, name_n, source, sym_capture) {
            continue;
        }

        let name_n = adapter.resolve_symbol_name_node(name_n);

        if !seen_ranges.insert((
            node.start_byte(),
            node.end_byte(),
            name_n.start_byte(),
            name_n.end_byte(),
        )) {
            continue;
        }

        let name = node_text(name_n, source).to_string();
        let owner_name = adapter.find_owner_name(node, source);

        let (base_kind, subkind) = match sym_capture {
            "symbol.function" => (NodeKind::Function, None),
            "symbol.method" => (NodeKind::Method, None),
            "symbol.class" => (NodeKind::Class, None),
            "symbol.interface" => (NodeKind::Type, Some("interface".to_string())),
            "symbol.struct" => (NodeKind::Type, Some("struct".to_string())),
            "symbol.enum" => (NodeKind::Type, Some("enum".to_string())),
            "symbol.trait" => (NodeKind::Type, Some("trait".to_string())),
            "symbol.type_alias" => (NodeKind::Type, Some("type_alias".to_string())),
            "symbol.const" => (NodeKind::Variable, Some("const".to_string())),
            "symbol.let" => (NodeKind::Variable, Some("let".to_string())),
            "symbol.var" => (NodeKind::Variable, Some("var".to_string())),
            "symbol.static" => (NodeKind::Variable, Some("static".to_string())),
            "symbol.macro" => (NodeKind::Macro, None),
            "symbol.module" => (NodeKind::Module, None),
            _ => (NodeKind::Variable, None),
        };

        let kind = adapter.refine_symbol_kind(base_kind, owner_name.as_deref());

        let qualified_name = match &owner_name {
            Some(owner) => format!("{owner}.{name}"),
            None => name.clone(),
        };

        let visibility = adapter.detect_visibility(node, name_n, source, exported);
        let span = node_to_span(path, node);
        let name_span = node_to_span(path, name_n);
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
            name_span,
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
    adapter: &dyn LanguageAdapter,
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
            for normalized in adapter.normalize_import(raw) {
                imports.push(ExtractedImport {
                    source: normalized,
                    span: span.clone(),
                });
            }
        }
    }
    imports
}

fn call_qualifier(node: Node, source: &str) -> Option<String> {
    if node.kind() == "qualified_identifier" {
        return qualified_identifier_scope(node, source);
    }
    let mut callee = node;
    while let Some(parent) = callee.parent() {
        if matches!(
            parent.kind(),
            "generic_name" | "template_function" | "template_method"
        ) {
            callee = parent;
            continue;
        }
        if parent.kind() == "scoped_identifier" {
            return parent
                .child_by_field_name("path")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "qualified_identifier" {
            return qualified_identifier_scope(parent, source);
        }
        if parent.kind() == "field_expression" {
            return parent
                .child_by_field_name("value")
                .or_else(|| parent.child_by_field_name("argument"))
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "member_expression" {
            return parent
                .child_by_field_name("object")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "selector_expression" {
            return parent
                .child_by_field_name("operand")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "attribute" {
            return parent
                .child_by_field_name("object")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "method_invocation" {
            return parent
                .child_by_field_name("object")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "method_reference" {
            return parent
                .named_child(0)
                .filter(|p| p.id() != callee.id())
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "navigation_expression" {
            let mut cursor = parent.walk();
            return parent
                .named_children(&mut cursor)
                .filter(|p| p.end_byte() <= callee.start_byte())
                .last()
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "member_access_expression" {
            if let Some(expr) = parent.child_by_field_name("expression") {
                return Some(node_text(expr, source).trim().to_string())
                    .filter(|s| !s.is_empty());
            }
            let mut cursor = parent.walk();
            let children: Vec<Node> = parent.children(&mut cursor).collect();
            return children
                .into_iter()
                .filter(|p| p.end_byte() <= callee.start_byte())
                .filter(|p| !matches!(node_text(*p, source).trim(), "." | "?." | "!" | "-" | ">"))
                .last()
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if parent.kind() == "call"
            && parent
                .child_by_field_name("method")
                .is_some_and(|method| method.id() == callee.id())
        {
            return parent
                .child_by_field_name("receiver")
                .map(|p| node_text(p, source).trim().to_string())
                .filter(|s| !s.is_empty());
        }
        return None;
    }
    None
}

fn qualified_identifier_scope(parent: Node, source: &str) -> Option<String> {
    let collect_scopes = |mut current: Node, out: &mut Vec<String>| {
        loop {
            if current.kind() != "qualified_identifier" {
                break;
            }
            if let Some(scope) = current.child_by_field_name("scope")
                && let Some(cleaned) = clean_cpp_scope(node_text(scope, source))
            {
                out.push(cleaned);
            }
            match current.child_by_field_name("name") {
                Some(name) if name.kind() == "qualified_identifier" => current = name,
                _ => break,
            }
        }
    };
    let mut parts = Vec::new();
    collect_scopes(parent, &mut parts);
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("::"))
    }
}

fn clean_cpp_scope(text: &str) -> Option<String> {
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

fn extract_calls(
    adapter: &dyn LanguageAdapter,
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
                let Some(callee) = adapter.callee_name(cap.node, source) else {
                    continue;
                };
                let qualifier = call_qualifier(cap.node, source);
                let byte_offset = cap.node.start_byte();
                let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
                calls.push(ExtractedCall {
                    callee,
                    qualifier,
                    byte_offset,
                    enclosing_symbol,
                });
            }
        }
    }

    adapter.collect_extra_calls(root, source, symbols, &mut calls);
    calls
}

fn extract_type_refs(
    adapter: &dyn LanguageAdapter,
    source: &str,
    root: Node,
    symbols: &[ExtractedSymbol],
) -> Vec<ExtractedTypeRef> {
    let mut refs = Vec::new();
    let kinds = adapter.type_ref_node_kinds();
    collect_type_refs(adapter, kinds, root, source, symbols, &mut refs);
    refs
}

fn collect_type_refs(
    adapter: &dyn LanguageAdapter,
    type_ref_kinds: &[&str],
    node: Node,
    source: &str,
    symbols: &[ExtractedSymbol],
    out: &mut Vec<ExtractedTypeRef>,
) {
    if adapter.is_type_ref_node(node) && !adapter.is_type_declaration_name(node) {
        if let Some(type_name) = adapter.extract_type_ref_name(node, source) {
            let byte_offset = node.start_byte();
            let enclosing_symbol = find_enclosing_symbol(symbols, byte_offset);
            out.push(ExtractedTypeRef {
                type_name,
                byte_offset,
                enclosing_symbol,
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_type_refs(adapter, type_ref_kinds, child, source, symbols, out);
    }
}

pub(crate) fn find_enclosing_symbol(
    symbols: &[ExtractedSymbol],
    byte_offset: usize,
) -> Option<String> {
    // `symbols` is sorted by `(span.start_byte, Reverse(span.end_byte))`.
    // Any symbol starting after `byte_offset` cannot enclose it.
    let cutoff = symbols.partition_point(|s| s.span.start_byte <= byte_offset);
    symbols[..cutoff]
        .iter()
        .rev()
        .filter(|s| byte_offset < s.span.end_byte)
        .min_by_key(|s| s.span.end_byte - s.span.start_byte)
        .map(|s| s.canonical_id())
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

pub(crate) fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_ast_tokens(node: Node, source: &str) -> Vec<u64> {
    let mut tokens = Vec::new();
    collect_tokens_rec(node, source, &mut tokens);
    tokens
}

pub fn token_hash(node: Node, source: &str) -> Option<u64> {
    if node.child_count() != 0 || is_comment_kind(node.kind()) {
        return None;
    }
    let txt = node_text(node, source).trim();
    if txt.is_empty() || matches!(txt, "{" | "}" | "(" | ")" | ";" | ",") {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    node.kind().hash(&mut hasher);
    txt.hash(&mut hasher);
    Some(hasher.finish())
}

fn collect_tokens_rec(node: Node, source: &str, out: &mut Vec<u64>) {
    if is_comment_kind(node.kind()) {
        return;
    }
    if node.child_count() == 0 {
        if let Some(h) = token_hash(node, source) {
            out.push(h);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tokens_rec(child, source, out);
    }
}
