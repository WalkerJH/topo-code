use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported cpp path");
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
fn detects_cpp_extensions() {
    for (path, expected) in [
        ("src/Invoice.cpp", LanguageId::Cpp),
        ("src/Invoice.cc", LanguageId::Cpp),
        ("src/Invoice.cxx", LanguageId::Cpp),
        ("include/Invoice.hpp", LanguageId::Cpp),
        ("include/Invoice.hxx", LanguageId::Cpp),
        ("include/Invoice.h", LanguageId::C),
        ("src/app.cpp", LanguageId::Cpp),
    ] {
        assert_eq!(LanguageId::from_path(path), Some(expected), "{path}");
    }
    assert_eq!(LanguageId::Cpp.key(), "cpp");
    assert!(LanguageId::Cpp.is_compatible_with(LanguageId::Cpp));
    assert!(!LanguageId::Cpp.is_compatible_with(LanguageId::C));
}

#[test]
fn extracts_cpp_symbols_visibility_owners_imports_calls_and_type_refs() {
    let src = r#"#include "billing/Invoice.hpp"
#include "shared/Money.hpp"
#include <vector>
#include "config.h"

#define SCALE 100
#define APPLY(x) ((x) * SCALE)

namespace acme::billing {

constexpr int MAX_ITEMS = 100;
static const int HIDDEN_LIMIT = 5;
static int helper(int value);
static int helper(int value) { return value * 2; }

class Invoice : public Payable, private Financial {
public:
    static constexpr int DEFAULT_LIMIT = 10;
    Invoice(int count) : count_(count) {}
    int totalCents() const { return computeTotal(count_); }

protected:
    int applyFee(int value) { return value + shared::DEFAULT_CENTS; }

private:
    int count_;
    void reset(std::vector<shared::Money>& items) {
        auto local = [&]() { return helper(count_); };
        acme::shared::MathUtil::round(local());
        items.size();
    }
};

static int hiddenHelper() { return 1; }

namespace {
void localOnly() {}
}

}

void Invoice::refresh() {
    this->applyFee(count_);
}

using MoneyAlias = shared::Money;
typedef struct LegacyLegacy LegacyLegacy;
"#;
    let parsed = parse("src/billing/Invoice.cpp", src);
    assert!(!parsed.has_errors, "parse errors");

    let invoice = find(&parsed.symbols, "Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.visibility, Visibility::Public);

    let macro_def = find(&parsed.symbols, "SCALE");
    assert_eq!(macro_def.kind, NodeKind::Macro);
    let apply = find(&parsed.symbols, "APPLY");
    assert_eq!(apply.kind, NodeKind::Macro);

    let max_items = find(&parsed.symbols, "MAX_ITEMS");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.visibility, Visibility::Public);

    let hidden_limit = find(&parsed.symbols, "HIDDEN_LIMIT");
    assert_eq!(hidden_limit.subkind.as_deref(), Some("static"));
    assert_eq!(hidden_limit.visibility, Visibility::Private);

    let helpers: Vec<_> = parsed
        .symbols
        .iter()
        .filter(|s| s.name == "helper")
        .collect();
    assert_eq!(helpers.len(), 1, "prototype and definition should dedup");
    assert_eq!(helpers[0].visibility, Visibility::Private);

    let ctor = find(&parsed.symbols, "Invoice.Invoice");
    assert_eq!(ctor.kind, NodeKind::Method);
    assert_eq!(ctor.visibility, Visibility::Public);

    let default_limit = find(&parsed.symbols, "Invoice.DEFAULT_LIMIT");
    assert_eq!(default_limit.kind, NodeKind::Variable);
    assert_eq!(default_limit.subkind.as_deref(), Some("const"));
    assert_eq!(default_limit.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(default_limit.visibility, Visibility::Public);

    let total = find(&parsed.symbols, "Invoice.totalCents");
    assert_eq!(total.kind, NodeKind::Method);
    assert_eq!(total.visibility, Visibility::Public);

    let apply_fee = find(&parsed.symbols, "Invoice.applyFee");
    assert_eq!(apply_fee.visibility, Visibility::Internal);

    let reset = find(&parsed.symbols, "Invoice.reset");
    assert_eq!(reset.visibility, Visibility::Private);
    assert!(reset.body_span.is_some());

    let refresh = find(&parsed.symbols, "Invoice.refresh");
    assert_eq!(refresh.kind, NodeKind::Method);
    assert_eq!(refresh.visibility, Visibility::Private);

    for excluded in ["count_", "local", "hiddenHelper", "localOnly"] {
        if excluded == "hiddenHelper" || excluded == "localOnly" {
            assert!(
                parsed.symbols.iter().any(|s| s.name == excluded),
                "expected {excluded} function"
            );
        } else {
            assert!(
                parsed.symbols.iter().all(|s| s.name != excluded),
                "unexpected symbol {excluded}"
            );
        }
    }

    let alias = find(&parsed.symbols, "MoneyAlias");
    assert_eq!(alias.kind, NodeKind::Type);
    assert_eq!(alias.subkind.as_deref(), Some("type_alias"));

    let legacy: Vec<_> = parsed
        .symbols
        .iter()
        .filter(|s| s.name == "LegacyLegacy")
        .collect();
    assert_eq!(
        legacy.len(),
        1,
        "typedef alias should dedup tag: {:?}",
        parsed
            .symbols
            .iter()
            .map(|s| &s.qualified_name)
            .collect::<Vec<_>>()
    );

    let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(
        imports,
        vec![
            "billing/Invoice.hpp",
            "shared/Money.hpp",
            "vector",
            "config.h"
        ]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("helper", None)), "{calls:?}");
    assert!(calls.contains(&("applyFee", Some("this"))), "{calls:?}");
    assert!(
        calls.contains(&("round", Some("acme::shared::MathUtil"))),
        "{calls:?}"
    );
    assert!(calls.contains(&("size", Some("items"))), "{calls:?}");
    assert!(calls.contains(&("computeTotal", None)), "{calls:?}");

    let type_refs: Vec<&str> = parsed
        .type_refs
        .iter()
        .map(|r| r.type_name.as_str())
        .collect();
    assert!(type_refs.contains(&"Payable"), "{type_refs:?}");
    assert!(type_refs.contains(&"Money"), "{type_refs:?}");
    assert!(type_refs.contains(&"Financial"), "{type_refs:?}");

    let adapter = LanguageId::Cpp.adapter();
    assert!(adapter.import_matches_file(
        "src/billing/Invoice.cpp",
        "src/billing/Invoice.hpp",
        "Invoice",
        &["billing/Invoice.hpp"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/billing/Invoice.cpp",
        "src/shared/Money.hpp",
        "Money",
        &["shared/Money.hpp"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/billing/Invoice.cpp",
        "src/other/Invoice.cpp",
        "Invoice",
        &["billing/Invoice.hpp"],
        &[],
    ));
}
