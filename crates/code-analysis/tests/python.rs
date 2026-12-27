use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported python path");
    parse_file_with_options(path, lang, source, ParseOptions::default()).expect("parse")
}

fn find<'a>(symbols: &'a [ExtractedSymbol], qualified: &str) -> &'a ExtractedSymbol {
    symbols
        .iter()
        .find(|s| s.qualified_name == qualified)
        .unwrap_or_else(|| {
            panic!(
                "missing {qualified}; got {:?}",
                symbols
                    .iter()
                    .map(|s| &s.qualified_name)
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn detects_python_extension_and_ecosystem() {
    let lang = LanguageId::from_path("pkg/service.py");
    assert_eq!(lang, Some(LanguageId::Python));
    assert_eq!(lang.unwrap().key(), "py");
    assert!(lang.unwrap().is_compatible_with(LanguageId::Python));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::JavaScript));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Rust));
}

#[test]
fn extracts_python_symbols_visibility_owners_imports_and_calls() {
    let src = r#"import os
import collections.abc as cabc
from billing.tax import compute_tax
from . import sibling
from ..shared.log import write_log

DEFAULT_TIMEOUT = 30
_INTERNAL_FLAG = False

def fetch_items(limit):
    local = limit * 2
    def inner():
        return local
    return inner()

def _helper(x):
    return os.path.join("a", x)

async def sync_all():
    return await fetch_items(DEFAULT_TIMEOUT)

@cache
def cached_total(items):
    return compute_tax(items)

class Invoice:
    class_attr = 1

    def __init__(self, amount):
        self.amount = amount

    def total(self):
        return self._apply_fee()

    def _apply_fee(self):
        return self.__round(self.amount)

    def __round(self, value):
        return write_log(value)

    @staticmethod
    def label():
        return sibling.name()

    class Meta:
        def describe(self):
            return cabc.Mapping
"#;

    let parsed = parse("src/billing/invoice.py", src);
    assert!(!parsed.has_errors);
    assert!(parsed.type_refs.is_empty());

    let default_timeout = find(&parsed.symbols, "DEFAULT_TIMEOUT");
    assert_eq!(default_timeout.kind, NodeKind::Variable);
    assert_eq!(default_timeout.subkind.as_deref(), Some("var"));
    assert_eq!(default_timeout.visibility, Visibility::Public);

    let internal_flag = find(&parsed.symbols, "_INTERNAL_FLAG");
    assert_eq!(internal_flag.visibility, Visibility::Private);

    let fetch = find(&parsed.symbols, "fetch_items");
    assert_eq!(fetch.kind, NodeKind::Function);
    assert_eq!(fetch.visibility, Visibility::Public);
    assert!(fetch.body_span.is_some());

    let helper = find(&parsed.symbols, "_helper");
    assert_eq!(helper.kind, NodeKind::Function);
    assert_eq!(helper.visibility, Visibility::Private);

    let sync_all = find(&parsed.symbols, "sync_all");
    assert_eq!(sync_all.kind, NodeKind::Function);
    assert_eq!(sync_all.visibility, Visibility::Public);

    let cached = find(&parsed.symbols, "cached_total");
    assert_eq!(cached.kind, NodeKind::Function);
    assert!(cached.signature_text.starts_with("@cache"));

    let invoice = find(&parsed.symbols, "Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.visibility, Visibility::Public);

    let init = find(&parsed.symbols, "Invoice.__init__");
    assert_eq!(init.kind, NodeKind::Method);
    assert_eq!(init.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(init.visibility, Visibility::Public);

    let total = find(&parsed.symbols, "Invoice.total");
    assert_eq!(total.kind, NodeKind::Method);
    assert_eq!(total.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(total.visibility, Visibility::Public);

    let apply_fee = find(&parsed.symbols, "Invoice._apply_fee");
    assert_eq!(apply_fee.kind, NodeKind::Method);
    assert_eq!(apply_fee.visibility, Visibility::Private);

    let round = find(&parsed.symbols, "Invoice.__round");
    assert_eq!(round.kind, NodeKind::Method);
    assert_eq!(round.visibility, Visibility::Private);

    let label = find(&parsed.symbols, "Invoice.label");
    assert_eq!(label.kind, NodeKind::Method);
    assert_eq!(label.visibility, Visibility::Public);
    assert!(label.signature_text.starts_with("@staticmethod"));

    let meta = find(&parsed.symbols, "Invoice.Meta");
    assert_eq!(meta.kind, NodeKind::Class);
    assert_eq!(meta.owner_name.as_deref(), Some("Invoice"));

    let describe = find(&parsed.symbols, "Meta.describe");
    assert_eq!(describe.kind, NodeKind::Method);
    assert_eq!(describe.owner_name.as_deref(), Some("Meta"));

    for local in ["local", "inner", "class_attr"] {
        assert!(
            parsed.symbols.iter().all(|s| s.name != local),
            "unexpected local/attribute symbol {local}"
        );
    }

    let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(
        imports,
        vec![
            "os",
            "collections.abc",
            "billing.tax",
            ".",
            "..shared.log",
        ]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("compute_tax", None)), "{calls:?}");
    assert!(calls.contains(&("write_log", None)), "{calls:?}");
    assert!(calls.contains(&("join", Some("os.path"))), "{calls:?}");
    assert!(calls.contains(&("_apply_fee", Some("self"))), "{calls:?}");
    assert!(calls.contains(&("__round", Some("self"))), "{calls:?}");
    assert!(calls.contains(&("name", Some("sibling"))), "{calls:?}");
}

#[test]
fn matches_python_imports_conservatively() {
    let adapter = LanguageId::Python.adapter();

    assert!(adapter.import_matches_file(
        "src/billing/invoice.py",
        "src/billing/tax.py",
        "compute_tax",
        &["billing.tax"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/billing/invoice.py",
        "src/billing/tax.py",
        "compute_tax",
        &[".tax"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/billing/invoice.py",
        "src/billing/sibling.py",
        "sibling",
        &["."],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/billing/invoice.py",
        "src/shared/log.py",
        "write_log",
        &["..shared.log"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "app/main.py",
        "src/pkg/__init__.py",
        "run",
        &["pkg"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "app/main.py",
        "src/pkg/sub.py",
        "sub",
        &["pkg"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/billing/invoice.py",
        "src/billing/other_tax.py",
        "compute_tax",
        &["tax"],
        &[],
    ));
}
