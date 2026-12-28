use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported kotlin path");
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
fn detects_kotlin_extension_and_ecosystem() {
    let lang = LanguageId::from_path("src/main/kotlin/com/acme/Service.kt");
    assert_eq!(lang, Some(LanguageId::Kotlin));
    assert_eq!(lang.unwrap().key(), "kotlin");
    assert!(lang.unwrap().is_compatible_with(LanguageId::Kotlin));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Java));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Rust));
    assert_eq!(
        LanguageId::from_path("build.gradle.kts"),
        Some(LanguageId::Kotlin)
    );
}

#[test]
fn extracts_kotlin_symbols_visibility_owners_imports_calls_and_type_refs() {
    let src = r#"package com.acme.billing

import java.util.List
import com.acme.shared.*
import com.acme.util.MathUtil.round as roundIt
import com.acme.util.Tags.*

interface Payable {
    val DEFAULT_CENTS: Int get() = 0

    fun totalCents(): Int

    private fun audit() {}
}

annotation class Audited
const val LEVEL = "info"

enum class Currency {
    USD,
    EUR;

    fun code(): String = name()
}

data class Money(val amount: Int, val currency: Currency) {
    init {
        if (amount < 0) {
            throw IllegalArgumentException("negative")
        }
    }
}

internal class Invoice : Payable {
    private val count: Int = 0

    override fun totalCents(): Int {
        val local = count * 10
        fun localFun() = local
        class LocalHelper
        return roundIt(this.applyFee(local))
    }

    protected fun applyFee(value: Int): Int {
        return value + DEFAULT_CENTS
    }

    fun packageHelper(): Int {
        return count
    }

    private fun reset(items: List<Money>) {
        items.stream().map(Money::amount).forEach(System.out::println)
        val anon = object : Runnable {
            override fun run() {}
        }
        anon.run()
    }

    companion object {
        const val MAX_ITEMS = 100
        fun fallback(): Invoice = Invoice()
    }

    class LineItem {
        fun validate() {}
    }
}

object Registry {
    fun register() {}
}

fun String.trimAll(): String {
    val s = trim()
    return s.uppercase()
}

typealias MoneyAlias = Money
"#;

    let parsed = parse("src/main/kotlin/com/acme/billing/Invoice.kt", src);
    assert!(!parsed.has_errors);

    let payable = find(&parsed.symbols, "Payable");
    assert_eq!(payable.kind, NodeKind::Type);
    assert_eq!(payable.subkind.as_deref(), Some("interface"));
    assert_eq!(payable.visibility, Visibility::Public);

    let default_cents = find(&parsed.symbols, "Payable.DEFAULT_CENTS");
    assert_eq!(default_cents.kind, NodeKind::Variable);
    assert_eq!(default_cents.subkind.as_deref(), Some("let"));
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

    let level = find(&parsed.symbols, "LEVEL");
    assert_eq!(level.kind, NodeKind::Variable);
    assert_eq!(level.subkind.as_deref(), Some("const"));
    assert_eq!(level.visibility, Visibility::Public);
    assert_eq!(level.owner_name, None);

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

    let invoice = find(&parsed.symbols, "Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.visibility, Visibility::Internal);

    let max_items = find(&parsed.symbols, "Invoice.MAX_ITEMS");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.visibility, Visibility::Public);

    let fallback = find(&parsed.symbols, "Invoice.fallback");
    assert_eq!(fallback.kind, NodeKind::Method);
    assert_eq!(fallback.owner_name.as_deref(), Some("Invoice"));

    let total = find(&parsed.symbols, "Invoice.totalCents");
    assert_eq!(total.kind, NodeKind::Method);
    assert_eq!(total.visibility, Visibility::Public);

    let apply_fee = find(&parsed.symbols, "Invoice.applyFee");
    assert_eq!(apply_fee.visibility, Visibility::Internal);

    let package_helper = find(&parsed.symbols, "Invoice.packageHelper");
    assert_eq!(package_helper.visibility, Visibility::Public);

    let reset = find(&parsed.symbols, "Invoice.reset");
    assert_eq!(reset.visibility, Visibility::Private);

    let line_item = find(&parsed.symbols, "Invoice.LineItem");
    assert_eq!(line_item.kind, NodeKind::Class);
    assert_eq!(line_item.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(line_item.visibility, Visibility::Public);

    let validate = find(&parsed.symbols, "LineItem.validate");
    assert_eq!(validate.kind, NodeKind::Method);
    assert_eq!(validate.owner_name.as_deref(), Some("LineItem"));

    let registry = find(&parsed.symbols, "Registry");
    assert_eq!(registry.kind, NodeKind::Class);
    let register = find(&parsed.symbols, "Registry.register");
    assert_eq!(register.kind, NodeKind::Method);
    assert_eq!(register.owner_name.as_deref(), Some("Registry"));

    let trim_all = find(&parsed.symbols, "String.trimAll");
    assert_eq!(trim_all.kind, NodeKind::Method);
    assert_eq!(trim_all.owner_name.as_deref(), Some("String"));

    let alias = find(&parsed.symbols, "MoneyAlias");
    assert_eq!(alias.kind, NodeKind::Type);
    assert_eq!(alias.subkind.as_deref(), Some("type_alias"));

    // Instance properties, locals, local declarations, and anonymous object methods
    // should not fragment symbols.
    for excluded in ["count", "local", "localFun", "LocalHelper", "run"] {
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
            "com.acme.util.MathUtil.round",
            "com.acme.util.Tags.*",
        ]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("roundIt", None)), "{calls:?}");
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
fn matches_kotlin_imports_conservatively() {
    let adapter = LanguageId::Kotlin.adapter();

    // Same package requires no import.
    assert!(adapter.import_matches_file(
        "src/main/kotlin/com/acme/billing/Invoice.kt",
        "src/main/kotlin/com/acme/billing/Tax.kt",
        "compute",
        &[],
        &[],
    ));
    // Exact class import.
    assert!(adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/billing/Invoice.kt",
        "Invoice",
        &["com.acme.billing.Invoice"],
        &[],
    ));
    // Package wildcard import.
    assert!(adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/billing/Invoice.kt",
        "Invoice",
        &["com.acme.billing.*"],
        &[],
    ));
    // Top-level function import.
    assert!(adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/util/MathUtil.kt",
        "round",
        &["com.acme.util.round"],
        &[],
    ));
    // Member import through a class or companion.
    assert!(adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/util/MathUtil.kt",
        "round",
        &["com.acme.util.MathUtil.round"],
        &[],
    ));
    // Unrelated import must not match.
    assert!(!adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/billing/Invoice.kt",
        "Invoice",
        &["com.acme.other.Invoice"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/main/kotlin/com/acme/app/Main.kt",
        "src/main/kotlin/com/acme/billing/OtherInvoice.kt",
        "Invoice",
        &["com.acme.billing.Invoice"],
        &[],
    ));
}
