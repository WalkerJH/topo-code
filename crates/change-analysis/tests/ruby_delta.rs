use change_analysis::{compute_delta_from_files, enrich::enrich_delta_excluding};
use change_model::{EdgeChange, EdgeKind, EditOp, Fidelity, StructuralHunk, SymbolRole};
use code_analysis::index::RepoIndex;
use repo_git::{ChangedFile, FileStatus};
use std::collections::HashSet;

#[test]
fn ruby_golden_ops_and_caller_enrichment() {
    let wrapped_before = r#"class ConfigReader
  def read_config(path)
    raw = open_text(path)
    data = parse_text(raw)
    normalize_config(data)
  end
end
"#;
    let wrapped_after = r#"class ConfigReader
  def read_config(path)
    begin
      raw = open_text(path)
      data = parse_text(raw)
      normalize_config(data)
    rescue StandardError => e
      raise e
    end
  end
end
"#;

    let rewritten_before = r#"class Stats
  def summarize(items)
    total = 0
    items.each do |item|
      total += item * 2
    end
    total
  end
end
"#;
    let rewritten_after = r#"class Stats
  def summarize(items)
    return -1 if items.empty?
    base = [items[0], 1].max
    base.to_s.length + items.size
  end
end
"#;

    let cosmetic_before = "class MathUtil\n  def add(a, b)\n    a + b\n  end\nend\n";
    let cosmetic_after =
        "class MathUtil\n  def add( a , b )\n    # keep sum\n    a + b\n  end\nend\n";

    let literal_before = "class Label\n  LABEL = \"before\"\nend\n";
    let literal_after = "class Label\n  LABEL = \"after\"\nend\n";

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            changed("lib/config_reader.rb", wrapped_before, wrapped_after),
            changed("lib/stats.rb", rewritten_before, rewritten_after),
            changed("lib/math_util.rb", cosmetic_before, cosmetic_after),
            changed("lib/label.rb", literal_before, literal_after),
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("ruby"), Some(&Fidelity::Syntax));
    assert!(
        delta.files.is_empty(),
        "expected clean AST parse: {:?}",
        delta.files
    );

    let sym = |name: &str| {
        delta
            .symbols
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("missing symbol {name}"))
    };
    let read = sym("read_config");
    assert!(read.ops.contains(&EditOp::Wrapped), "ops: {:?}", read.ops);
    assert!(
        read.structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "begin")),
        "hunks: {:?}",
        read.structural_hunks
    );
    assert!(
        sym("summarize").ops.contains(&EditOp::BodyRewritten),
        "ops: {:?}",
        sym("summarize").ops
    );
    assert!(
        sym("add").ops.contains(&EditOp::CosmeticOnly),
        "ops: {:?}",
        sym("add").ops
    );
    assert!(
        sym("LABEL").ops.contains(&EditOp::BodyEdited),
        "ops: {:?}",
        sym("LABEL").ops
    );
    assert!(
        sym("LABEL")
            .structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, StructuralHunk::LiteralDiff { .. })),
        "hunks: {:?}",
        sym("LABEL").structural_hunks
    );

    let dir = std::env::temp_dir().join(format!("topo_code_ruby_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib/billing")).unwrap();
    std::fs::create_dir_all(dir.join("lib/app")).unwrap();

    let api_before = r#"class Calculator
  def self.compute(x)
    x + 1
  end
end
"#;
    let api_after = r#"class Calculator
  def self.compute(x, y)
    x + y
  end
end
"#;
    let caller_src = r#"require_relative "../billing/calculator"

class Runner
  def run_caller
    Calculator.compute(10)
  end
end
"#;
    std::fs::write(dir.join("lib/billing/calculator.rb"), api_after).unwrap();
    std::fs::write(dir.join("lib/app/runner.rb"), caller_src).unwrap();

    let excluded: HashSet<String> = ["lib/billing/calculator.rb".to_string()]
        .into_iter()
        .collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [changed("lib/billing/calculator.rb", api_before, api_after)];
    let mut enrich_delta = compute_delta_from_files("main", "wt", &files).unwrap();
    let changed_before = enrich_delta
        .symbols
        .iter()
        .filter(|s| s.role == SymbolRole::Changed)
        .count();
    enrich_delta_excluding(&index, &mut enrich_delta, &excluded);

    assert!(
        enrich_delta
            .symbols
            .iter()
            .any(|s| s.name == "run_caller" && s.role == SymbolRole::Context),
        "expected context caller run_caller: {:?}",
        enrich_delta.symbols
    );
    assert!(
        enrich_delta.edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.change == EdgeChange::UnchangedImpacted
                && e.from.contains("run_caller")
                && e.to.contains("compute")
        }),
        "edges: {:?}",
        enrich_delta.edges
    );
    assert_eq!(
        enrich_delta
            .symbols
            .iter()
            .filter(|s| s.role == SymbolRole::Changed)
            .count(),
        changed_before,
        "enrichment must not alter changed symbol count"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn changed(path: &str, before: &str, after: &str) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        before_path: None,
        status: FileStatus::Modified,
        before_content: Some(before.into()),
        after_content: Some(after.into()),
    }
}
