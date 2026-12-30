use change_analysis::{compute_delta, compute_delta_from_files};
use change_model::{
    AggregateSignal, EdgeChange, EdgeKind, EditOp, Fidelity, GroupArchetype, GroupCategory,
    NodeKind, RecommendedView, RelatedKind, StructuralHunk, SymbolRole, SymbolSignal, Visibility,
};
use code_analysis::lang::{LanguageId, ParseOptions, parse_file_with_options};
use repo_git::{ChangedFile, FileStatus};

fn related_id<'a>(node: &'a change_model::SymbolDelta, kind: RelatedKind) -> Option<&'a str> {
    node.related_symbols
        .iter()
        .find(|rel| rel.kind == kind)
        .map(|rel| rel.id.as_str())
}

#[test]
fn detects_ts_try_catch_wrapper_as_structural() {
    let before = r#"export function syncOrders(orders: Order[]) {
  const valid = orders.filter((o) => o.total > 0);
  const payload = valid.map((o) => ({ id: o.id, amount: o.total }));
  const result = sendBatch(payload);
  return result.count;
}
"#;
    let after = r#"export function syncOrders(orders: Order[]) {
  try {
    const valid = orders.filter((o) => o.total > 0);
    const payload = valid.map((o) => ({ id: o.id, amount: o.total }));
    const result = sendBatch(payload);
    return result.count;
  } catch (err) {
    logError(err);
    return 0;
  }
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/orders.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert_eq!(node.name, "syncOrders");
    assert_eq!(node.visibility, Visibility::Public);
    assert!(node.ops.contains(&EditOp::Wrapped), "ops: {:?}", node.ops);
    assert_eq!(node.recommended_view, RecommendedView::Structural);
    assert!(
        node.structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == "try_statement"))
    );
}

#[test]
fn collapses_cosmetic_only_changes_into_cosmetic_group() {
    let before = r#"export function add(a: number, b: number) {
  return a + b;
}
"#;
    let after = r#"export function add(
  a: number,
  b: number,
) {
  // Added a comment and reformatted
  return a + b;
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/math.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert_eq!(node.ops, vec![EditOp::CosmeticOnly]);
    assert_eq!(node.recommended_view, RecommendedView::Collapsed);
    assert_eq!(delta.groups.len(), 1);
    assert_eq!(delta.groups[0].category, GroupCategory::Cosmetic);
}

#[test]
fn falls_back_to_replacement_on_full_rewrite() {
    let before = r#"export function parseInput(raw: string) {
  const parts = raw.split(",");
  const trimmed = parts.map((p) => p.trim());
  const nonEmpty = trimmed.filter((p) => p.length > 0);
  if (nonEmpty.length === 0) {
    return null;
  }
  return nonEmpty.join(":");
}
"#;
    let after = r#"export function parseInput(raw: string) {
  const parsed = JSON.parse(raw);
  if (!parsed || typeof parsed.value !== "string") {
    return null;
  }
  return parsed.value.toUpperCase();
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/parser.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert!(
        node.ops.contains(&EditOp::BodyRewritten),
        "expected BodyRewritten, got {:?}",
        node.ops
    );
    assert_eq!(node.recommended_view, RecommendedView::Replacement);
    assert!(node.preservation_ratio.unwrap() < 0.45);
}

#[test]
fn detects_literal_only_diff_for_regex_and_strings() {
    let before = r#"export function isEmail(v: string) {
  return /^[^@]+@[^@]+$/.test(v);
}
"#;
    let after = r#"export function isEmail(v: string) {
  return /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(v);
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/validate.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert_eq!(node.recommended_view, RecommendedView::Structural);
    assert!(
        node.structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(
                h,
                StructuralHunk::LiteralDiff {
                    node_kind,
                    diff,
                    context_diff: Some(ctx),
                    ..
                } if node_kind == "regex"
                    && !diff.contains('\n')
                    && ctx.contains("@@ -2 +2 @@")
                    && ctx.contains("-  return /^[^@]+@[^@]+$/.test(v);")
                    && ctx.contains("+  return /^[^@\\s]+@[^@\\s]+\\.[^@\\s]+$/.test(v);")
            )),
        "unexpected literal hunks: {:?}",
        node.structural_hunks
    );
}

#[test]
fn detects_cross_file_move_and_rename() {
    let before_a = r#"export function calcTax(amount: number) {
  const rate = 0.08;
  const tax = amount * rate;
  return Math.round(tax * 100) / 100;
}
"#;
    let after_a = "";
    let after_b = r#"export function computeSalesTax(amount: number) {
  const rate = 0.08;
  const tax = amount * rate;
  return Math.round(tax * 100) / 100;
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/old_tax.ts".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(before_a.into()),
                after_content: Some(after_a.into()),
            },
            ChangedFile {
                path: "src/billing/tax.ts".into(),
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content: Some(after_b.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert_eq!(node.name, "computeSalesTax");
    assert!(node.ops.contains(&EditOp::Moved));
    assert!(node.ops.contains(&EditOp::Renamed));
    assert_eq!(
        related_id(node, RelatedKind::BeforeId),
        Some("sym:src/old_tax.ts:calcTax")
    );
}

#[test]
fn handles_rust_impl_methods_traits_and_imports() {
    let before = r#"pub struct Order {
    pub total: u64,
}

impl Order {
    pub fn total_cents(&self) -> u64 {
        self.total * 100
    }
}
"#;
    let after = r#"use crate::billing::Currency;

pub struct Order {
    pub total: u64,
    pub currency: Currency,
}

impl Order {
    pub fn total_cents(&self) -> u64 {
        self.total * 100
    }

    pub fn is_free(&self) -> bool {
        self.total == 0
    }
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/order.rs".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    // Order struct changed + Order.is_free created (total_cents unchanged and skipped)
    assert_eq!(delta.symbols.len(), 2);
    let order_struct = delta.symbols.iter().find(|n| n.name == "Order").unwrap();
    assert_eq!(order_struct.kind, NodeKind::Type);
    assert_eq!(order_struct.subkind.as_deref(), Some("struct"));

    let is_free = delta.symbols.iter().find(|n| n.name == "is_free").unwrap();
    assert_eq!(is_free.kind, NodeKind::Method);
    assert_eq!(is_free.qualified_name, "Order.is_free");
    assert!(is_free.ops.contains(&EditOp::Created));

    // Import edge added + member_of edge for Order.is_free
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Imports
            && e.change == EdgeChange::Added
            && e.to.contains("crate::billing::Currency")
    }));
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::MemberOf && e.from == is_free.id && e.to == order_struct.id
    }));
}

#[test]
fn handles_go_structs_methods_visibility_and_imports() {
    let before = r#"package billing

import "example.com/acme/billing/money"

type Order struct {
	Total int
}

func (o *Order) TotalCents() int {
	return o.Total * 100
}

func helper() {}
"#;
    let after = r#"package billing

import (
	"example.com/acme/billing/money"
	"example.com/acme/billing/tax"
)

type Order struct {
	Total    int
	Currency string
}

func (o *Order) TotalCents() int {
	return o.Total * 100
}

func (o *Order) IsFree() bool {
	return o.Total == 0
}

func Helper() {}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "services/billing/order.go".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    let order = delta.symbols.iter().find(|n| n.name == "Order").unwrap();
    assert_eq!(order.kind, NodeKind::Type);
    assert_eq!(order.subkind.as_deref(), Some("struct"));
    assert_eq!(order.visibility, Visibility::Public);

    let is_free = delta.symbols.iter().find(|n| n.name == "IsFree").unwrap();
    assert_eq!(is_free.kind, NodeKind::Method);
    assert_eq!(is_free.qualified_name, "Order.IsFree");
    assert!(is_free.ops.contains(&EditOp::Created));

    let helper = delta.symbols.iter().find(|n| n.name == "Helper").unwrap();
    assert!(helper.ops.contains(&EditOp::VisibilityChanged));
    assert!(helper.signals.contains(&SymbolSignal::VisibilityWidened));

    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Imports
            && e.change == EdgeChange::Added
            && e.to.contains("example.com/acme/billing/tax")
    }));
    assert!(
        delta
            .edges
            .iter()
            .any(|e| { e.kind == EdgeKind::MemberOf && e.from == is_free.id && e.to == order.id })
    );
}

#[test]
fn detects_go_if_select_and_defer_wrappers_as_structural() {
    let before = r#"package billing

func viaIf(orders []Order) error {
	valid := Filter(orders)
	payload := Map(valid)
	return SendBatch(payload)
}

func viaSelect(ctx Context) error {
	valid := Filter(ctx)
	payload := Map(valid)
	return SendBatch(payload)
}

func viaDefer(ctx Context) {
	valid := Filter(ctx)
	payload := Map(valid)
	SendBatch(payload)
}
"#;
    let after = r#"package billing

func viaIf(orders []Order) error {
	if len(orders) == 0 {
		return nil
	} else {
		valid := Filter(orders)
		payload := Map(valid)
		return SendBatch(payload)
	}
}

func viaSelect(ctx Context) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	default:
		valid := Filter(ctx)
		payload := Map(valid)
		return SendBatch(payload)
	}
}

func viaDefer(ctx Context) {
	defer func() {
		valid := Filter(ctx)
		payload := Map(valid)
		SendBatch(payload)
	}()
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "services/billing/wrappers.go".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    for (name, expected_kind) in [
        ("viaIf", "if_statement"),
        ("viaSelect", "select_statement"),
        ("viaDefer", "defer_statement"),
    ] {
        let node = delta
            .symbols
            .iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert!(
            node.ops.contains(&EditOp::Wrapped),
            "{name} ops: {:?}",
            node.ops
        );
        assert!(
            node.structural_hunks
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|h| matches!(h, StructuralHunk::Wrapper { wrapper_kind, .. } if wrapper_kind == expected_kind)),
            "{name} hunks: {:?}",
            node.structural_hunks
        );
    }
}

#[test]
fn conserves_unsupported_and_unparseable_files_in_files() {
    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "package.json".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some("{\"version\": \"1.0.0\"}\n".into()),
                after_content: Some("{\"version\": \"1.1.0\"}\n".into()),
            },
            ChangedFile {
                path: "src/broken.ts".into(),
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content: Some("export function broken( { {\n".into()),
            },
        ],
    )
    .unwrap();

    // Both unsupported files and parse errors degrade to raw file diffs.
    assert_eq!(delta.files.len(), 2);
    assert!(
        delta
            .files
            .iter()
            .any(|u| u.file == "package.json" && u.reason == "unsupported_language")
    );
    assert!(
        delta
            .files
            .iter()
            .any(|u| u.file == "src/broken.ts" && u.reason == "parse_error")
    );
}

#[test]
fn decode_error_produces_distinct_raw_entry_without_textual_hunks() {
    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/bin.ts".into(),
            before_path: None,
            status: FileStatus::Added,
            before_content: None,
            after_content: None,
        }],
    )
    .unwrap();
    assert!(delta.symbols.is_empty());
    assert_eq!(delta.files.len(), 1);
    assert_eq!(delta.files[0].reason, "decode_error");
    assert!(delta.files[0].unified_diff.is_empty());
}

#[test]
fn enriches_delta_with_unchanged_repo_callers() {
    use std::process::Command;

    let tmp = std::env::temp_dir().join(format!("topo_code_index_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("src")).unwrap();

    // Init temp git repo
    assert!(
        Command::new("git")
            .current_dir(&tmp)
            .args(["init"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&tmp)
            .args(["config", "user.email", "test@topo-code.dev"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&tmp)
            .args(["config", "user.name", "Topo Code Test"])
            .status()
            .unwrap()
            .success()
    );

    std::fs::write(
        tmp.join("src/retry.ts"),
        "export function withRetry(fn: () => void) {\n  return fn();\n}\n",
    )
    .unwrap();
    std::fs::write(
        tmp.join("src/checkout.ts"),
        "import { withRetry } from './retry';\n\nexport function runCheckout() {\n  return withRetry(() => {});\n}\n",
    )
    .unwrap();
    // Unrelated file with same call name but NO import - must NOT be linked
    std::fs::write(
        tmp.join("src/unrelated.ts"),
        "export function other() {\n  return withRetry(() => {});\n}\n",
    )
    .unwrap();

    assert!(
        Command::new("git")
            .current_dir(&tmp)
            .args(["add", "-A"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&tmp)
            .args(["commit", "-m", "init"])
            .status()
            .unwrap()
            .success()
    );

    // Modify src/retry.ts in working tree (leaving src/checkout.ts unchanged!)
    std::fs::write(
        tmp.join("src/retry.ts"),
        "export function withRetry(fn: () => void, attempts = 3) {\n  for (let i = 0; i < attempts; i++) {\n    return fn();\n  }\n}\n",
    )
    .unwrap();

    let delta = compute_delta(&tmp, "HEAD", None).unwrap();

    // Should find unchanged caller `runCheckout` as a Context node, and NOT `other`
    let ctx_caller = delta.symbols.iter().find(|n| n.name == "runCheckout");
    assert!(
        ctx_caller.is_some(),
        "expected unchanged caller runCheckout in delta.symbols"
    );
    assert_eq!(ctx_caller.unwrap().role, change_model::SymbolRole::Context);
    assert!(delta.symbols.iter().all(|n| n.name != "other"));

    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::UnchangedImpacted
            && e.from.contains("runCheckout")
            && e.to.contains("withRetry")
    }));

    assert_eq!(delta.groups[0].stats.impacted_unchanged_callers, 1);
    let target = delta
        .symbols
        .iter()
        .find(|n| n.name == "withRetry" && n.role == change_model::SymbolRole::Changed)
        .expect("changed withRetry node");
    assert!(
        target
            .signals
            .contains(&SymbolSignal::UnchangedCallerImpact { count: 1 }),
        "signals: {:?}",
        target.signals
    );
    assert!(
        delta.groups[0]
            .signals
            .contains(&AggregateSignal::UnchangedCallerImpact { count: 1 })
    );
    assert!(delta.file_summaries.iter().any(|f| {
        f.file == "src/retry.ts"
            && f.signals
                .contains(&AggregateSignal::UnchangedCallerImpact { count: 1 })
    }));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn connects_changed_symbols_along_preserved_call_edge() {
    let before = r#"export function handleRequest(id: string) {
  return loadUser(id);
}

function loadUser(id: string) {
  return { id, role: "guest" };
}
"#;
    let after = r#"export function handleRequest(id: string, strict: boolean) {
  const user = loadUser(id);
  return strict ? user.role : user.id;
}

function loadUser(id: string) {
  return { id, role: "member" };
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/users.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(
        delta.groups.len(),
        1,
        "expected both functions in one group"
    );
    assert_eq!(delta.groups[0].symbol_ids.len(), 2);
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::UnchangedImpacted
            && e.from.contains("handleRequest")
            && e.to.contains("loadUser")
    }));
    let caller = delta
        .symbols
        .iter()
        .find(|n| n.name == "handleRequest")
        .expect("handleRequest node");
    let target = delta
        .symbols
        .iter()
        .find(|n| n.name == "loadUser")
        .expect("loadUser node");
    assert!(caller.cross_refs.iter().any(|r| {
        r.target_id == target.id
            && r.target_name == target.qualified_name
            && r.edge_kind == EdgeKind::Calls
            && r.change == EdgeChange::UnchangedImpacted
    }));
}

#[test]
fn extracts_tsx_jsx_component_composition_as_group_edges() {
    let before = r#"export const App = () => {
  return <div><Child label="a" /></div>;
};

const Child = ({ label }: { label: string }) => {
  return <span>{label}</span>;
};
"#;
    let after = r#"export const App = () => {
  return <main><Child label="b" /></main>;
};

const Child = ({ label }: { label: string }) => {
  return <strong>{label}</strong>;
};
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/App.tsx".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.groups.len(), 1, "expected App and Child in one group");
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls && e.from.contains("App") && e.to.contains("Child")
    }));
}

#[test]
fn ignores_nested_ts_closures_and_tolerates_jsx_ampersand_and_scoped_pkg_imports() {
    let before_app = r#"import { Panel } from "@acme/ui";

export const App = () => {
  const onClick = () => console.log("old");
  return <div onClick={onClick}><Panel /></div>;
};
"#;
    let after_app = r#"import { Panel } from "@acme/ui";

export const App = () => {
  const onClick = () => console.log("new");
  return <main onClick={onClick}><Panel /></main>;
};
"#;
    let after_panel = r#"export const Panel = () => {
  return <span>Mechanical & Cosmetic</span>;
};
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "apps/web/src/App.tsx".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(before_app.into()),
                after_content: Some(after_app.into()),
            },
            ChangedFile {
                path: "packages/acme-ui/src/Panel.tsx".into(),
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content: Some(after_panel.into()),
            },
        ],
    )
    .unwrap();

    // Nested `onClick` closure must NOT be extracted as a sibling symbol
    assert!(delta.symbols.iter().all(|n| n.name != "onClick"));
    // Panel.tsx with bare `&` in JSX must parse cleanly (not fallen back to file diff)
    assert!(delta.files.is_empty(), "files: {:?}", delta.files);
    // `@acme/ui` import must link App -> Panel into one group
    assert_eq!(delta.groups.len(), 1);
    assert_eq!(delta.groups[0].archetype, GroupArchetype::ApiChange);
    assert_eq!(delta.groups[0].scope, "web/App.tsx, acme-ui/Panel.tsx");
}

#[test]
fn routes_localized_body_edits_and_signature_changes_to_text_diff() {
    let before = r#"export function processOrders(orders: Order[]) {
  const active = orders.filter((o) => !o.cancelled && o.total > 0);
  const grouped = groupByCustomer(active);
  const summary = buildSummary(grouped, { includeTax: false });
  const normalized = normalizeTotals(summary);
  auditLog("processed", normalized.length);
  return normalized;
}

export function formatAmount(amount: number) {
  const fixed = amount.toFixed(2);
  return `$${fixed}`;
}
"#;
    let after = r#"export function processOrders(orders: Order[]) {
  const active = orders.filter((o) => !o.cancelled && o.total > 0);
  const grouped = groupByCustomer(active);
  const summary = buildSummary(grouped, { includeTax: true, currency: "USD" });
  const normalized = normalizeTotals(summary);
  auditLog("processed", normalized.length);
  return normalized;
}

export function formatAmount(amount: number, currency = "USD"): string {
  const fixed = amount.toFixed(2);
  return `$${fixed}`;
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/orders.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    let process = delta
        .symbols
        .iter()
        .find(|n| n.name == "processOrders")
        .expect("processOrders node");
    assert!(process.ops.contains(&EditOp::BodyEdited));
    assert_eq!(process.recommended_view, RecommendedView::TextDiff);
    assert!(
        process
            .structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .is_empty()
    );
    let process_diff = process.text_diff.as_deref().unwrap_or("");
    assert!(
        process_diff.contains("-  const summary = buildSummary(grouped, { includeTax: false });")
    );
    assert!(process_diff.contains(
        "+  const summary = buildSummary(grouped, { includeTax: true, currency: \"USD\" });"
    ));

    let format = delta
        .symbols
        .iter()
        .find(|n| n.name == "formatAmount")
        .expect("formatAmount node");
    assert!(format.ops.contains(&EditOp::SignatureChanged));
    assert_eq!(format.recommended_view, RecommendedView::TextDiff);
    assert!(format.structural_hunks.as_deref().unwrap_or(&[]).is_empty());
    let format_diff = format.text_diff.as_deref().unwrap_or("");
    assert!(format_diff.contains("-export function formatAmount(amount: number) {"));
    assert!(
        format_diff.contains(
            "+export function formatAmount(amount: number, currency = \"USD\"): string {"
        )
    );
}

#[test]
fn treats_interface_member_addition_as_body_edit() {
    let before = r#"export interface FlowSection {
  cluster: Group;
  files: string[];
  fileSummary: string;
  sharedFoundations: FlowStep[];
  steps: FlowStep[];
  signals: ChangeSignal[];
}
"#;
    let after = r#"export interface FlowSection {
  cluster: Group;
  files: string[];
  fileSummary: string;
  sharedFoundations: FlowStep[];
  steps: FlowStep[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/flowLayout.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert_eq!(node.name, "FlowSection");
    assert_eq!(node.ops, vec![EditOp::BodyEdited], "ops: {:?}", node.ops);
    assert_eq!(node.recommended_view, RecommendedView::TextDiff);
    assert!(
        node.preservation_ratio.unwrap() >= 0.75,
        "preservation: {:?}",
        node.preservation_ratio
    );
    let diff = node.text_diff.as_deref().unwrap_or("");
    assert!(diff.contains("+  lineDelta: { added: number; removed: number };"));
}

#[test]
fn still_flags_full_interface_member_replacement_as_rewrite() {
    let before = r#"export interface Selection {
  a: string;
  b: number;
}
"#;
    let after = r#"export interface Selection {
  c: boolean;
  d: Date;
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/selection.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    assert_eq!(delta.symbols.len(), 1);
    let node = &delta.symbols[0];
    assert!(
        node.ops.contains(&EditOp::BodyRewritten),
        "ops: {:?}",
        node.ops
    );
    assert_eq!(node.recommended_view, RecommendedView::Replacement);
    assert!(node.preservation_ratio.unwrap() < 0.45);
}

#[test]
fn treats_rust_struct_field_addition_as_body_edit() {
    let before = r#"pub struct Order {
    pub total: u64,
}
"#;
    let after = r#"pub struct Order {
    pub total: u64,
    pub currency: Currency,
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/order.rs".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    let node = delta
        .symbols
        .iter()
        .find(|n| n.name == "Order")
        .expect("Order node");
    assert_eq!(node.ops, vec![EditOp::BodyEdited], "ops: {:?}", node.ops);
    assert_eq!(node.recommended_view, RecommendedView::TextDiff);
    assert!(node.preservation_ratio.unwrap() >= 0.45);
}

#[test]
fn keeps_rust_declarations_that_have_no_body() {
    let source = "pub struct Unit;\npub mod external;\n";
    let parsed = parse_file_with_options(
        "src/lib.rs",
        LanguageId::Rust,
        source,
        ParseOptions::default(),
    )
    .unwrap();

    let unit = parsed
        .symbols
        .iter()
        .find(|s| s.name == "Unit")
        .expect("unit struct");
    assert!(unit.body_span.is_none());

    let external = parsed
        .symbols
        .iter()
        .find(|s| s.name == "external")
        .expect("external module");
    assert!(external.body_span.is_none());
}

#[test]
fn detects_extracted_function_within_same_file_ts() {
    let before = r#"export function processOrders(orders: Order[]) {
  const header = buildHeader(orders);
  const valid = orders.filter((o) => !o.cancelled && o.total > 0);
  const grouped = valid.map((o) => ({ id: o.id, amount: o.total }));
  const subtotal = grouped.reduce((acc, g) => acc + g.amount, 0);
  return { header, subtotal };
}
"#;
    let after = r#"function computeSubtotal(orders: Order[]) {
  const valid = orders.filter((o) => !o.cancelled && o.total > 0);
  const grouped = valid.map((o) => ({ id: o.id, amount: o.total }));
  const subtotal = grouped.reduce((acc, g) => acc + g.amount, 0);
  return subtotal;
}

export function processOrders(orders: Order[]) {
  const header = buildHeader(orders);
  const subtotal = computeSubtotal(orders);
  return { header, subtotal };
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/orders.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    let helper = delta
        .symbols
        .iter()
        .find(|n| n.name == "computeSubtotal")
        .expect("computeSubtotal node");
    assert!(
        helper.ops.contains(&EditOp::Created),
        "ops: {:?}",
        helper.ops
    );
    assert!(
        helper.ops.contains(&EditOp::ExtractedFrom),
        "expected ExtractedFrom in ops: {:?}",
        helper.ops
    );
    assert_eq!(
        related_id(helper, RelatedKind::ExtractedFrom),
        Some("sym:src/orders.ts:processOrders")
    );
    let extracted = helper
        .related_symbols
        .iter()
        .find(|rel| rel.kind == RelatedKind::ExtractedFrom)
        .unwrap();
    assert_eq!(extracted.name, "processOrders");
    assert!(extracted.in_delta);
    assert!(extracted.handle.is_some());

    assert_eq!(delta.groups.len(), 1);
    assert_eq!(delta.groups[0].archetype, GroupArchetype::Restructure);
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::Added
            && e.from == "sym:src/orders.ts:processOrders"
            && e.to == "sym:src/orders.ts:computeSubtotal"
    }));
}

#[test]
fn detects_extracted_function_cross_file_with_renamed_param() {
    let before_checkout = r#"export function checkout(order: Order) {
  const traceId = nextTraceId();
  if (order.items.length === 0) {
    throw new Error("empty cart");
  }
  const invalid = order.items.filter((item) => item.qty <= 0 || item.price < 0);
  if (invalid.length > 0) {
    throw new Error("invalid items");
  }
  return submitOrder(order, traceId);
}
"#;
    let after_checkout = r#"import { validateItems } from "./validate";

export function checkout(order: Order) {
  const traceId = nextTraceId();
  validateItems(order.items);
  return submitOrder(order, traceId);
}
"#;
    let after_validate = r#"export function validateItems(items: OrderItem[]) {
  if (items.length === 0) {
    throw new Error("empty cart");
  }
  const invalid = items.filter((item) => item.qty <= 0 || item.price < 0);
  if (invalid.length > 0) {
    throw new Error("invalid items");
  }
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/checkout.ts".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(before_checkout.into()),
                after_content: Some(after_checkout.into()),
            },
            ChangedFile {
                path: "src/validate.ts".into(),
                before_path: None,
                status: FileStatus::Added,
                before_content: None,
                after_content: Some(after_validate.into()),
            },
        ],
    )
    .unwrap();

    let validate = delta
        .symbols
        .iter()
        .find(|n| n.name == "validateItems")
        .expect("validateItems node");
    assert!(
        validate.ops.contains(&EditOp::ExtractedFrom),
        "expected ExtractedFrom, got {:?}",
        validate.ops
    );
    assert_eq!(
        related_id(validate, RelatedKind::ExtractedFrom),
        Some("sym:src/checkout.ts:checkout")
    );
    assert_eq!(delta.groups.len(), 1);
}

#[test]
fn detects_extracted_rust_method_on_impl() {
    let before = r#"pub struct Order {
    pub items: Vec<Item>,
}

impl Order {
    pub fn checkout(&self) -> u64 {
        let mut total = 0;
        for item in &self.items {
            if item.active && item.qty > 0 {
                total += item.price * item.qty;
            }
        }
        finalize_charge(total)
    }
}
"#;
    let after = r#"pub struct Order {
    pub items: Vec<Item>,
}

impl Order {
    fn subtotal(&self) -> u64 {
        let mut total = 0;
        for item in &self.items {
            if item.active && item.qty > 0 {
                total += item.price * item.qty;
            }
        }
        total
    }

    pub fn checkout(&self) -> u64 {
        let total = self.subtotal();
        finalize_charge(total)
    }
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/order.rs".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    let subtotal = delta
        .symbols
        .iter()
        .find(|n| n.name == "subtotal")
        .expect("Order.subtotal node");
    assert_eq!(subtotal.kind, NodeKind::Method);
    assert!(subtotal.ops.contains(&EditOp::Created));
    assert!(
        subtotal.ops.contains(&EditOp::ExtractedFrom),
        "ops: {:?}",
        subtotal.ops
    );
    assert_eq!(
        related_id(subtotal, RelatedKind::ExtractedFrom),
        Some("sym:src/order.rs:Order.checkout")
    );
    assert_eq!(delta.groups.len(), 1);
    assert_eq!(delta.groups[0].archetype, GroupArchetype::Restructure);
}

#[test]
fn does_not_emit_extracted_from_for_unrelated_or_uncalled_or_trivial_helpers() {
    let before = r#"export function parseInput(raw: string) {
  const parts = raw.split(",");
  const trimmed = parts.map((p) => p.trim());
  const nonEmpty = trimmed.filter((p) => p.length > 0);
  if (nonEmpty.length === 0) {
    return null;
  }
  return nonEmpty.join(":");
}

export function cleanText(input: string) {
  const stripped = input.replace(/\s+/g, " ");
  const lowered = stripped.trim().toLowerCase();
  return lowered.split(" ").filter(Boolean);
}
"#;
    let after = r#"function brandNewJsonParse(raw: string) {
  const parsed = JSON.parse(raw);
  if (!parsed || typeof parsed.value !== "string") {
    return null;
  }
  return parsed.value.toUpperCase();
}

function uncalledDuplicate(input: string) {
  const stripped = input.replace(/\s+/g, " ");
  const lowered = stripped.trim().toLowerCase();
  return lowered.split(" ").filter(Boolean);
}

function isTiny(x: number) {
  return x > 0;
}

export function parseInput(raw: string) {
  if (isTiny(raw.length)) {
    return brandNewJsonParse(raw);
  }
  return null;
}

export function cleanText(input: string) {
  return input.trim();
}
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[ChangedFile {
            path: "src/parser.ts".into(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.into()),
            after_content: Some(after.into()),
        }],
    )
    .unwrap();

    for name in ["brandNewJsonParse", "uncalledDuplicate", "isTiny"] {
        let node = delta
            .symbols
            .iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert!(
            !node.ops.contains(&EditOp::ExtractedFrom),
            "{name} should NOT have ExtractedFrom: ops={:?}, related={:?}",
            node.ops,
            node.related_symbols
        );
    }
}

#[test]
fn javascript_jsx_golden_ops_composition_and_caller_enrichment() {
    let wrapped_before = r#"export function loadUser(id) {
  const row = fetchRow(id);
  const parsed = parseRow(row);
  return formatUser(parsed);
}
"#;
    let wrapped_after = r#"export function loadUser(id) {
  try {
    const row = fetchRow(id);
    const parsed = parseRow(row);
    return formatUser(parsed);
  } catch (err) {
    return null;
  }
}
"#;

    let rewritten_before = r#"export function scoreItems(items) {
  let total = 0;
  for (const item of items) {
    total += item.price * item.qty;
  }
  return total;
}
"#;
    let rewritten_after = r#"export function scoreItems(items) {
  const weights = items.map((x) => x.weight || 1);
  const base = Math.max(...weights, 0);
  if (base === 0) {
    return -1;
  }
  return JSON.stringify({ base, count: items.length }).length;
}
"#;

    let cosmetic_before = "export function add(a, b) {\n  return a + b;\n}\n";
    let cosmetic_after = "export function add( a , b ) {\n  // keep sum\n  return a + b;\n}\n";

    let app_before = r#"import { Panel } from "./Panel.jsx";

export const App = () => {
  return <div><Panel title="old" /></div>;
};
"#;
    let app_after = r#"import { Panel } from "./Panel.jsx";

export const App = () => {
  return <main><Panel title="new" /></main>;
};
"#;
    let panel_before = r#"export const Panel = ({ title }) => {
  return <span>{title}</span>;
};
"#;
    let panel_after = r#"export const Panel = ({ title }) => {
  return <strong>{title}</strong>;
};
"#;

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/wrapped.js".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(wrapped_before.into()),
                after_content: Some(wrapped_after.into()),
            },
            ChangedFile {
                path: "src/rewrite.mjs".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(rewritten_before.into()),
                after_content: Some(rewritten_after.into()),
            },
            ChangedFile {
                path: "src/cosmetic.cjs".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(cosmetic_before.into()),
                after_content: Some(cosmetic_after.into()),
            },
            ChangedFile {
                path: "src/App.jsx".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(app_before.into()),
                after_content: Some(app_after.into()),
            },
            ChangedFile {
                path: "src/Panel.jsx".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(panel_before.into()),
                after_content: Some(panel_after.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("js"), Some(&Fidelity::Syntax));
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
    assert!(
        sym("loadUser").ops.contains(&EditOp::Wrapped),
        "ops: {:?}",
        sym("loadUser").ops
    );
    assert!(
        sym("scoreItems").ops.contains(&EditOp::BodyRewritten),
        "ops: {:?}",
        sym("scoreItems").ops
    );
    assert!(
        sym("add").ops.contains(&EditOp::CosmeticOnly),
        "ops: {:?}",
        sym("add").ops
    );
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls && e.from.contains("App") && e.to.contains("Panel")
    }));
}

#[test]
fn javascript_fallback_caller_enrichment_conserves_diff() {
    use change_analysis::enrich::enrich_delta_excluding;
    use code_analysis::index::RepoIndex;
    use std::collections::HashSet;

    let dir = std::env::temp_dir().join(format!("topo_code_js_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();

    let api_before = "export function compute(x) {\n  return x + 1;\n}\n";
    let api_after = "export function compute(x, y = 0) {\n  return x + y;\n}\n";
    let caller_src = r#"import { compute } from "./api.js";

export function runCaller() {
  return compute(10);
}
"#;
    std::fs::write(dir.join("src/api.js"), api_after).unwrap();
    std::fs::write(dir.join("src/caller.js"), caller_src).unwrap();

    let excluded: HashSet<String> = ["src/api.js".to_string()].into_iter().collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [ChangedFile {
        path: "src/api.js".into(),
        before_path: None,
        status: FileStatus::Modified,
        before_content: Some(api_before.into()),
        after_content: Some(api_after.into()),
    }];
    let mut delta = compute_delta_from_files("main", "wt", &files).unwrap();
    enrich_delta_excluding(&index, &mut delta, &excluded);

    assert!(
        delta
            .symbols
            .iter()
            .any(|s| s.name == "runCaller" && s.role == SymbolRole::Context),
        "expected context caller runCaller: {:?}",
        delta.symbols
    );
    assert!(delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::UnchangedImpacted
            && e.from.contains("runCaller")
            && e.to.contains("compute")
    }));
    let api_node = delta.symbols.iter().find(|s| s.name == "compute").unwrap();
    assert_eq!(api_node.role, SymbolRole::Changed);
    assert_eq!(
        delta
            .symbols
            .iter()
            .filter(|s| s.role == SymbolRole::Changed)
            .count(),
        1,
        "enrichment must not alter changed symbol count"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn python_golden_ops_and_caller_enrichment() {
    use change_analysis::enrich::enrich_delta_excluding;
    use code_analysis::index::RepoIndex;
    use std::collections::HashSet;

    let wrapped_before = r#"def read_config(path):
    raw = open_text(path)
    data = parse_text(raw)
    return normalize_config(data)
"#;
    let wrapped_after = r#"def read_config(path):
    with open_lock(path):
        raw = open_text(path)
        data = parse_text(raw)
        return normalize_config(data)
"#;

    let rewritten_before = r#"def summarize(items):
    total = 0
    for item in items:
        total += item.price * item.qty
    return total
"#;
    let rewritten_after = r#"def summarize(items):
    weights = [x.weight or 1 for x in items]
    base = max(weights, default=0)
    if base == 0:
        return -1
    return len(str(base)) + len(items)
"#;

    let cosmetic_before = "def add(a, b):\n    return a + b\n";
    let cosmetic_after = "def add( a , b ):\n    # keep sum\n    return a + b\n";

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/config.py".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(wrapped_before.into()),
                after_content: Some(wrapped_after.into()),
            },
            ChangedFile {
                path: "src/stats.py".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(rewritten_before.into()),
                after_content: Some(rewritten_after.into()),
            },
            ChangedFile {
                path: "src/math_util.py".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(cosmetic_before.into()),
                after_content: Some(cosmetic_after.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("py"), Some(&Fidelity::Syntax));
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
    assert!(
        sym("read_config").ops.contains(&EditOp::Wrapped),
        "ops: {:?}",
        sym("read_config").ops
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

    let dir = std::env::temp_dir().join(format!("topo_code_py_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/pkg")).unwrap();

    let api_before = "def compute(x):\n    return x + 1\n";
    let api_after = "def compute(x, y=0):\n    return x + y\n";
    let caller_src = "from .api import compute\n\ndef run_caller():\n    return compute(10)\n";
    std::fs::write(dir.join("src/pkg/api.py"), api_after).unwrap();
    std::fs::write(dir.join("src/pkg/caller.py"), caller_src).unwrap();

    let excluded: HashSet<String> = ["src/pkg/api.py".to_string()].into_iter().collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [ChangedFile {
        path: "src/pkg/api.py".into(),
        before_path: None,
        status: FileStatus::Modified,
        before_content: Some(api_before.into()),
        after_content: Some(api_after.into()),
    }];
    let mut enrich_delta = compute_delta_from_files("main", "wt", &files).unwrap();
    enrich_delta_excluding(&index, &mut enrich_delta, &excluded);

    assert!(
        enrich_delta
            .symbols
            .iter()
            .any(|s| s.name == "run_caller" && s.role == SymbolRole::Context),
        "expected context caller run_caller: {:?}",
        enrich_delta.symbols
    );
    assert!(enrich_delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::UnchangedImpacted
            && e.from.contains("run_caller")
            && e.to.contains("compute")
    }));
    assert_eq!(
        enrich_delta
            .symbols
            .iter()
            .filter(|s| s.role == SymbolRole::Changed)
            .count(),
        1,
        "enrichment must not alter changed symbol count"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn java_golden_ops_and_caller_enrichment() {
    use change_analysis::enrich::enrich_delta_excluding;
    use code_analysis::index::RepoIndex;
    use std::collections::HashSet;

    let wrapped_before = r#"class ConfigReader {
    String readConfig(String path) {
        String raw = openText(path);
        String data = parseText(raw);
        return normalizeConfig(data);
    }
}
"#;
    let wrapped_after = r#"class ConfigReader {
    String readConfig(String path) {
        try (var lock = openLock(path)) {
            String raw = openText(path);
            String data = parseText(raw);
            return normalizeConfig(data);
        }
    }
}
"#;

    let rewritten_before = r#"class Stats {
    int summarize(int[] items) {
        int total = 0;
        for (int item : items) {
            total += item * 2;
        }
        return total;
    }
}
"#;
    let rewritten_after = r#"class Stats {
    int summarize(int[] items) {
        if (items == null || items.length == 0) {
            return -1;
        }
        int base = Math.max(items[0], 1);
        return String.valueOf(base).length() + items.length;
    }
}
"#;

    let cosmetic_before =
        "class MathUtil {\n    int add(int a, int b) {\n        return a + b;\n    }\n}\n";
    let cosmetic_after = "class MathUtil {\n    int add( int a , int b ) {\n        // keep sum\n        return a + b;\n    }\n}\n";

    let delta = compute_delta_from_files(
        "main",
        "working-tree",
        &[
            ChangedFile {
                path: "src/main/java/com/acme/ConfigReader.java".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(wrapped_before.into()),
                after_content: Some(wrapped_after.into()),
            },
            ChangedFile {
                path: "src/main/java/com/acme/Stats.java".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(rewritten_before.into()),
                after_content: Some(rewritten_after.into()),
            },
            ChangedFile {
                path: "src/main/java/com/acme/MathUtil.java".into(),
                before_path: None,
                status: FileStatus::Modified,
                before_content: Some(cosmetic_before.into()),
                after_content: Some(cosmetic_after.into()),
            },
        ],
    )
    .unwrap();

    assert_eq!(delta.fidelity.get("java"), Some(&Fidelity::Syntax));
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
    assert!(
        sym("readConfig").ops.contains(&EditOp::Wrapped),
        "ops: {:?}",
        sym("readConfig").ops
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

    let dir = std::env::temp_dir().join(format!("topo_code_java_enrich_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/main/java/com/acme/api")).unwrap();
    std::fs::create_dir_all(dir.join("src/main/java/com/acme/app")).unwrap();

    let api_before = "package com.acme.api;\npublic class Calculator {\n    public static int compute(int x) {\n        return x + 1;\n    }\n}\n";
    let api_after = "package com.acme.api;\npublic class Calculator {\n    public static int compute(int x, int y) {\n        return x + y;\n    }\n}\n";
    let caller_src = "package com.acme.app;\nimport com.acme.api.Calculator;\npublic class Runner {\n    public int runCaller() {\n        return Calculator.compute(10);\n    }\n}\n";
    std::fs::write(
        dir.join("src/main/java/com/acme/api/Calculator.java"),
        api_after,
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main/java/com/acme/app/Runner.java"),
        caller_src,
    )
    .unwrap();

    let excluded: HashSet<String> = ["src/main/java/com/acme/api/Calculator.java".to_string()]
        .into_iter()
        .collect();
    let index = RepoIndex::build(&dir, &excluded).unwrap();
    let files = [ChangedFile {
        path: "src/main/java/com/acme/api/Calculator.java".into(),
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
    assert!(enrich_delta.edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.change == EdgeChange::UnchangedImpacted
            && e.from.contains("runCaller")
            && e.to.contains("compute")
    }));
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
