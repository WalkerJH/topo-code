use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported csharp path");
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
fn detects_csharp_extension() {
    let lang = LanguageId::from_path("src/Billing/Invoice.cs");
    assert_eq!(lang, Some(LanguageId::CSharp));
    assert_eq!(lang.unwrap().key(), "csharp");
    assert!(lang.unwrap().is_compatible_with(LanguageId::CSharp));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Cpp));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::C));
}

#[test]
fn extracts_csharp_symbols_visibility_owners_imports_calls_and_type_refs() {
    let src = r#"using System.Collections.Generic;
using Acme.Shared;
using static Acme.Util.MathUtil;
using Billing = Acme.Billing;

namespace Acme.Billing
{
    public interface Payable
    {
        int DEFAULT_CENTS => 0;

        int TotalCents();

        private void Audit() {}
    }

    internal enum Currency
    {
        USD,
        EUR
    }

    public record Money(int Amount, Currency Currency)
    {
        public int Cents() => Amount * 100;
    }

    public class Invoice : Payable
    {
        private const int MaxItems = 100;
        private static readonly decimal TaxRate = 0.2m;
        private int count;

        public int Count { get; set; }

        public static string Version => "1";

        public Invoice(int count)
        {
            this.count = count;
        }

        public int TotalCents()
        {
            int local = count * 10;
            int LocalFun() => local;
            return Round(ApplyFee(local));
        }

        protected virtual int ApplyFee(int value) => value + DEFAULT_CENTS;

        int PackageHelper() => count;

        private void Reset(List<Money> items)
        {
            items.ForEach(x => x.Cents());
            var helper = new Acme.Shared.Money(1, Currency.USD);
            helper.Cents();
            Console.WriteLine(helper.Cents());
        }

        public static class LineItem
        {
            public void Validate() {}
        }
    }
}
"#;
    let parsed = parse("src/Acme/Billing/Invoice.cs", src);
    assert!(!parsed.has_errors, "parse errors");

    let payable = find(&parsed.symbols, "Payable");
    assert_eq!(payable.kind, NodeKind::Type);
    assert_eq!(payable.subkind.as_deref(), Some("interface"));
    assert_eq!(payable.visibility, Visibility::Public);

    let default_cents = find(&parsed.symbols, "Payable.DEFAULT_CENTS");
    assert_eq!(default_cents.kind, NodeKind::Variable);
    assert_eq!(default_cents.subkind.as_deref(), Some("var"));
    assert_eq!(default_cents.owner_name.as_deref(), Some("Payable"));
    assert_eq!(default_cents.visibility, Visibility::Public);

    let iface_total = find(&parsed.symbols, "Payable.TotalCents");
    assert_eq!(iface_total.kind, NodeKind::Method);
    assert_eq!(iface_total.visibility, Visibility::Public);
    assert!(iface_total.body_span.is_none());

    let iface_audit = find(&parsed.symbols, "Payable.Audit");
    assert_eq!(iface_audit.visibility, Visibility::Private);

    let currency = find(&parsed.symbols, "Currency");
    assert_eq!(currency.kind, NodeKind::Type);
    assert_eq!(currency.subkind.as_deref(), Some("enum"));
    assert_eq!(currency.visibility, Visibility::Internal);

    let money = find(&parsed.symbols, "Money");
    assert_eq!(money.kind, NodeKind::Class);
    assert_eq!(money.visibility, Visibility::Public);

    let cents = find(&parsed.symbols, "Money.Cents");
    assert_eq!(cents.kind, NodeKind::Method);
    assert_eq!(cents.owner_name.as_deref(), Some("Money"));

    let invoice = find(&parsed.symbols, "Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.visibility, Visibility::Public);

    let max_items = find(&parsed.symbols, "Invoice.MaxItems");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.visibility, Visibility::Private);

    let tax_rate = find(&parsed.symbols, "Invoice.TaxRate");
    assert_eq!(tax_rate.kind, NodeKind::Variable);
    assert_eq!(tax_rate.subkind.as_deref(), Some("static"));
    assert_eq!(tax_rate.visibility, Visibility::Private);

    let ctor = find(&parsed.symbols, "Invoice.Invoice");
    assert_eq!(ctor.kind, NodeKind::Method);
    assert_eq!(ctor.visibility, Visibility::Public);

    let total = find(&parsed.symbols, "Invoice.TotalCents");
    assert_eq!(total.visibility, Visibility::Public);

    let apply_fee = find(&parsed.symbols, "Invoice.ApplyFee");
    assert_eq!(apply_fee.visibility, Visibility::Internal);

    let package_helper = find(&parsed.symbols, "Invoice.PackageHelper");
    assert_eq!(package_helper.visibility, Visibility::Private);

    let reset = find(&parsed.symbols, "Invoice.Reset");
    assert_eq!(reset.visibility, Visibility::Private);
    assert!(reset.body_span.is_some());

    let line_item = find(&parsed.symbols, "Invoice.LineItem");
    assert_eq!(line_item.kind, NodeKind::Class);
    assert_eq!(line_item.owner_name.as_deref(), Some("Invoice"));
    assert_eq!(line_item.visibility, Visibility::Public);

    let validate = find(&parsed.symbols, "LineItem.Validate");
    assert_eq!(validate.kind, NodeKind::Method);
    assert_eq!(validate.owner_name.as_deref(), Some("LineItem"));

    for excluded in ["count", "local", "LocalFun", "helper", "AuditX"] {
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
            "System.Collections.Generic",
            "Acme.Shared",
            "Acme.Util.MathUtil",
            "Acme.Billing",
        ]
    );

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("Round", None)), "{calls:?}");
    assert!(calls.contains(&("ApplyFee", None)), "{calls:?}");
    assert!(calls.contains(&("Cents", Some("x"))), "{calls:?}");
    assert!(calls.contains(&("Cents", Some("helper"))), "{calls:?}");
    assert!(calls.contains(&("WriteLine", Some("Console"))), "{calls:?}");

    let type_refs: Vec<&str> = parsed
        .type_refs
        .iter()
        .map(|r| r.type_name.as_str())
        .collect();
    assert!(type_refs.contains(&"Payable"), "{type_refs:?}");
    assert!(type_refs.contains(&"Currency"), "{type_refs:?}");
    assert!(type_refs.contains(&"List"), "{type_refs:?}");
    assert!(type_refs.contains(&"Money"), "{type_refs:?}");

    let adapter = LanguageId::CSharp.adapter();
    assert!(adapter.import_matches_file(
        "src/Acme/Billing/Invoice.cs",
        "src/Acme/Billing/Tax.cs",
        "Compute",
        &[],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/Acme/App/Main.cs",
        "src/Acme/Billing/Invoice.cs",
        "Invoice",
        &["Acme.Billing"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/Acme/App/Main.cs",
        "src/Acme/Billing/Invoice.cs",
        "Invoice",
        &["Acme.Billing.Invoice"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "src/Acme/App/Main.cs",
        "src/Acme/Shared/Money.cs",
        "Money",
        &["Acme.Shared"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "src/Acme/App/Main.cs",
        "src/Acme/Billing/Invoice.cs",
        "Invoice",
        &["Acme.Other"],
        &[],
    ));
}
