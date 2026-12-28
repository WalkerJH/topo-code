use change_analysis::{compute_delta_from_files, enrich::enrich_delta_excluding};
use change_model::{EdgeChange, EdgeKind, EditOp, Fidelity, StructuralHunk, SymbolRole};
use code_analysis::index::RepoIndex;
use repo_git::{ChangedFile, FileStatus};
use std::collections::HashSet;

#[test]
fn c_golden_ops_and_caller_enrichment() {
    let wrapped_before = r#"int read_config(const char *path) {
    int raw = open_file(path);
    int data = parse_file(raw);
    return normalize_config(data);
}
"#;
    let wrapped_after = r#"int read_config(const char *path) {
    if (path != 0) {
        int raw = open_file(path);
        int data = parse_file(raw);
        return normalize_config(data);
    }
    return -1;
}
"#;

    let rewritten_before = r#"int summarize(const int *items, int count) {
    int total = 0;
    for (int i = 0; i < count; i++) {
        total += items[i] * 2;
    }
    return total;
}
"#;
    let rewritten_after = r#"int summarize(const int *items, int count) {
    if (count == 0) {
        return -1;
    }
    int base = items[0] > 1 ? items[0] : 1;
    return base + count;
}
"#;

    let cosmetic_before = "int add(int a, int b) {\n    return a + b;\n}\n";
    let cosmetic_after = "int add( int a , int b )\n{\n    // keep sum\n    return a + b;\n}\n";

    let struct_before = "struct Order {\n    int id;\n    int quantity;\n};\n";
    let struct_after = "struct Order {\n    int id;\n    int quantity;\n    int priority;\n};\n";

    let literal_before = "const char *LABEL = \"before\";\n";
    let literal_after = "const char *LABEL = \"after\";\n";

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/config.c".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(wrapped_before.into()),
                after_content: Some(wrapped_after.into()),
            },
            ChangedFile {
                path: "src/stats.c".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(rewritten_before.into()),
                after_content: Some(rewritten_after.into()),
            },
            ChangedFile {
                path: "src/math_util.c".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(cosmetic_before.into()),
                after_content: Some(cosmetic_after.into()),
            },
            ChangedFile {
                path: "src/order.c".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(struct_before.into()),
                after_content: Some(struct_after.into()),
            },
            ChangedFile {
                path: "src/labels.c".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(literal_before.into()),
                after_content: Some(literal_after.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("c"), Some(&Fidelity::Syntax));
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
            .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "if_statement")),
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
        sym("Order").ops.contains(&EditOp::BodyEdited)
            || sym("Order").ops.contains(&EditOp::BodyRewritten),
        "struct body change should produce an edit: {:?}",
        sym("Order").ops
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

    let dir = std::env::temp_dir().join(format!("topo_code_c_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/billing")).unwrap();
    std::fs::create_dir_all(dir.join("src/app")).unwrap();

    let api_before = "#include \"invoice.h\"\n\nint compute_total(int x) {\n    return x + 1;\n}\n";
    let api_after =
        "#include \"invoice.h\"\n\nint compute_total(int x, int y) {\n    return x + y;\n}\n";
    let header = "int compute_total(int x, int y);\n";
    let caller_src = "#include \"billing/invoice.h\"\n\nint run_caller(void) {\n    return compute_total(10, 2);\n}\n";
    std::fs::write(dir.join("src/billing/invoice.c"), api_after).unwrap();
    std::fs::write(dir.join("src/billing/invoice.h"), header).unwrap();
    std::fs::write(dir.join("src/app/main.c"), caller_src).unwrap();

    let excluded: HashSet<String> = ["src/billing/invoice.c".to_string()].into_iter().collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [ChangedFile {
        path: "src/billing/invoice.c".into(),
        before_path: None,
        status: FileStatus::Modified,
        before_content: Some(api_before.into()),
        after_content: Some(api_after.into()),
    }];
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
                && e.to.contains("compute_total")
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
