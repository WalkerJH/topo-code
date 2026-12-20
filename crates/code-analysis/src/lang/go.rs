use super::{LanguageAdapter, LanguageId, node_text};
use crate::workspace::{match_package_root, package_name_for_file};
use code_model::Visibility;
use tree_sitter::{Language, Node};

const GO_SYMBOLS_SCM: &str = include_str!("../../queries/go/symbols.scm");
const GO_IMPORTS_SCM: &str = include_str!("../../queries/go/imports.scm");
const GO_CALLS_SCM: &str = include_str!("../../queries/go/calls.scm");

pub struct GoAdapter;

impl LanguageAdapter for GoAdapter {
    fn id(&self) -> LanguageId {
        LanguageId::Go
    }

    fn ts_language(&self) -> Language {
        tree_sitter_go::LANGUAGE.into()
    }

    fn queries(&self) -> (&'static str, &'static str, &'static str) {
        (GO_SYMBOLS_SCM, GO_IMPORTS_SCM, GO_CALLS_SCM)
    }

    fn unwrap_symbol_node<'a>(
        &self,
        node: Node<'a>,
        sym_capture: &str,
    ) -> Option<(Node<'a>, bool)> {
        match sym_capture {
            // `type Foo Bar` is captured by both the specific struct/interface patterns and the
            // generic type-spec pattern; let the specific pattern own those declarations.
            "symbol.type_alias" if node.kind() == "type_spec" => {
                let type_node = node.child_by_field_name("type")?;
                if matches!(type_node.kind(), "struct_type" | "interface_type") {
                    return None;
                }
            }
            "symbol.const" | "symbol.var" | "symbol.struct" | "symbol.interface"
            | "symbol.type_alias" => {
                // Keep package-level declarations only so function-local declarations do not
                // fragment the enclosing function symbol.
                if !is_top_level_declaration(node) {
                    return None;
                }
            }
            _ => {}
        }
        Some((node, false))
    }

    fn find_owner_name(&self, node: Node, source: &str) -> Option<String> {
        let method = std::iter::once(node)
            .chain(ancestors(node))
            .find(|n| n.kind() == "method_declaration")?;
        let receiver = method.child_by_field_name("receiver")?;
        let type_node = first_descendant_of_kind(receiver, "type_identifier")?;
        Some(node_text(type_node, source).trim().to_string())
    }

    fn detect_visibility(
        &self,
        _node: Node,
        name_node: Node,
        source: &str,
        _exported: bool,
    ) -> Visibility {
        let name = node_text(name_node, source).trim_start();
        if name.chars().next().is_some_and(char::is_uppercase) {
            Visibility::Public
        } else {
            Visibility::Private
        }
    }

    fn normalize_import(&self, raw: &str) -> Vec<String> {
        let cleaned = raw
            .trim()
            .trim_matches(|c| c == '"' || c == '`')
            .to_string();
        vec![cleaned]
    }

    fn is_type_declaration_name(&self, node: Node) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        if matches!(parent.kind(), "type_spec" | "type_alias") {
            return parent
                .child_by_field_name("name")
                .is_some_and(|name_node| name_node.id() == node.id());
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
        // All files in the same directory belong to the same Go package and can reference each
        // other without an import.
        let importing_dir = file_dir(importing_file);
        let target_dir_abs = file_dir(target_file);
        if importing_dir == target_dir_abs {
            return true;
        }

        let target_root = match_package_root(target_file, package_roots);
        let target_pkg_dir = target_root
            .map(|(_, _, rest)| file_dir(rest))
            .unwrap_or(target_dir_abs);
        let target_root_pkg = target_root
            .map(|(_, pkg, _)| pkg.to_string())
            .or_else(|| package_name_for_file(target_file, package_roots).map(str::to_string))
            .unwrap_or_default();

        imports.iter().any(|raw_imp| {
            let imp = raw_imp.trim().trim_matches(|c| c == '"' || c == '`');
            if imp.is_empty() {
                return false;
            }
            if !target_pkg_dir.is_empty() {
                return imp == target_pkg_dir || imp.ends_with(&format!("/{target_pkg_dir}"));
            }
            if target_root_pkg.is_empty() {
                return false;
            }
            // For the module root package, the import path is the module path, whose final
            // segment commonly matches the module directory name.
            let normalized = strip_major_version_suffix(imp);
            normalized == target_root_pkg || normalized.ends_with(&format!("/{target_root_pkg}"))
        })
    }

    fn is_member_container_kind(&self, kind: &str) -> bool {
        matches!(kind, "field_declaration_list" | "interface_type")
    }

    fn is_block_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "block" | "expression_case" | "type_case" | "default_case" | "communication_case"
        )
    }

    fn block_contents_node<'a>(&self, node: Node<'a>) -> Node<'a> {
        if matches!(
            node.kind(),
            "block" | "expression_case" | "type_case" | "default_case" | "communication_case"
        ) {
            let mut cursor = node.walk();
            if let Some(statements) = node
                .named_children(&mut cursor)
                .find(|child| child.kind() == "statement_list")
            {
                return statements;
            }
        }
        node
    }

    fn is_wrapper_kind(&self, kind: &str) -> bool {
        matches!(
            kind,
            "if_statement"
                | "for_statement"
                | "expression_switch_statement"
                | "type_switch_statement"
                | "select_statement"
                | "defer_statement"
                | "go_statement"
        )
    }

    fn is_literal_kind(&self, kind: &str) -> bool {
        matches!(kind, "interpreted_string_literal" | "raw_string_literal")
    }
}

fn ancestors(node: Node) -> impl Iterator<Item = Node> {
    let mut cur = node.parent();
    std::iter::from_fn(move || {
        let next = cur?;
        cur = next.parent();
        Some(next)
    })
}

fn first_descendant_of_kind<'a>(root: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if root.kind() == kind {
        return Some(root);
    }
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if let Some(found) = first_descendant_of_kind(child, kind) {
            return Some(found);
        }
    }
    None
}

fn is_top_level_declaration(node: Node) -> bool {
    for ancestor in ancestors(node) {
        match ancestor.kind() {
            "source_file" => return true,
            "block" | "statement_list" | "func_literal" => return false,
            _ => {}
        }
    }
    false
}

fn file_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn strip_major_version_suffix(import_path: &str) -> &str {
    let Some((prefix, last)) = import_path.rsplit_once('/') else {
        return import_path;
    };
    let is_major_version =
        last.len() >= 2 && last.starts_with('v') && last[1..].bytes().all(|b| b.is_ascii_digit());
    if is_major_version {
        prefix
    } else {
        import_path
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LanguageId, ParseOptions, parse_file_with_options};
    use code_model::{NodeKind, Visibility};

    const SAMPLE: &str = r#"package billing

import (
	"fmt"
	"example.com/acme/billing/handlers"
)

const MaxTotal = 100

const (
	minTotal = 1
	Label, hidden = "a", "b"
)

var Current = NewInvoice()

type Invoice struct {
	Total int
}

type Reader interface {
	Read() error
}

type ID = string

type Amount int

type List[T any] struct {
	items []T
}

func NewInvoice() *Invoice {
	return &Invoice{}
}

func (i *Invoice) TotalCents() int {
	local := 1
	const inner = 2
	type localType struct{}
	return i.Total*100 + local + inner
}

func (l *List[T]) Len() int {
	return len(l.items)
}

func external()

func run() {
	_ = fmt.Sprint("x")
	h := handlers.NewHandler()
	h.Handle()
}
"#;

    fn parse_go(source: &str) -> super::super::ParsedFile {
        parse_file_with_options(
            "services/billing/example.go",
            LanguageId::Go,
            source,
            ParseOptions::default(),
        )
        .expect("parse go")
    }

    #[test]
    fn extracts_go_symbols_visibility_owners_imports_calls_and_type_refs() {
        let parsed = parse_go(SAMPLE);
        assert!(!parsed.has_errors);
        assert_eq!(parsed.lang.key(), "go");

        let find = |qualified: &str| {
            parsed
                .symbols
                .iter()
                .find(|s| s.qualified_name == qualified)
                .unwrap_or_else(|| {
                    panic!(
                        "missing {qualified}; got {:?}",
                        parsed
                            .symbols
                            .iter()
                            .map(|s| &s.qualified_name)
                            .collect::<Vec<_>>()
                    )
                })
        };

        let max_total = find("MaxTotal");
        assert_eq!(max_total.kind, NodeKind::Variable);
        assert_eq!(max_total.subkind.as_deref(), Some("const"));
        assert_eq!(max_total.visibility, Visibility::Public);

        let min_total = find("minTotal");
        assert_eq!(min_total.visibility, Visibility::Private);

        assert_eq!(find("Label").visibility, Visibility::Public);
        assert_eq!(find("hidden").visibility, Visibility::Private);

        let current = find("Current");
        assert_eq!(current.kind, NodeKind::Variable);
        assert_eq!(current.subkind.as_deref(), Some("var"));

        let invoice = find("Invoice");
        assert_eq!(invoice.kind, NodeKind::Type);
        assert_eq!(invoice.subkind.as_deref(), Some("struct"));
        assert!(invoice.body_span.is_some());

        let reader = find("Reader");
        assert_eq!(reader.kind, NodeKind::Type);
        assert_eq!(reader.subkind.as_deref(), Some("interface"));

        assert_eq!(find("ID").subkind.as_deref(), Some("type_alias"));
        assert_eq!(find("Amount").subkind.as_deref(), Some("type_alias"));
        assert_eq!(find("List").subkind.as_deref(), Some("struct"));

        let new_invoice = find("NewInvoice");
        assert_eq!(new_invoice.kind, NodeKind::Function);
        assert_eq!(new_invoice.visibility, Visibility::Public);
        assert!(new_invoice.body_span.is_some());

        let total_cents = find("Invoice.TotalCents");
        assert_eq!(total_cents.kind, NodeKind::Method);
        assert_eq!(total_cents.owner_name.as_deref(), Some("Invoice"));
        assert_eq!(total_cents.visibility, Visibility::Public);

        let len_method = find("List.Len");
        assert_eq!(len_method.kind, NodeKind::Method);
        assert_eq!(len_method.owner_name.as_deref(), Some("List"));

        let external = find("external");
        assert_eq!(external.kind, NodeKind::Function);
        assert_eq!(external.visibility, Visibility::Private);
        assert!(external.body_span.is_none());

        let run = find("run");
        assert_eq!(run.kind, NodeKind::Function);
        assert_eq!(run.visibility, Visibility::Private);

        let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
        for local in ["local", "inner", "localType", "h"] {
            assert!(
                !names.contains(&local),
                "unexpected local symbol {local}: {names:?}"
            );
        }

        let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
        assert_eq!(imports, vec!["fmt", "example.com/acme/billing/handlers"]);

        let callees: Vec<(&str, Option<&str>)> = parsed
            .calls
            .iter()
            .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
            .collect();
        assert!(callees.contains(&("Sprint", Some("fmt"))), "{callees:?}");
        assert!(
            callees.contains(&("NewHandler", Some("handlers"))),
            "{callees:?}"
        );
        assert!(callees.contains(&("Handle", Some("h"))), "{callees:?}");
        assert!(callees.contains(&("NewInvoice", None)), "{callees:?}");

        let type_ref_names: Vec<&str> = parsed
            .type_refs
            .iter()
            .map(|r| r.type_name.as_str())
            .collect();
        assert!(type_ref_names.contains(&"Invoice"));
        assert!(type_ref_names.contains(&"List"));
        assert!(!type_ref_names.contains(&"Reader"));
        assert!(!type_ref_names.contains(&"ID"));
        assert!(!type_ref_names.contains(&"Amount"));
    }

    #[test]
    fn matches_go_package_imports_conservatively() {
        let adapter = LanguageId::Go.adapter();
        let roots = vec!["services/billing".to_string()];
        let imports = ["example.com/acme/billing/handlers"];

        assert!(adapter.import_matches_file(
            "services/billing/main.go",
            "services/billing/handlers/invoice.go",
            "NewHandler",
            &imports,
            &roots,
        ));
        assert!(adapter.import_matches_file(
            "services/billing/handlers/a.go",
            "services/billing/handlers/b.go",
            "helper",
            &[],
            &roots,
        ));
        assert!(!adapter.import_matches_file(
            "services/billing/main.go",
            "services/billing/store/invoice.go",
            "NewHandler",
            &imports,
            &roots,
        ));
        assert!(adapter.import_matches_file(
            "services/billing/cmd/main.go",
            "services/billing/invoice.go",
            "NewInvoice",
            &["example.com/acme/billing"],
            &roots,
        ));
        assert!(adapter.import_matches_file(
            "services/billing/cmd/main.go",
            "services/billing/invoice.go",
            "NewInvoice",
            &["example.com/acme/billing/v2"],
            &roots,
        ));
    }
}
