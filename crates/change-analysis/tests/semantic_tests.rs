use change_analysis::IncrementalDelta;
use change_model::{EdgeChange, EdgeKind, Fidelity, Resolution};
use code_analysis::boundary::ContentHash;
use code_analysis::index::RepoIndex;
use code_analysis::parsed::ParsedStateCache;
use code_analysis::scip::{
    ScipDocument, ScipOccurrence, ScipRange, ScipSnapshot, ScipStoredDocument,
    ScipSymbolInformation,
};
use repo_git::{ChangedFile, FileStatus};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(1);

const BILLING_TS: &str = r#"export class BillingAccount {
  save() {
    return 1;
  }
}
"#;

const ACCOUNT_BEFORE: &str = r#"import { BillingAccount } from "./billing";

export function run(account: BillingAccount) {
  return account;
}
"#;

const ACCOUNT_AFTER: &str = r#"import { BillingAccount } from "./billing";

export function run(account: BillingAccount) {
  return account.save();
}
"#;

const SAVE_MONIKER: &str = "scip-typescript npm demo 0.1 src/billing.ts/BillingAccount#save().";
const CLASS_MONIKER: &str = "scip-typescript npm demo 0.1 src/billing.ts/BillingAccount#";
const RUN_MONIKER: &str = "scip-typescript npm demo 0.1 src/account.ts/run().";

fn temp_repo(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "topo_code_semantic_test_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

fn hash_str(source: &str) -> [u8; 32] {
    ContentHash::hash_bytes(source.as_bytes()).0
}

fn scip_range(start_line: u32, start_char: u32, end_line: u32, end_char: u32) -> ScipRange {
    ScipRange {
        start_line,
        start_character: start_char,
        end_line,
        end_character: end_char,
    }
}

fn def_occ(range: ScipRange, symbol: &str, enclosing: ScipRange) -> ScipOccurrence {
    ScipOccurrence {
        range,
        symbol: symbol.to_string(),
        symbol_roles: 1,
        syntax_kind: 0,
        enclosing_range: Some(enclosing),
    }
}

fn ref_occ(range: ScipRange, symbol: &str, enclosing: ScipRange, syntax_kind: i32) -> ScipOccurrence {
    ScipOccurrence {
        range,
        symbol: symbol.to_string(),
        symbol_roles: 0,
        syntax_kind,
        enclosing_range: Some(enclosing),
    }
}

fn billing_doc(content_hash: [u8; 32]) -> ScipStoredDocument {
    let document = ScipDocument {
        relative_path: "src/billing.ts".to_string(),
        language: "TypeScript".to_string(),
        occurrences: vec![
            def_occ(scip_range(0, 13, 0, 26), CLASS_MONIKER, scip_range(0, 0, 4, 1)),
            def_occ(scip_range(1, 2, 1, 6), SAVE_MONIKER, scip_range(1, 2, 3, 3)),
        ],
        symbols: vec![
            ScipSymbolInformation {
                symbol: CLASS_MONIKER.to_string(),
                display_name: Some("BillingAccount".to_string()),
                kind: 7,
                ..Default::default()
            },
            ScipSymbolInformation {
                symbol: SAVE_MONIKER.to_string(),
                display_name: Some("save".to_string()),
                kind: 26,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    ScipStoredDocument {
        document,
        content_hash,
    }
}

fn account_doc(content_hash: [u8; 32], with_call: bool) -> ScipStoredDocument {
    let mut occurrences = vec![def_occ(
        scip_range(2, 16, 2, 19),
        RUN_MONIKER,
        scip_range(2, 0, 4, 1),
    )];
    if with_call {
        occurrences.push(ref_occ(
            scip_range(3, 18, 3, 22),
            SAVE_MONIKER,
            scip_range(2, 0, 4, 1),
            15,
        ));
    }
    let document = ScipDocument {
        relative_path: "src/account.ts".to_string(),
        language: "TypeScript".to_string(),
        occurrences,
        symbols: vec![ScipSymbolInformation {
            symbol: RUN_MONIKER.to_string(),
            display_name: Some("run".to_string()),
            kind: 17,
            ..Default::default()
        }],
        ..Default::default()
    };
    ScipStoredDocument {
        document,
        content_hash,
    }
}

fn snapshot(documents: Vec<ScipStoredDocument>) -> ScipSnapshot {
    ScipSnapshot {
        metadata: None,
        sources: Vec::new(),
        documents,
        external_symbols: Vec::new(),
    }
}

struct Scenario {
    delta: change_model::SystemDelta,
}

fn run_scenario(
    label: &str,
    base_with_call: bool,
    head_with_call: bool,
    stale_head: bool,
    include_broken: bool,
) -> Scenario {
    let repo = temp_repo(label);
    std::fs::write(repo.join("src/billing.ts"), BILLING_TS).unwrap();
    std::fs::write(repo.join("src/account.ts"), ACCOUNT_AFTER).unwrap();

    let index = RepoIndex::build(&repo, &HashSet::new()).unwrap();
    let mut hashes: HashMap<String, ContentHash> = HashMap::new();
    hashes.insert(
        "src/billing.ts".to_string(),
        ContentHash::hash_bytes(BILLING_TS.as_bytes()),
    );
    hashes.insert(
        "src/account.ts".to_string(),
        ContentHash::hash_bytes(ACCOUNT_AFTER.as_bytes()),
    );

    let base_snap = snapshot(vec![
        billing_doc(hash_str(BILLING_TS)),
        account_doc(hash_str(ACCOUNT_BEFORE), base_with_call),
    ]);
    let head_hash = if stale_head {
        hash_str("stale old content")
    } else {
        hash_str(ACCOUNT_AFTER)
    };
    let head_snap = snapshot(vec![
        billing_doc(hash_str(BILLING_TS)),
        account_doc(head_hash, head_with_call),
    ]);

    let mut session = IncrementalDelta::new("HEAD", "working-tree", Vec::new());
    let mut parsed_cache = ParsedStateCache::default();
    session.upsert_file(
        ChangedFile {
            path: "src/account.ts".to_string(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(ACCOUNT_BEFORE.to_string()),
            after_content: Some(ACCOUNT_AFTER.to_string()),
        },
        &mut parsed_cache,
    );
    if include_broken {
        session.upsert_file(
            ChangedFile {
                path: "src/broken.ts".to_string(),
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content: Some("export function broken( { {\n".to_string()),
            },
            &mut parsed_cache,
        );
    }
    let (delta, _) = session.compute_delta_with_index_and_semantic(
        &index,
        &hashes,
        Some(&base_snap),
        Some(&head_snap),
    );
    let _ = std::fs::remove_dir_all(&repo);
    Scenario { delta }
}

#[test]
fn scip_resolves_method_dispatch_to_exact_call_edge() {
    let scenario = run_scenario("exact_dispatch", false, true, false, false);
    let delta = scenario.delta;
    let run_id = "sym:src/account.ts:run";
    let save_id = "sym:src/billing.ts:BillingAccount.save";
    assert!(
        delta.nodes.iter().any(|n| n.id == run_id),
        "changed run node missing: {:?}",
        delta.nodes.iter().map(|n| &n.id).collect::<Vec<_>>()
    );
    let matching: Vec<_> = delta
        .edges
        .iter()
        .filter(|e| e.from == run_id && e.to == save_id && e.kind == EdgeKind::Calls)
        .collect();
    assert!(
        !matching.is_empty(),
        "expected resolved call edge, edges: {:?}",
        delta.edges
    );
    assert!(matching.iter().all(|e| e.resolution == Resolution::Exact));
    assert_eq!(
        matching[0].change,
        EdgeChange::Added,
        "expected Added edge, got {:?}",
        matching[0].change
    );
    assert_eq!(
        delta.fidelity.get("ts"),
        Some(&Fidelity::Semantic),
        "fidelity: {:?}",
        delta.fidelity
    );
    // No duplicate approximate/exact pairs for the same relationship.
    let key = |e: &change_model::EdgeDelta| (e.from.clone(), e.to.clone(), e.kind);
    let mut seen = HashMap::new();
    for edge in &delta.edges {
        *seen.entry(key(edge)).or_insert(0) += 1;
    }
    assert!(seen.values().all(|count| *count == 1), "duplicate edges: {:?}", seen);
}

#[test]
fn scip_detects_removed_edge_across_base_and_head_snapshots() {
    let scenario = run_scenario("removed_edge", true, false, false, false);
    let delta = scenario.delta;
    let run_id = "sym:src/account.ts:run";
    let save_id = "sym:src/billing.ts:BillingAccount.save";
    let matching: Vec<_> = delta
        .edges
        .iter()
        .filter(|e| e.from == run_id && e.to == save_id && e.kind == EdgeKind::Calls)
        .collect();
    assert!(!matching.is_empty(), "edges: {:?}", delta.edges);
    assert!(matching.iter().any(|e| e.change == EdgeChange::Removed
        && e.resolution == Resolution::Exact));
}

#[test]
fn stale_scip_document_degrades_to_syntax_fidelity() {
    let scenario = run_scenario("stale", false, true, true, false);
    let delta = scenario.delta;
    assert_eq!(
        delta.fidelity.get("ts"),
        Some(&Fidelity::Syntax),
        "stale snapshot must degrade to syntax fidelity: {:?}",
        delta.fidelity
    );
    assert!(
        delta
            .edges
            .iter()
            .all(|e| e.resolution != Resolution::Exact || e.to != "sym:src/billing.ts:BillingAccount.save"),
        "stale doc must not emit exact compiler edges: {:?}",
        delta.edges
    );
}

#[test]
fn semantic_resolution_preserves_conservation_of_diff() {
    let delta = run_scenario("conservation", false, true, false, true).delta;
    assert!(
        delta
            .unmapped_hunks
            .iter()
            .any(|hunk| hunk.file == "src/broken.ts" && hunk.reason == "parse_error"),
        "parse-error conservation lost after semantic resolution: {:?}",
        delta.unmapped_hunks
    );
    // Semantic exact edge and degraded node are both still present.
    assert!(delta.edges.iter().any(|e| {
        e.to == "sym:src/billing.ts:BillingAccount.save"
            && e.resolution == Resolution::Exact
    }));
    assert!(delta.nodes.iter().any(|n| n.id == "sym:src/account.ts:run"));
}
