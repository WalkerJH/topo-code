use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use topos_agent::OutputStore;
use topos_agent::checkpoint::{create_checkpoint, revert_checkpoint};
use topos_agent::hooks::{format_boundary_warning_block, run_post_edit_hook};
use topos_agent::store::{AuthStore, UpsertProfileInput};
use topos_agent::tools::{execute_tool, execute_tool_with_store};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

fn init_temp_repo(prefix: &str) -> PathBuf {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "topos_agent_{prefix}_{}_{id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();

    assert!(
        Command::new("git")
            .current_dir(&dir)
            .args(["init"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&dir)
            .args(["config", "user.email", "test@topos.dev"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&dir)
            .args(["config", "user.name", "Topos Test"])
            .status()
            .unwrap()
            .success()
    );
    dir
}

fn commit_all(dir: &PathBuf, msg: &str) {
    assert!(
        Command::new("git")
            .current_dir(dir)
            .args(["add", "-A"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(dir)
            .args(["commit", "-m", msg])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn post_edit_hook_emits_boundary_warning_only_when_unchanged_callers_exist() {
    let dir = init_temp_repo("hook");
    std::fs::write(
        dir.join("src/api.ts"),
        "export function greet(name: string): string {\n  return `hi ${name}`;\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/caller.ts"),
        "import { greet } from './api';\nexport function run() {\n  return greet('world');\n}\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    // 1. Change public signature of `greet` while `caller.ts` is unchanged -> boundary warning!
    std::fs::write(
        dir.join("src/api.ts"),
        "export function greet(name: string, excited: boolean): string {\n  return excited ? `HI ${name}!` : `hi ${name}`;\n}\n",
    )
    .unwrap();

    let cache = Mutex::new(topos_core::RepoIndexCache::new());
    let hook = run_post_edit_hook(&dir, &cache).unwrap();
    assert!(
        !hook.boundary_warnings.is_empty(),
        "expected boundary warning when public greet() signature changed with unchanged caller"
    );
    let block = format_boundary_warning_block(&hook.boundary_warnings).unwrap();
    assert!(block.contains("find_references"));
    assert!(block.contains("greet"));
    assert!(!block.contains("to verify"));

    // 2. Revert `api.ts` to body-only change (signature unchanged) -> no boundary warning!
    std::fs::write(
        dir.join("src/api.ts"),
        "export function greet(name: string): string {\n  return `hello ${name}`;\n}\n",
    )
    .unwrap();
    let hook2 = run_post_edit_hook(&dir, &cache).unwrap();
    assert!(
        hook2.boundary_warnings.is_empty(),
        "expected no boundary warning for body-only edit, got: {:?}",
        hook2.boundary_warnings
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_and_revert_restores_tracked_and_cleans_untracked() {
    let dir = init_temp_repo("cp");
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();
    commit_all(&dir, "init");

    // Dirty tracked file before checkpoint
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> i32 { 2 }\n").unwrap();
    let cp = create_checkpoint(&dir).unwrap();

    // Agent modifies tracked file and writes a new untracked file
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> i32 { 99 }\n").unwrap();
    std::fs::write(dir.join("src/new_file.rs"), "pub fn b() {}\n").unwrap();

    revert_checkpoint(&dir, &cp).unwrap();

    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn a() -> i32 { 2 }\n"
    );
    assert!(!dir.join("src/new_file.rs").exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tools_read_edit_write_grep_glob_and_topos_work() {
    let dir = init_temp_repo("tools");
    std::fs::write(
        dir.join("src/math.ts"),
        "export function add(a: number, b: number): number {\n  return a + b;\n}\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    let read_res = execute_tool(&dir, &cache, "read", r#"{"path":"src/math.ts"}"#).await;
    assert!(!read_res.is_error);
    assert!(read_res.output.contains("1: export function add"));

    let edit_res = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","old_string":"return a + b;","new_string":"return a + b + 0;"}"#,
    )
    .await;
    assert!(!edit_res.is_error);
    assert!(edit_res.may_have_mutated);

    let grep_res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"a \\+ b \\+ 0"}"#).await;
    assert!(!grep_res.is_error);
    assert!(grep_res.output.contains("src/math.ts:2:"));

    let glob_res = execute_tool(&dir, &cache, "glob", r#"{"pattern":"**/*.ts"}"#).await;
    assert!(!glob_res.is_error);
    assert!(glob_res.output.contains("src/math.ts"));

    let outline_res = execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;
    assert!(!outline_res.is_error);
    assert!(outline_res.output.contains("add"));

    let trav_res = execute_tool(&dir, &cache, "read", r#"{"path":"../etc/passwd"}"#).await;
    assert!(trav_res.is_error);
    assert!(trav_res.output.contains("escapes repository root"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unified_read_symbol_truncated_outline_and_grep_symbol_mode_work() {
    let dir = init_temp_repo("unified");
    std::fs::write(
        dir.join("src/math.ts"),
        "/// Adds two numbers.\nexport function add(a: number, b: number): number {\n  return a + b;\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/app.ts"),
        "import { add } from './math';\nexport function total() {\n  return add(1, 2);\n}\n",
    )
    .unwrap();

    // Large file (>400 lines) with a symbol near the bottom to test truncated outline
    let mut big = String::new();
    for i in 1..=410 {
        big.push_str(&format!("// padding line {i}\n"));
    }
    big.push_str("export function tailHelper() { return 42; }\n");
    std::fs::write(dir.join("src/big.ts"), big).unwrap();

    // Noisy file with 55 matches for `noisyTag`
    let mut noisy = String::new();
    for i in 1..=55 {
        noisy.push_str(&format!("const x{i} = 'noisyTag';\n"));
    }
    std::fs::write(dir.join("src/noisy.ts"), noisy).unwrap();

    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // 1. `read` with `symbol` includes doc comment, line numbers, and Topos caller/callee footer
    let sym_read = execute_tool(&dir, &cache, "read", r#"{"symbol":"add"}"#).await;
    assert!(!sym_read.is_error, "{}", sym_read.output);
    assert!(sym_read.output.contains("1: /// Adds two numbers."));
    assert!(sym_read.output.contains("2: export function add"));
    assert!(sym_read.output.contains("// Topos: Callers (1):"));
    assert!(sym_read.output.contains("total"));

    // 2. Truncated `read` without `offset` appends `File symbols` outline
    let big_read = execute_tool(&dir, &cache, "read", r#"{"path":"src/big.ts"}"#).await;
    assert!(!big_read.is_error, "{}", big_read.output);
    assert!(big_read.output.contains("File symbols"));
    assert!(big_read.output.contains("tailHelper (L411-411)"));

    // 3. `find_references` returns import-scoped callers
    let sym_refs = execute_tool(&dir, &cache, "find_references", r#"{"symbol":"add"}"#).await;
    assert!(!sym_refs.is_error, "{}", sym_refs.output);
    assert!(sym_refs.output.contains("Callers / Referencers (1)"));
    assert!(sym_refs.output.contains("total"));

    // 4. Noisy `grep` (>=50 hits) appends `find_references` tip
    let noisy_grep = execute_tool(&dir, &cache, "grep", r#"{"pattern":"noisyTag"}"#).await;
    assert!(!noisy_grep.is_error, "{}", noisy_grep.output);
    assert!(noisy_grep.output.contains("find_references"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auth_store_persists_profiles_masks_keys_and_switches_active() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::temp_dir().join(format!("topos_auth_{}_{id}", std::process::id()));
    let db_path = db_dir.join("topos.db");
    let _ = std::fs::remove_dir_all(&db_dir);

    let store = AuthStore::open(&db_path).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Create first profile -> auto-activates
    let p1 = store
        .upsert_profile(UpsertProfileInput {
            id: None,
            name: "Personal".to_string(),
            provider: Some("openrouter".to_string()),
            api_key: Some("sk-or-v1-secret-personal-9876".to_string()),
            clear_api_key: None,
            base_url: None,
            default_model: Some("anthropic/claude-sonnet-4.5".to_string()),
            activate: None,
        })
        .unwrap();
    assert!(p1.is_active);
    assert!(p1.has_api_key);
    assert_eq!(p1.api_key_preview.as_deref(), Some("sk-or-...9876"));

    // Create second profile and activate it
    let p2 = store
        .upsert_profile(UpsertProfileInput {
            id: None,
            name: "Work".to_string(),
            provider: None,
            api_key: Some("sk-or-v1-secret-work-4321".to_string()),
            clear_api_key: None,
            base_url: Some("https://proxy.work.example/v1/".to_string()),
            default_model: None,
            activate: Some(true),
        })
        .unwrap();
    assert!(p2.is_active);
    assert_eq!(
        p2.base_url.as_deref(),
        Some("https://proxy.work.example/v1")
    );

    // Update Work name without passing api_key -> preserves existing key
    let p2_updated = store
        .upsert_profile(UpsertProfileInput {
            id: Some(p2.id.clone()),
            name: "Work Proxy".to_string(),
            provider: None,
            api_key: None,
            clear_api_key: None,
            base_url: Some("https://proxy.work.example/v1".to_string()),
            default_model: None,
            activate: None,
        })
        .unwrap();
    assert!(p2_updated.has_api_key);
    assert_eq!(
        p2_updated.api_key_preview.as_deref(),
        Some("sk-or-...4321")
    );

    // Resolve auth picks active Work profile
    let resolved = store.resolve_auth(None, None, None).unwrap();
    assert_eq!(resolved.api_key, "sk-or-v1-secret-work-4321");
    assert_eq!(resolved.base_url, "https://proxy.work.example/v1");

    // Switch back to Personal
    let activated = store.activate_profile(&p1.id).unwrap();
    assert!(activated.is_active);
    let resolved_p1 = store.resolve_auth(None, None, None).unwrap();
    assert_eq!(resolved_p1.api_key, "sk-or-v1-secret-personal-9876");

    // Delete Personal -> Work auto-promotes to active
    assert!(store.delete_profile(&p1.id).unwrap());
    let remaining = store.list_profiles().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, p2.id);
    assert!(remaining[0].is_active);

    let _ = std::fs::remove_dir_all(&db_dir);
}

#[tokio::test]
async fn shell_externalizes_large_output_and_search_output_retrieves_it() {
    let dir = init_temp_repo("shell_fts5");
    let cache = Mutex::new(topos_core::RepoIndexCache::new());
    let store = OutputStore::new_in_memory().unwrap();

    // 1. Small shell output stays inline without externalization
    let small = execute_tool_with_store(
        &dir,
        &cache,
        Some(&store),
        "shell",
        r#"{"command":"echo hello_inline"}"#,
    )
    .await;
    assert!(!small.is_error, "{}", small.output);
    assert!(small.output.contains("hello_inline"));
    assert!(!small.output.contains("externalized"));

    // 2. Large shell output (> 8 KB) is externalized with head + tail preview
    let large_cmd = r#"{"command":"python3 -c 'print(\"HEAD_MARKER\"); [print(f\"line {i}: filler_payload_abcdef\") for i in range(400)]; print(\"MIDDLE_FAILURE: BillingAccount::charge_card failed\"); [print(f\"line {i}: trailing_payload_xyz\") for i in range(400)]; print(\"TAIL_MARKER\")'"}"#;
    let large =
        execute_tool_with_store(&dir, &cache, Some(&store), "shell", large_cmd).await;
    assert!(!large.is_error, "{}", large.output);
    assert!(large.output.contains("HEAD_MARKER"));
    assert!(large.output.contains("TAIL_MARKER"));
    assert!(large.output.contains("externalized as `s1`"));
    assert!(
        !large.output.contains("BillingAccount::charge_card"),
        "middle line should be out of context until searched"
    );

    // 3. search_output retrieves focused line-windowed snippets with line numbers & deduplicates
    let search_res = execute_tool_with_store(
        &dir,
        &cache,
        Some(&store),
        "search_output",
        r#"{"source":"s1","queries":["BillingAccount::charge_card","MIDDLE_FAILURE"]}"#,
    )
    .await;
    assert!(!search_res.is_error, "{}", search_res.output);
    assert!(search_res.output.contains("s1 #"));
    assert!(search_res.output.contains("L402: MIDDLE_FAILURE: BillingAccount::charge_card failed"));
    assert!(
        search_res.output.len() < 2_500,
        "focused snippet should be compact, got {} bytes",
        search_res.output.len()
    );
    assert!(
        search_res.output.contains("(no new matches)"),
        "second query matching the same chunk should be deduplicated"
    );

    // 4. Sequential line-range reading by source + offset/limit
    let range_res = execute_tool_with_store(
        &dir,
        &cache,
        Some(&store),
        "search_output",
        r#"{"source":"s1","offset":401,"limit":3}"#,
    )
    .await;
    assert!(!range_res.is_error, "{}", range_res.output);
    assert!(range_res.output.contains("L401: line 399: filler_payload_abcdef"));
    assert!(range_res.output.contains("L402: MIDDLE_FAILURE: BillingAccount::charge_card failed"));
    assert!(range_res.output.contains("L403: line 0: trailing_payload_xyz"));
    assert!(range_res.output.contains("pass offset=404 to continue"));

    let _ = std::fs::remove_dir_all(&dir);
}
