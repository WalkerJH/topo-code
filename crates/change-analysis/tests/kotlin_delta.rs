use change_analysis::{compute_delta_from_files, enrich::enrich_delta_excluding};
use change_model::{EdgeChange, EdgeKind, EditOp, Fidelity, StructuralHunk, SymbolRole};
use code_analysis::index::RepoIndex;
use repo_git::{ChangedFile, FileStatus};
use std::collections::HashSet;

#[test]
fn kotlin_golden_ops_and_caller_enrichment() {
    let wrapped_before = r#"class ConfigReader {
    fun readConfig(path: String): String {
        val raw = openText(path)
        val data = parseText(raw)
        return normalizeConfig(data)
    }
}
"#;
    let wrapped_after = r#"class ConfigReader {
    fun readConfig(path: String): String {
        try {
            val raw = openText(path)
            val data = parseText(raw)
            return normalizeConfig(data)
        } catch (e: Exception) {
            throw e
        }
    }
}
"#;

    let rewritten_before = r#"class Stats {
    fun summarize(items: IntArray): Int {
        var total = 0
        for (item in items) {
            total += item * 2
        }
        return total
    }
}
"#;
    let rewritten_after = r#"class Stats {
    fun summarize(items: IntArray): Int {
        if (items.isEmpty()) {
            return -1
        }
        val base = maxOf(items[0], 1)
        return base.toString().length + items.size
    }
}
"#;

    let cosmetic_before =
        "class MathUtil {\n    fun add(a: Int, b: Int): Int {\n        return a + b\n    }\n}\n";
    let cosmetic_after = "class MathUtil {\n    fun add( a : Int , b : Int ) : Int {\n        // keep sum\n        return a + b\n    }\n}\n";

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/main/kotlin/com/acme/ConfigReader.kt".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(wrapped_before.into()),
                after_content: Some(wrapped_after.into()),
            },
            ChangedFile {
                path: "src/main/kotlin/com/acme/Stats.kt".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(rewritten_before.into()),
                after_content: Some(rewritten_after.into()),
            },
            ChangedFile {
                path: "src/main/kotlin/com/acme/MathUtil.kt".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(cosmetic_before.into()),
                after_content: Some(cosmetic_after.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("kotlin"), Some(&Fidelity::Syntax));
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
    let read = sym("readConfig");
    assert!(read.ops.contains(&EditOp::Wrapped), "ops: {:?}", read.ops);
    assert!(
        read.structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "try_expression")),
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

    let dir = std::env::temp_dir().join(format!("topo_code_kotlin_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/main/kotlin/com/acme/api")).unwrap();
    std::fs::create_dir_all(dir.join("src/main/kotlin/com/acme/app")).unwrap();

    let api_before = "package com.acme.api\n\nclass Calculator {\n    fun compute(x: Int): Int {\n        return x + 1\n    }\n}\n";
    let api_after = "package com.acme.api\n\nclass Calculator {\n    fun compute(x: Int, y: Int): Int {\n        return x + y\n    }\n}\n";
    let caller_src = "package com.acme.app\n\nimport com.acme.api.Calculator\n\nclass Runner {\n    fun runCaller(): Int {\n        return Calculator().compute(10)\n    }\n}\n";
    std::fs::write(
        dir.join("src/main/kotlin/com/acme/api/Calculator.kt"),
        api_after,
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main/kotlin/com/acme/app/Runner.kt"),
        caller_src,
    )
    .unwrap();

    let excluded: HashSet<String> = ["src/main/kotlin/com/acme/api/Calculator.kt".to_string()]
        .into_iter()
        .collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [ChangedFile {
        path: "src/main/kotlin/com/acme/api/Calculator.kt".into(),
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
            .any(|s| s.name == "runCaller" && s.role == SymbolRole::Context),
        "expected context caller runCaller: {:?}",
        enrich_delta.symbols
    );
    assert!(
        enrich_delta.edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.change == EdgeChange::UnchangedImpacted
                && e.from.contains("runCaller")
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
