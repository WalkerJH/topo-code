use change_analysis::compute_delta_from_files;
use change_model::{EditOp, Fidelity, StructuralHunk};
use repo_git::{ChangedFile, FileStatus};

#[test]
fn cpp_wrapped_rewritten_cosmetic_and_literal_deltas() {
    let wrapped_before = r#"int readConfig(const char *path) {
    int raw = openFile(path);
    return normalizeConfig(raw);
}
"#;
    let wrapped_after = r#"int readConfig(const char *path) {
    if (path != 0) {
        int raw = openFile(path);
        return normalizeConfig(raw);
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
    return items[0] + count;
}
"#;
    let cosmetic_before = "int add(int a, int b) {\n    return a + b;\n}\n";
    let cosmetic_after = "int add( int a , int b )\n{\n    // sum\n    return a + b;\n}\n";
    let literal_before = "const char *LABEL = \"before\";\n";
    let literal_after = "const char *LABEL = \"after\";\n";

    let delta = compute_delta_from_files(
        "main",
        "wt",
        &[
            changed("src/config.cpp", wrapped_before, wrapped_after),
            changed("src/stats.cpp", rewritten_before, rewritten_after),
            changed("src/math.cpp", cosmetic_before, cosmetic_after),
            changed("src/label.cpp", literal_before, literal_after),
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("cpp"), Some(&Fidelity::Syntax));
    let sym = |name: &str| delta.symbols.iter().find(|s| s.name == name).unwrap();
    assert!(sym("readConfig").ops.contains(&EditOp::Wrapped));
    assert!(sym("readConfig")
        .structural_hunks
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "if_statement")));
    assert!(sym("summarize").ops.contains(&EditOp::BodyRewritten));
    assert!(sym("add").ops.contains(&EditOp::CosmeticOnly));
    assert!(sym("LABEL").ops.contains(&EditOp::BodyEdited));
    assert!(
        sym("LABEL")
            .structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, StructuralHunk::LiteralDiff { .. }))
    );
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
