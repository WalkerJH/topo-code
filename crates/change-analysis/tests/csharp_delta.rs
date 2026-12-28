use change_analysis::compute_delta_from_files;
use change_model::{EditOp, Fidelity, StructuralHunk};
use repo_git::{ChangedFile, FileStatus};

#[test]
fn csharp_wrapped_rewritten_cosmetic_and_literal_deltas() {
    let wrapped_before = r#"class Config {
    public int ReadConfig(string path) {
        int raw = OpenFile(path);
        return NormalizeConfig(raw);
    }
}
"#;
    let wrapped_after = r#"class Config {
    public int ReadConfig(string path) {
        if (path != null) {
            int raw = OpenFile(path);
            return NormalizeConfig(raw);
        }
        return -1;
    }
}
"#;
    let rewritten_before = r#"class Stats {
    public int Summarize(int[] items, int count) {
        int total = 0;
        for (int i = 0; i < count; i++) {
            total += items[i] * 2;
        }
        return total;
    }
}
"#;
    let rewritten_after = r#"class Stats {
    public int Summarize(int[] items, int count) {
        if (count == 0) {
            return -1;
        }
        return items[0] + count;
    }
}
"#;
    let cosmetic_before =
        "class Math {\n    public int Add(int a, int b) {\n        return a + b;\n    }\n}\n";
    let cosmetic_after = "class Math {\n    public int Add( int a , int b )\n    {\n        // sum\n        return a + b;\n    }\n}\n";
    let literal_before = "class Label {\n    public const string LABEL = \"before\";\n}\n";
    let literal_after = "class Label {\n    public const string LABEL = \"after\";\n}\n";

    let delta = compute_delta_from_files(
        "main",
        "wt",
        &[
            changed("src/Config.cs", wrapped_before, wrapped_after),
            changed("src/Stats.cs", rewritten_before, rewritten_after),
            changed("src/Math.cs", cosmetic_before, cosmetic_after),
            changed("src/Label.cs", literal_before, literal_after),
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("csharp"), Some(&Fidelity::Syntax));
    let sym = |name: &str| delta.symbols.iter().find(|s| s.name == name).unwrap();
    assert!(sym("ReadConfig").ops.contains(&EditOp::Wrapped));
    assert!(sym("ReadConfig")
        .structural_hunks
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "if_statement")));
    assert!(sym("Summarize").ops.contains(&EditOp::BodyRewritten));
    assert!(sym("Add").ops.contains(&EditOp::CosmeticOnly));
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
