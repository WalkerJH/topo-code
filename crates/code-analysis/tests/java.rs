use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported java path");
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
fn detects_java_extension_and_ecosystem() {
    let lang = LanguageId::from_path("src/main/java/com/acme/Service.java");
    assert_eq!(lang, Some(LanguageId::Java));
    assert_eq!(lang.unwrap().key(), "java");
    assert!(lang.unwrap().is_compatible_with(LanguageId::Java));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Python));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Rust));
}

#[test]
fn extracts_java_symbols_visibility_owners_imports_calls_and_type_refs() {
    let src = r#"package com.acme.billing;

import java.util.List;
import com.acme.shared.*;
import static com.acme.util.MathUtil.round;
import static com.acme.util.Tags.*;

public interface Payable {
    int DEFAULT_CENTS = 0;

    int totalCents();

    private void audit() {}
}

public @interface Audited {
    String LEVEL = "info";
}

public enum Currency {
    USD,
    EUR;

    public String code() {
        return name();
    }
}

public record Money(int amount, Currency currency) {
    public Money {
        if (amount < 0) {
            throw new IllegalArgumentException("negative");
        }
    }
}

class Invoice implements Payable {
    public static final int MAX_ITEMS = 100;
    private int count;

    public Invoice(int count) {
        this.count = count;
    }

    @Override
    public int totalCents() {
        int local = count * 10;
        class LocalHelper {}
        return round(this.applyFee(local));
    }

    protected int applyFee(int value) {
        return value + DEFAULT_CENTS;
    }

    int packageHelper() {
        return count;
    }

    private void reset(List<Money> items) {
        items.stream().map(Money::amount).forEach(System.out::println);
        Runnable anon = new Runnable() {
            @Override
            public void run() {}
        };
        anon.run();
    }

    static class LineItem {
        public void validate() {}
    }
}
"#;

    let parsed = parse("src/main/java/com/acme/billing/Invoice.java", src);
    assert!(!parsed.has_errors);

    let payable = find(&parsed.symbols, "Payable");
    assert_eq!(payable.kind, NodeKind::Type);
    assert_eq!(payable.subkind.as_deref(), Some("interface"));
    assert_eq!(payable.visibility, Visibility::Public);

    let default_cents = find(&parsed.symbols, "Payable.DEFAULT_CENTS");
    assert_eq!(default_cents.kind, NodeKind::Variable);
    assert_eq!(default_cents.subkind.as_deref(), Some("const"));
    assert_eq!(default_cents.owner_name.as_deref(), Some("Payable"));
    assert_eq!(default_cents.visibility, Visibility::Public);

    let iface_total = find(&parsed.symbols, "Payable.totalCents");
    assert_eq!(iface_total.kind, NodeKind::Method);
    assert_eq!(iface_total.visibility, Visibility::Public);
    assert!(iface_total.body_span.is_none());

    let iface_audit = find(&parsed.symbols, "Payable.audit");
    assert_eq!(iface_audit.kind, NodeKind::Method);
    assert_eq!(iface_audit.visibility, Visibility::Private);

    let audited = find(&parsed.symbols, "Audited");
    assert_eq!(audited.kind, NodeKind::Type);
    assert_eq!(audited.subkind.as_deref(), Some("interface"));

    let level = find(&parsed.symbols, "Audited.LEVEL");
    assert_eq!(level.kind, NodeKind::Variable);
    assert_eq!(level.subkind.as_deref(), Some("const"));
    assert_eq!(level.visibility, Visibility::Public);

    let currency = find(&parsed.symbols, "Currency");
    assert_eq!(currency.kind, NodeKind::Type);
    assert_eq!(currency.subkind.as_deref(), Some("enum"));

    let code = find(&parsed.symbols, "Currency.code");
    assert_eq!(code.kind, NodeKind::Method);
    assert_eq!(code.owner_name.as_deref(), Some("Currency"));
    assert_eq!(code.visibility, Visibility::Public);

    let money = find(&parsed.symbols, "Money");
    assert_eq!(money.kind, NodeKind::Class);
    assert_eq!(money.visibility, Visibility::Public);

    let money_ctor = find(&parsed.symbols, "Money.Money");
    assert_eq!(money_ctor.kind, NodeKind::Method);
    assert_eq!(money_ctor.owner_name.as_deref(), Some("Money"));
    assert_eq!(money_ctor.visibility, Visibility::Public);

    let invoice = find(&parsed.symbols, "Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.visibility, Visibility::Internal);

    let max_items = find(&parsed.symbols, "Invoice.MAX_ITEMS");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.visibility, Visibility::Public);

    let ctor = find(&parsed.symbols, "Invoice.Invoice");
    assert_eq!(ctor.kind, NodeKind::Method);
    assert_eq!(ctor.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(ctor.visibility, Visibility::Public);
    assert!(ctor.body_span.is_some());

    let total = find(&parsed.symbols, "Invoice.totalCents");
    assert_eq!(total.kind, NodeKind::Method);
    assert_eq!(total.visibility, Visibility::Public);

    let apply_fee = find(&parsed.symbols, "Invoice.applyFee");
    assert_eq!(apply_fee.visibility, Visibility::Internal);

    let pkg_helper = find(&parsed.symbols, "Invoice.packageHelper");
    assert_eq!(pkg_helper.visibility, Visibility::Internal);

    let reset = find(&parsed.symbols, "Invoice.reset");
    assert_eq!(reset.visibility, Visibility::Private);

    let line_item = find(&parsed.symbols, "Invoice.LineItem");
    assert_eq!(line_item.kind, NodeKind::Class);
    assert_eq!(line_item.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(line_item.visibility, Visibility::Internal);

    let validate = find(&parsed.symbols, "LineItem.validate");
    assert_eq!(validate.kind, NodeKind::Method);
    assert_eq!(validate.owner_name.as_deref(), Some("LineItem"));

    // Instance fields, locals, local classes, and anonymous class methods should not fragment symbols.
    for excluded in ["count", "local", "LocalHelper", "run"] {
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
        vec![
            "java.util.List",
            "com.acme.shared.*",
            "static com.acme.util.MathUtil.round",
            "static com.acme.util.Tags.*",
        ]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("round", None)), "{calls:?}");
    assert!(calls.contains(&("applyFee", Some("this"))), "{calls:?}");
    assert!(calls.contains(&("name", None)), "{calls:?}");
    assert!(calls.contains(&("amount", Some("Money"))), "{calls:?}");
    assert!(
        calls.contains(&("println", Some("System.out"))),
        "{calls:?}"
    );
    assert!(calls.contains(&("run", Some("anon"))), "{calls:?}");

    let type_refs: Vec<&str> = parsed
        .type_refs
        .iter()
        .map(|r| r.type_name.as_str())
        .collect();
    assert!(type_refs.contains(&"Payable"), "{type_refs:?}");
    assert!(type_refs.contains(&"Currency"), "{type_refs:?}");
    assert!(type_refs.contains(&"List"), "{type_refs:?}");
    assert!(type_refs.contains(&"Money"), "{type_refs:?}");
}

#[test]
fn matches_java_imports_conservatively() {
    let adapter = LanguageId::Java.adapter();

    // Same package requires no import.
    assert!(adapter.import_matches_file(
        "src/main/java/com/acme/billing/Invoice.java",
        "src/main/java/com/acme/billing/Tax.java",
        "compute",
        &[],
        &[],
    ));
    // Exact class import.
    assert!(adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/billing/Invoice.java",
        "Invoice",
        &["com.acme.billing.Invoice"],
        &[],
    ));
    // Package wildcard import.
    assert!(adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/billing/Invoice.java",
        "Invoice",
        &["com.acme.billing.*"],
        &[],
    ));
    // Static member import.
    assert!(adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/util/MathUtil.java",
        "round",
        &["static com.acme.util.MathUtil.round"],
        &[],
    ));
    // Static wildcard import.
    assert!(adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/util/MathUtil.java",
        "round",
        &["static com.acme.util.MathUtil.*"],
        &[],
    ));
    // Unrelated import must not match.
    assert!(!adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/billing/Invoice.java",
        "Invoice",
        &["com.acme.other.Invoice"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/main/java/com/acme/app/Main.java",
        "src/main/java/com/acme/billing/OtherInvoice.java",
        "Invoice",
        &["com.acme.billing.Invoice"],
        &[],
    ));
}
