use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported c path");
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
fn detects_c_extensions_and_ecosystem() {
    assert_eq!(LanguageId::from_path("src/main.c"), Some(LanguageId::C));
    assert_eq!(
        LanguageId::from_path("include/billing/invoice.h"),
        Some(LanguageId::C)
    );
    let lang = LanguageId::from_path("src/main.c").unwrap();
    assert_eq!(lang.key(), "c");
    assert!(lang.is_compatible_with(LanguageId::C));
    assert!(!lang.is_compatible_with(LanguageId::Rust));
    assert!(!lang.is_compatible_with(LanguageId::Go));
}

#[test]
fn extracts_c_symbols_visibility_imports_calls_and_type_refs() {
    let src = r#"#include "billing/invoice.h"
#include <stdio.h>
#include "config.h"
#include "local.h"

#define MAX_ORDERS 100
#define SQUARE(x) ((x) * (x))

struct Order {
    int id;
    char *customer;
    int (*on_event)(int);
};

typedef struct {
    int cents;
} MoneyAlias;

typedef struct Account {
    int id;
} Account;

typedef int (*callback_t)(int);

enum Currency {
    USD,
    EUR
};

typedef enum {
    LOW,
    HIGH
} Level;

static const int PRIVATE_LIMIT = 8;
const int MAX_RETRIES = 3;
int global_ready = 0;
int first_flag, second_flag = 2, *third_ptr;
static int request_count = 0;
int (*callback)(int) = 0;
char *DEFAULT_NAME = "default";

static int clamp(int value) {
    return value < 0 ? 0 : value;
}

static char *trim_name(char *name) {
    return name;
}

int compute_total(const Order *order, enum Currency currency) {
    int local = 0;
    callback(order->id);
    printf("%d", order->id);
    return clamp(local) + billing_round(order, currency);
}

char *format_order(const Order *order);

void helper(void) {
    MoneyAlias alias = {0};
    Level level = LOW;
    printf("%d", alias.cents + level);
}
"#;

    let parsed = parse("src/billing/invoice.c", src);
    assert!(!parsed.has_errors, "unexpected parse errors");

    let order = find(&parsed.symbols, "Order");
    assert_eq!(order.kind, NodeKind::Type);
    assert_eq!(order.subkind.as_deref(), Some("struct"));
    assert_eq!(order.visibility, Visibility::Public);
    assert!(order.body_span.is_some());

    let account = find(&parsed.symbols, "Account");
    assert_eq!(account.kind, NodeKind::Type);
    assert_eq!(account.subkind.as_deref(), Some("struct"));
    assert!(
        parsed
            .symbols
            .iter()
            .filter(|s| s.qualified_name == "Account")
            .count()
            == 1
    );

    let money_alias = find(&parsed.symbols, "MoneyAlias");
    assert_eq!(money_alias.kind, NodeKind::Type);
    assert_eq!(money_alias.subkind.as_deref(), Some("type_alias"));

    let callback_t = find(&parsed.symbols, "callback_t");
    assert_eq!(callback_t.kind, NodeKind::Type);
    assert_eq!(callback_t.subkind.as_deref(), Some("type_alias"));

    let level = find(&parsed.symbols, "Level");
    assert_eq!(level.kind, NodeKind::Type);
    assert_eq!(level.subkind.as_deref(), Some("type_alias"));

    let currency = find(&parsed.symbols, "Currency");
    assert_eq!(currency.kind, NodeKind::Type);
    assert_eq!(currency.subkind.as_deref(), Some("enum"));

    let max_orders = find(&parsed.symbols, "MAX_ORDERS");
    assert_eq!(max_orders.kind, NodeKind::Macro);
    assert_eq!(max_orders.visibility, Visibility::Public);

    let square = find(&parsed.symbols, "SQUARE");
    assert_eq!(square.kind, NodeKind::Macro);

    let prctl = find(&parsed.symbols, "PRIVATE_LIMIT");
    assert_eq!(prctl.kind, NodeKind::Variable);
    assert_eq!(prctl.subkind.as_deref(), Some("static"));
    assert_eq!(prctl.visibility, Visibility::Private);

    let max_retries = find(&parsed.symbols, "MAX_RETRIES");
    assert_eq!(max_retries.kind, NodeKind::Variable);
    assert_eq!(max_retries.subkind.as_deref(), Some("const"));
    assert_eq!(max_retries.visibility, Visibility::Public);

    let global_ready = find(&parsed.symbols, "global_ready");
    assert_eq!(global_ready.kind, NodeKind::Variable);
    assert_eq!(global_ready.subkind.as_deref(), Some("var"));

    for name in ["first_flag", "second_flag", "third_ptr"] {
        let symbol = find(&parsed.symbols, name);
        assert_eq!(symbol.kind, NodeKind::Variable);
        assert_eq!(symbol.subkind.as_deref(), Some("var"));
    }

    let request_count = find(&parsed.symbols, "request_count");
    assert_eq!(request_count.kind, NodeKind::Variable);
    assert_eq!(request_count.subkind.as_deref(), Some("static"));
    assert_eq!(request_count.visibility, Visibility::Private);

    let callback = find(&parsed.symbols, "callback");
    assert_eq!(callback.kind, NodeKind::Variable);
    assert_eq!(callback.subkind.as_deref(), Some("var"));
    assert!(
        parsed
            .symbols
            .iter()
            .all(|s| !(s.name == "callback" && s.kind == NodeKind::Function))
    );

    let default_name = find(&parsed.symbols, "DEFAULT_NAME");
    assert_eq!(default_name.kind, NodeKind::Variable);
    assert!(default_name.name_span.start_byte <= default_name.name_span.end_byte);
    assert_eq!(
        &src[default_name.name_span.start_byte..default_name.name_span.end_byte],
        "DEFAULT_NAME"
    );

    let clamp = find(&parsed.symbols, "clamp");
    assert_eq!(clamp.kind, NodeKind::Function);
    assert_eq!(clamp.visibility, Visibility::Private);
    assert!(clamp.body_span.is_some());

    let trim_name = find(&parsed.symbols, "trim_name");
    assert_eq!(trim_name.kind, NodeKind::Function);
    assert_eq!(trim_name.visibility, Visibility::Private);
    assert!(trim_name.signature_text.contains("char *trim_name"));

    let compute_total = find(&parsed.symbols, "compute_total");
    assert_eq!(compute_total.kind, NodeKind::Function);
    assert_eq!(compute_total.visibility, Visibility::Public);
    assert!(compute_total.body_span.is_some());

    let format_order = find(&parsed.symbols, "format_order");
    assert_eq!(format_order.kind, NodeKind::Function);
    assert_eq!(format_order.visibility, Visibility::Public);
    assert!(format_order.body_span.is_none());

    let helper = find(&parsed.symbols, "helper");
    assert_eq!(helper.kind, NodeKind::Function);

    // Locals, fields, parameters, and function pointer fields must not become symbols.
    for excluded in [
        "local", "alias", "level", "id", "cents", "customer", "on_event", "value", "name", "order",
        "currency",
    ] {
        assert!(
            parsed.symbols.iter().all(|s| s.name != excluded),
            "unexpected symbol {excluded}: {:?}",
            parsed
                .symbols
                .iter()
                .map(|s| &s.qualified_name)
                .collect::<Vec<_>>()
        );
    }

    let imports: Vec<&str> = parsed.imports.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(
        imports,
        vec!["billing/invoice.h", "stdio.h", "config.h", "local.h",]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("callback", None)), "{calls:?}");
    assert!(calls.contains(&("printf", None)), "{calls:?}");
    assert!(calls.contains(&("clamp", None)), "{calls:?}");
    assert!(calls.contains(&("billing_round", None)), "{calls:?}");

    let type_refs: Vec<&str> = parsed
        .type_refs
        .iter()
        .map(|r| r.type_name.as_str())
        .collect();
    assert!(type_refs.contains(&"Order"), "{type_refs:?}");
    assert!(type_refs.contains(&"Currency"), "{type_refs:?}");
    assert!(type_refs.contains(&"MoneyAlias"), "{type_refs:?}");
    assert!(type_refs.contains(&"Level"), "{type_refs:?}");
    // Struct/enum tag definitions and typedef aliases are declarations, not references.
    assert!(
        parsed.type_refs.iter().all(|r| r.type_name != "Account"
            || r.byte_offset < account.span.start_byte
            || r.byte_offset >= account.span.end_byte),
        "{type_refs:?}"
    );
}

#[test]
fn matches_c_imports_conservatively() {
    let adapter = LanguageId::C.adapter();

    // Same directory header/source pairing.
    assert!(adapter.import_matches_file(
        "src/main.c",
        "src/invoice.c",
        "compute",
        &["invoice.h"],
        &[],
    ));
    // Relative include path.
    assert!(adapter.import_matches_file(
        "src/app/main.c",
        "src/billing/invoice.c",
        "compute",
        &["../billing/invoice.h"],
        &[],
    ));
    // Include-root path suffix.
    assert!(adapter.import_matches_file(
        "src/app/main.c",
        "include/billing/invoice.h",
        "Order",
        &["billing/invoice.h"],
        &[],
    ));
    // Package-root resolution.
    assert!(adapter.import_matches_file(
        "apps/web/src/main.c",
        "apps/web/include/invoice.h",
        "Order",
        &["include/invoice.h"],
        &["apps/web".to_string()],
    ));
    // Unrelated header must not match.
    assert!(!adapter.import_matches_file(
        "src/app/main.c",
        "src/billing/other.c",
        "compute",
        &["billing/invoice.h"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/app/main.c",
        "src/billing/invoice.c",
        "compute",
        &["billing/other.h"],
        &[],
    ));
}
