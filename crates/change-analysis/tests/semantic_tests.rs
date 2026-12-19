use change_analysis::{
    IncrementalDelta, SemanticResolution, apply_semantic_resolution,
    apply_semantic_resolution_to_edges,
};
use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, Fidelity, Resolution, SystemDelta,
};
use code_analysis::index::RepoIndex;
use code_analysis::parsed::ParsedStateCache;
use repo_git::{ChangedFile, FileStatus};
use std::collections::{BTreeMap, BTreeSet, HashSet};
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

#[test]
fn pre_resolved_semantic_resolution_upgrades_edge_without_duplicates() {
    let repo = temp_repo("exact_dispatch");
    std::fs::write(repo.join("src/billing.ts"), BILLING_TS).unwrap();
    std::fs::write(repo.join("src/account.ts"), ACCOUNT_AFTER).unwrap();
    let index = RepoIndex::build(&repo, &HashSet::new()).unwrap();

    let run_id = "sym:src/account.ts:run";
    let save_id = "sym:src/billing.ts:BillingAccount.save";
    let edge = EdgeDelta {
        from: run_id.to_string(),
        to: save_id.to_string(),
        kind: EdgeKind::Calls,
        change: EdgeChange::Added,
        resolution: Resolution::Exact,
    };
    let mut language_keys = BTreeSet::new();
    language_keys.insert("ts".to_string());
    let resolution = SemanticResolution {
        edges: vec![edge.clone()],
        exact_keys: HashSet::from([(edge.from.clone(), edge.to.clone(), edge.kind)]),
        language_keys,
    };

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
    let (delta, _) = session.compute_delta_with_index_and_semantic(&index, Some(&resolution));
    let matching: Vec<_> = delta
        .edges
        .iter()
        .filter(|e| e.from == run_id && e.to == save_id && e.kind == EdgeKind::Calls)
        .collect();
    assert_eq!(matching.len(), 1, "edges: {:?}", delta.edges);
    assert_eq!(matching[0].resolution, Resolution::Exact);
    assert_eq!(delta.fidelity.get("ts"), Some(&Fidelity::Semantic));
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn semantic_upgrade_preserves_tree_sitter_edge_change_and_kind() {
    let from = "sym:src/a.ts:caller".to_string();
    let to = "sym:src/b.ts:callee".to_string();
    let mut edges = vec![EdgeDelta {
        from: from.clone(),
        to: to.clone(),
        kind: EdgeKind::Calls,
        change: EdgeChange::UnchangedImpacted,
        resolution: Resolution::Approximate,
    }];
    let resolution = SemanticResolution {
        edges: vec![EdgeDelta {
            from: from.clone(),
            to: to.clone(),
            kind: EdgeKind::ReferencesType,
            change: EdgeChange::Added,
            resolution: Resolution::Exact,
        }],
        exact_keys: HashSet::from([(from.clone(), to.clone(), EdgeKind::ReferencesType)]),
        language_keys: BTreeSet::new(),
    };
    let mut nodes = HashSet::from([from.as_str(), to.as_str()]);
    apply_semantic_resolution_to_edges(&resolution, &mut edges, &nodes);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].resolution, Resolution::Exact);
    assert_eq!(edges[0].change, EdgeChange::UnchangedImpacted);
    assert_eq!(edges[0].kind, EdgeKind::Calls);
    nodes.clear();
}

#[test]
fn removed_edges_stay_tree_sitter_approximate() {
    let from = "sym:src/a.ts:caller".to_string();
    let to = "sym:src/b.ts:callee".to_string();
    let mut edges = vec![EdgeDelta {
        from: from.clone(),
        to: to.clone(),
        kind: EdgeKind::Calls,
        change: EdgeChange::Removed,
        resolution: Resolution::Approximate,
    }];
    let resolved_from = "sym:src/a.ts:other".to_string();
    let resolved_to = "sym:src/b.ts:gone".to_string();
    let resolution = SemanticResolution {
        edges: vec![
            EdgeDelta {
                from: from.clone(),
                to: to.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::Added,
                resolution: Resolution::Exact,
            },
            EdgeDelta {
                from: resolved_from.clone(),
                to: resolved_to.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::Removed,
                resolution: Resolution::Exact,
            },
        ],
        exact_keys: HashSet::from([(from.clone(), to.clone(), EdgeKind::Calls)]),
        language_keys: BTreeSet::new(),
    };
    let nodes = HashSet::from([
        from.as_str(),
        to.as_str(),
        resolved_from.as_str(),
        resolved_to.as_str(),
    ]);
    apply_semantic_resolution_to_edges(&resolution, &mut edges, &nodes);
    let removed = edges
        .iter()
        .find(|edge| edge.from == from && edge.to == to && edge.change == EdgeChange::Removed)
        .expect("tree-sitter Removed edge must be preserved");
    assert_eq!(removed.resolution, Resolution::Approximate);
    assert!(
        !edges.iter().any(|edge| {
            edge.from == resolved_from && edge.to == resolved_to
        }),
        "semantic Removed edges must not be synthesized: {:?}",
        edges
    );
}

#[test]
fn semantic_resolution_preserves_conservation_of_diff() {
    let repo = temp_repo("conservation");
    std::fs::write(repo.join("src/billing.ts"), BILLING_TS).unwrap();
    std::fs::write(repo.join("src/account.ts"), ACCOUNT_AFTER).unwrap();
    let index = RepoIndex::build(&repo, &HashSet::new()).unwrap();

    let mut session = IncrementalDelta::new("HEAD", "working-tree", Vec::new());
    let mut parsed_cache = ParsedStateCache::default();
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
    let mut delta = SystemDelta {
        base_ref: "HEAD".to_string(),
        head_ref: "working-tree".to_string(),
        fidelity: BTreeMap::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
        clusters: Vec::new(),
        files: Vec::new(),
        unmapped_hunks: Vec::new(),
        diagnostics: Vec::new(),
    };
    let mut resolution = SemanticResolution::default();
    resolution.language_keys.insert("ts".to_string());
    apply_semantic_resolution(&resolution, &mut delta);
    let (computed, _) = session.compute_delta_with_index(&index);
    assert!(
        computed
            .unmapped_hunks
            .iter()
            .any(|hunk| hunk.file == "src/broken.ts" && hunk.reason == "parse_error")
    );
    let _ = std::fs::remove_dir_all(&repo);
}
