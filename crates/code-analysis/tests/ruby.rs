use code_analysis::lang::{ExtractedSymbol, LanguageId, ParseOptions, parse_file_with_options};
use code_model::{NodeKind, Visibility};

fn parse(path: &str, source: &str) -> code_analysis::lang::ParsedFile {
    let lang = LanguageId::from_path(path).expect("supported ruby path");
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
fn detects_ruby_extension_and_ecosystem() {
    let lang = LanguageId::from_path("lib/acme/invoice.rb");
    assert_eq!(lang, Some(LanguageId::Ruby));
    assert_eq!(lang.unwrap().key(), "ruby");
    assert!(lang.unwrap().is_compatible_with(LanguageId::Ruby));
    assert!(!lang.unwrap().is_compatible_with(LanguageId::Python));
    assert_eq!(
        LanguageId::from_path("Rakefile.rake"),
        Some(LanguageId::Ruby)
    );
}

#[test]
fn extracts_ruby_symbols_visibility_owners_imports_and_calls() {
    let src = r#"module Acme
  class Invoice < Base
    MAX_ITEMS = 100
    attr_reader :total

    def initialize(amount)
      @amount = amount
    end

    def self.build(x)
      new(x)
    end

    def compute_tax(subtotal)
      subtotal * 2
    end

    private

    def secret
      _internal
    end

    protected

    def audit
      helper
    end

    public

    def run
      obj.call(1)
      Foo::Bar.baz
    end

    private def inline_private
      x = 1
      def nested_local
      end
    end
  end
end

module Acme::Billing
  class Payment
    def charge
      compute_tax(1)
    end
  end
end

def top_level(a)
  require "json"
  require_relative "../lib/helper"
  require_relative "local"
  x = 1
  puts a
end

class Foo
  def self.create
    new
  end
end
"#;

    let parsed = parse("lib/acme/invoice.rb", src);
    assert!(!parsed.has_errors, "parse errors in fixture");

    let acme = find(&parsed.symbols, "Acme");
    assert_eq!(acme.kind, NodeKind::Module);
    assert_eq!(acme.visibility, Visibility::Public);

    let invoice = find(&parsed.symbols, "Acme.Invoice");
    assert_eq!(invoice.kind, NodeKind::Class);
    assert_eq!(invoice.owner_name.as_deref(), Some("Acme"));

    let max_items = find(&parsed.symbols, "Invoice.MAX_ITEMS");
    assert_eq!(max_items.kind, NodeKind::Variable);
    assert_eq!(max_items.subkind.as_deref(), Some("const"));
    assert_eq!(max_items.owner_name.as_deref(), Some("Invoice"));

    let initialize = find(&parsed.symbols, "Invoice.initialize");
    assert_eq!(initialize.kind, NodeKind::Method);
    assert_eq!(initialize.visibility, Visibility::Public);

    let build = find(&parsed.symbols, "Invoice.build");
    assert_eq!(build.kind, NodeKind::Method);
    assert_eq!(build.owner_name.as_deref(), Some("Invoice"));

    let compute = find(&parsed.symbols, "Invoice.compute_tax");
    assert_eq!(compute.kind, NodeKind::Method);
    assert_eq!(compute.visibility, Visibility::Public);

    let secret = find(&parsed.symbols, "Invoice.secret");
    assert_eq!(secret.visibility, Visibility::Private);

    let audit = find(&parsed.symbols, "Invoice.audit");
    assert_eq!(audit.visibility, Visibility::Internal);

    let run = find(&parsed.symbols, "Invoice.run");
    assert_eq!(run.visibility, Visibility::Public);

    let inline_private = find(&parsed.symbols, "Invoice.inline_private");
    assert_eq!(inline_private.visibility, Visibility::Private);

    let billing = find(&parsed.symbols, "Acme.Billing");
    assert_eq!(billing.kind, NodeKind::Module);
    let payment = find(&parsed.symbols, "Acme.Billing.Payment");
    assert_eq!(payment.kind, NodeKind::Class);
    let charge = find(&parsed.symbols, "Payment.charge");
    assert_eq!(charge.kind, NodeKind::Method);

    let top_level = find(&parsed.symbols, "top_level");
    assert_eq!(top_level.kind, NodeKind::Function);
    assert_eq!(top_level.owner_name, None);

    let create = find(&parsed.symbols, "Foo.create");
    assert_eq!(create.kind, NodeKind::Method);
    assert_eq!(create.owner_name.as_deref(), Some("Foo"));

    for excluded in [
        "attr_reader",
        "total",
        "x",
        "nested_local",
        "amount",
        "@amount",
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
    assert_eq!(imports, vec!["json", "../lib/helper", "./local"]);

    let calls: Vec<(&str, Option<&str>)> = parsed
        .calls
        .iter()
        .map(|c| (c.callee.as_str(), c.qualifier.as_deref()))
        .collect();
    assert!(calls.contains(&("new", None)), "{calls:?}");
    assert!(calls.contains(&("call", Some("obj"))), "{calls:?}");
    assert!(calls.contains(&("baz", Some("Foo::Bar"))), "{calls:?}");
    assert!(calls.contains(&("compute_tax", None)), "{calls:?}");
    assert!(calls.contains(&("puts", None)), "{calls:?}");
    assert!(calls.contains(&("require", None)), "{calls:?}");
    assert!(calls.contains(&("require_relative", None)), "{calls:?}");

    assert!(parsed.type_refs.is_empty());
}

#[test]
fn matches_ruby_imports_conservatively() {
    let adapter = LanguageId::Ruby.adapter();

    assert!(adapter.import_matches_file(
        "lib/acme/app/runner.rb",
        "lib/acme/billing/invoice.rb",
        "Invoice",
        &["../billing/invoice"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "lib/acme/app/runner.rb",
        "lib/acme/app/helper.rb",
        "Helper",
        &["./helper"],
        &[],
    ));
    assert!(adapter.import_matches_file(
        "lib/acme/app/runner.rb",
        "lib/acme/billing/invoice.rb",
        "Invoice",
        &["billing/invoice"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "lib/acme/app/runner.rb",
        "lib/acme/billing/other_invoice.rb",
        "Invoice",
        &["billing/invoice"],
        &[],
    ));
    assert!(!adapter.import_matches_file(
        "lib/acme/app/runner.rb",
        "lib/acme/billing/invoice.rb",
        "Invoice",
        &[],
        &[],
    ));
}
