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

    // 3. Create a brand-new file with a public method sharing a name with an existing call -> no boundary warning!
    std::fs::write(
        dir.join("src/new_module.ts"),
        "export class NewHelper {\n  public greet(): string {\n    return 'new';\n  }\n}\n",
    )
    .unwrap();
    let hook3 = run_post_edit_hook(&dir, &cache).unwrap();
    assert!(
        hook3.boundary_warnings.is_empty(),
        "expected no boundary warning for newly created symbol, got: {:?}",
        hook3.boundary_warnings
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

    // Multi-hunk edit: atomic rollback on error, then atomic apply on success
    let bad_multi = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","edits":[{"old_string":"a + b + 0","new_string":"a + b + 1"},{"old_string":"DOES_NOT_EXIST","new_string":"x"}]}"#,
    )
    .await;
    assert!(bad_multi.is_error);
    assert!(std::fs::read_to_string(dir.join("src/math.ts")).unwrap().contains("a + b + 0"));

    let ok_multi = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","edits":[{"old_string":"a: number, b: number","new_string":"a: number, b: number /* args */"},{"old_string":"a + b + 0","new_string":"a + b + 0 /* multi */"}]}"#,
    )
    .await;
    assert!(!ok_multi.is_error, "{}", ok_multi.output);
    let after_multi = std::fs::read_to_string(dir.join("src/math.ts")).unwrap();
    assert!(after_multi.contains("/* args */"));
    assert!(after_multi.contains("/* multi */"));

    let grep_res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"a \\+ b \\+ 0"}"#).await;
    assert!(!grep_res.is_error);
    assert!(grep_res.output.contains("src/math.ts:2:"));

    let glob_res = execute_tool(&dir, &cache, "glob", r#"{"pattern":"**/*.ts"}"#).await;
    assert!(!glob_res.is_error);
    assert!(glob_res.output.contains("src/math.ts"));

    let outline_res = execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;
    assert!(!outline_res.is_error);
    assert!(outline_res.output.contains("add"));

    // Out-of-repo paths are allowed for read-only tools
    let etc_res = execute_tool(&dir, &cache, "read", r#"{"path":"/etc/hostname"}"#).await;
    // This may succeed or fail depending on OS — but it should NOT be a "path escapes repo" error
    assert!(!etc_res.output.contains("escapes"));
    assert!(!etc_res.output.contains("repository root"));

    // Mutating tools outside the repo warn but succeed
    let tmp_file = format!("{}/topos_outside_test.txt", std::env::temp_dir().to_string_lossy());
    let write_res = execute_tool(&dir, &cache, "write", &format!(r#"{{"path":"{}","content":"hello"}}"#, tmp_file)).await;
    assert!(!write_res.is_error);
    assert!(write_res.output.contains("Warning: writing outside repository"), "got: {}", write_res.output);
    assert!(write_res.output.contains("bytes to"));

    // Clean up
    let _ = std::fs::remove_file(&tmp_file);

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

    // Large file (>800 lines) with a symbol near the bottom to test truncated outline
    let mut big = String::new();
    for i in 1..=810 {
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

    // 1. `read_symbol` (and `read` with `symbol`) includes doc comment, line numbers, and Topos caller/callee footer
    let sym_read = execute_tool(&dir, &cache, "read_symbol", r#"{"symbol":"add"}"#).await;
    assert!(!sym_read.is_error, "{}", sym_read.output);
    assert!(sym_read.output.contains("1: /// Adds two numbers."));
    assert!(sym_read.output.contains("2: export function add"));
    assert!(sym_read.output.contains("// Topos: Callers (1):"));
    assert!(sym_read.output.contains("total"));

    // 2. Truncated `read` without `offset` appends `File symbols` outline
    let big_read = execute_tool(&dir, &cache, "read", r#"{"path":"src/big.ts"}"#).await;
    assert!(!big_read.is_error, "{}", big_read.output);
    assert!(big_read.output.contains("File symbols"));
    assert!(big_read.output.contains("tailHelper (L811-811)"));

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

#[test]
fn session_persistence_output_store_and_can_revert_work() {
    use std::sync::Arc;
    use topos_agent::checkpoint::create_checkpoint;
    use topos_agent::output_store::OutputStore;
    use topos_agent::session::AgentRuntime;
    use topos_agent::store::{AuthStore, PersistedSessionRecord, SETTING_SUMMARY_MODEL};
    use topos_agent::types::{AgentStatus, ChatMessage, TokenUsage};

    let repo = init_temp_repo("session_persist");
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["add", "."])
        .status()
        .unwrap();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["commit", "-m", "init"])
        .status()
        .unwrap();

    let db_path = repo.join("test_topos.db");
    let store = Arc::new(AuthStore::open(&db_path).unwrap());

    // 1. Settings persistence (summary_model)
    assert_eq!(store.get_setting(SETTING_SUMMARY_MODEL).unwrap(), None);
    store
        .set_setting(SETTING_SUMMARY_MODEL, Some("openai/gpt-4o-mini"))
        .unwrap();
    assert_eq!(
        store.get_setting(SETTING_SUMMARY_MODEL).unwrap().as_deref(),
        Some("openai/gpt-4o-mini")
    );

    // 2. Persist OutputStore scoped by session_id
    {
        let os1 = OutputStore::open(&db_path, "sess-1").unwrap();
        let idx = os1
            .index_output("cargo test", "line1\nUNIQUE_SESSION_ONE_MARKER\nline3\n")
            .unwrap();
        assert_eq!(idx.source_id, "s1");

        let os2 = OutputStore::open(&db_path, "sess-2").unwrap();
        let idx2 = os2
            .index_output("cargo test", "line1\nUNIQUE_SESSION_TWO_MARKER\n")
            .unwrap();
        assert_eq!(idx2.source_id, "s1");
    }

    // Reopen and verify isolation
    let os1_reopened = OutputStore::open(&db_path, "sess-1").unwrap();
    let hits1 = os1_reopened
        .search("UNIQUE_SESSION_ONE_MARKER", None, 5)
        .unwrap();
    assert_eq!(hits1.len(), 1);
    let cross = os1_reopened
        .search("UNIQUE_SESSION_TWO_MARKER", None, 5)
        .unwrap();
    assert!(cross.is_empty());

    // 3. Persist two sessions on the same repo
    let cp = create_checkpoint(&repo).unwrap();
    let repo_str = repo.to_string_lossy().to_string();

    store
        .save_session(&PersistedSessionRecord {
            session_id: "sess-1".to_string(),
            repo: repo_str.clone(),
            summary: Some("First task".to_string()),
            model: "anthropic/claude-sonnet-4.5".to_string(),
            status: AgentStatus::Completed,
            checkpoint: Some(cp.clone()),
            messages: vec![ChatMessage::user("First prompt")],
            usage: TokenUsage::default(),
            turn: 1,
            last_error: None,
            timings: Vec::new(),
            inject_repo_outline: true,
            max_outline_lines: 120,
            max_turns: None,
            profile_id: None,
            created_at: 1000,
            updated_at: 1000,
        })
        .unwrap();

    store
        .save_session(&PersistedSessionRecord {
            session_id: "sess-2".to_string(),
            repo: repo_str.clone(),
            summary: Some("Second task".to_string()),
            model: "anthropic/claude-sonnet-4.5".to_string(),
            status: AgentStatus::Completed,
            checkpoint: Some(cp),
            messages: vec![ChatMessage::user("Second prompt")],
            usage: TokenUsage::default(),
            turn: 2,
            last_error: None,
            timings: Vec::new(),
            inject_repo_outline: true,
            max_outline_lines: 120,
            max_turns: None,
            profile_id: None,
            created_at: 2000,
            updated_at: 2000,
        })
        .unwrap();

    let cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::default()));
    let runtime = AgentRuntime::with_auth_store(cache, None, Some(store.clone()));

    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].session_id, "sess-2");
    assert!(list[0].can_revert, "latest session at HEAD should be revertible");
    assert_eq!(list[1].session_id, "sess-1");
    assert!(
        !list[1].can_revert,
        "older session superseded by newer session should not be revertible"
    );

    // Load sess-2 and verify snapshot
    let loaded2 = runtime.load_session("sess-2").unwrap();
    assert_eq!(loaded2.summary.as_deref(), Some("Second task"));
    assert!(loaded2.can_revert);
    assert_eq!(loaded2.messages.len(), 1);

    // Advance HEAD with a new commit; now sess-2 should no longer be cleanly revertible
    std::fs::write(repo.join("b.txt"), "new commit\n").unwrap();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["add", "."])
        .status()
        .unwrap();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["commit", "-m", "second"])
        .status()
        .unwrap();

    let loaded2_after_commit = runtime.load_session("sess-2").unwrap();
    assert!(
        !loaded2_after_commit.can_revert,
        "session should not be revertible after HEAD moved"
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn batch_read_symbol_and_filtered_glob_grep_work() {
    let repo = init_temp_repo("batch_and_filter");
    let cache = Mutex::new(topos_core::RepoIndexCache::default());

    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("sub/target/debug")).unwrap();
    std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(repo.join(".topoignore"), "package-lock.json\n").unwrap();
    std::fs::write(
        repo.join("src/lib.ts"),
        "export function alpha() { return 1; }\nexport function beta() { return 2; }\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "# Project\n").unwrap();
    std::fs::write(repo.join("package-lock.json"), "{\"integrity\": \"M3M4\"}\n").unwrap();
    std::fs::write(
        repo.join("sub/target/debug/fingerprint.json"),
        "{\"hash\": \"M3M4\"}\n",
    )
    .unwrap();
    commit_all(&repo, "init");

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Batch read_symbol(symbols=[...])
        let res = execute_tool(
            &repo,
            &cache,
            "read_symbol",
            r#"{"symbols": ["alpha", "beta"]}"#,
        )
        .await;
        assert!(!res.is_error, "batch read_symbol failed: {}", res.output);
        assert!(res.output.contains("function alpha()"));
        assert!(res.output.contains("function beta()"));

        // 2. glob skips .gitignore (target/) and .topoignore (package-lock.json), and sorts shallow first
        let glob_res = execute_tool(&repo, &cache, "glob", r#"{"pattern": "**/*.{md,json,ts}"}"#).await;
        assert!(!glob_res.is_error);
        assert!(glob_res.output.contains("README.md"));
        assert!(glob_res.output.contains("src/lib.ts"));
        assert!(!glob_res.output.contains("package-lock.json"));
        assert!(!glob_res.output.contains("fingerprint.json"));
        let lines: Vec<&str> = glob_res.output.lines().collect();
        assert_eq!(lines[0], "README.md");

        // 3. grep skips .gitignore and .topoignore by default
        let grep_res = execute_tool(&repo, &cache, "grep", r#"{"pattern": "M3M4"}"#).await;
        assert!(!grep_res.is_error);
        assert_eq!(grep_res.output, "No matches found.");

        // 4. include_ignored: true surfaces ignored files in both glob and grep
        let glob_all = execute_tool(
            &repo,
            &cache,
            "glob",
            r#"{"pattern": "**/*.{md,json,ts}", "include_ignored": true}"#,
        )
        .await;
        assert!(!glob_all.is_error);
        assert!(glob_all.output.contains("package-lock.json"));
        assert!(glob_all.output.contains("fingerprint.json"));

        let grep_all = execute_tool(
            &repo,
            &cache,
            "grep",
            r#"{"pattern": "M3M4", "include_ignored": true}"#,
        )
        .await;
        assert!(!grep_all.is_error);
        assert!(grep_all.output.contains("package-lock.json"));
        assert!(grep_all.output.contains("fingerprint.json"));
    });

    let _ = std::fs::remove_dir_all(&repo);
}
