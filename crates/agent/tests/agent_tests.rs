use agent::store::{Store, UpsertModelProviderInput};
use agent::tools::{ToolContext, ToolExecResult, execute_tool_with_context};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn execute_tool(
    repo: &std::path::Path,
    index_cache: &Mutex<analysis_cache::RepoIndexCache>,
    name: &str,
    args_json: &str,
) -> ToolExecResult {
    execute_tool_with_context(
        &ToolContext {
            repo,
            index_cache,
            http_client: None,
            search_provider: None,
            dirty_buffers: None,
        },
        name,
        args_json,
    )
    .await
}

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

fn init_temp_repo(prefix: &str) -> PathBuf {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("agent_{prefix}_{}_{id}", std::process::id()));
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
            .args(["config", "user.email", "test@topo-code.dev"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&dir)
            .args(["config", "user.name", "Topo Code Test"])
            .status()
            .unwrap()
            .success()
    );
    dir
}

#[tokio::test]
async fn edit_and_write_tools_reject_dirty_editor_buffers() {
    let dir = init_temp_repo("dirty_guard");
    std::fs::write(dir.join("src/lib.rs"), "pub fn original() {}\n").unwrap();
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    let dirty = Mutex::new(agent::DirtyBuffers::new());
    dirty.lock().unwrap().mark_dirty(&dir, "src/lib.rs");

    let ctx = ToolContext {
        repo: &dir,
        index_cache: &cache,
        http_client: None,
        search_provider: None,
        dirty_buffers: Some(&dirty),
    };
    let edit = execute_tool_with_context(
        &ctx,
        "edit",
        r#"{"path":"src/lib.rs","old_string":"original","new_string":"changed"}"#,
    )
    .await;
    assert!(edit.is_error);
    assert!(edit.output.contains("unsaved changes in the Code editor"));
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn original() {}\n"
    );

    let write = execute_tool_with_context(
        &ctx,
        "write",
        r#"{"path":"src/lib.rs","content":"pub fn replaced() {}\n"}"#,
    )
    .await;
    assert!(write.is_error);
    assert!(write.output.contains("unsaved changes in the Code editor"));
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn original() {}\n"
    );

    dirty.lock().unwrap().mark_clean(&dir, "src/lib.rs");
    let clean_edit = execute_tool_with_context(
        &ctx,
        "edit",
        r#"{"path":"src/lib.rs","old_string":"original","new_string":"changed"}"#,
    )
    .await;
    assert!(!clean_edit.is_error, "{}", clean_edit.output);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn changed() {}\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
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

#[tokio::test]
async fn edit_and_write_results_report_standard_output() {
    let dir = init_temp_repo("edit_feedback");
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

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    let edit_res = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/api.ts","old_string":"greet(name: string): string","new_string":"greet(name: string, excited: boolean): string"}"#,
    )
    .await;
    assert!(!edit_res.is_error, "unexpected error: {}", edit_res.output);
    assert_eq!(edit_res.output, "Edited src/api.ts (1 replacement).");
    assert_eq!(edit_res.touched_files, vec!["src/api.ts".to_string()]);

    let write_res = execute_tool(
        &dir,
        &cache,
        "write",
        r#"{"path":"src/new.ts","content":"export const value = 1;\n"}"#,
    )
    .await;
    assert!(
        !write_res.is_error,
        "unexpected error: {}",
        write_res.output
    );
    assert_eq!(write_res.output, "Wrote 24 bytes to src/new.ts.");
    assert_eq!(write_res.touched_files, vec!["src/new.ts".to_string()]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tools_read_edit_write_grep_glob_and_topo_code_work() {
    let dir = init_temp_repo("tools");
    std::fs::write(
        dir.join("src/math.ts"),
        "export function add(a: number, b: number): number {\n  return a + b;\n}\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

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
    assert_eq!(edit_res.output, "Edited src/math.ts (1 replacement).");
    assert_eq!(edit_res.touched_files, vec!["src/math.ts".to_string()]);

    // A failed edit leaves the file untouched.
    let bad_edit = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","old_string":"DOES_NOT_EXIST","new_string":"x"}"#,
    )
    .await;
    assert!(bad_edit.is_error);
    assert!(
        std::fs::read_to_string(dir.join("src/math.ts"))
            .unwrap()
            .contains("a + b + 0")
    );

    let ok_edit = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","old_string":"a + b + 0;","new_string":"a + b + 0; // edited"}"#,
    )
    .await;
    assert!(!ok_edit.is_error, "{}", ok_edit.output);
    let after_edit = std::fs::read_to_string(dir.join("src/math.ts")).unwrap();
    assert!(after_edit.contains("a + b + 0; // edited"));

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
    // This may succeed or fail depending on OS - but it should NOT be a "path escapes repo" error
    assert!(!etc_res.output.contains("escapes"));
    assert!(!etc_res.output.contains("repository root"));

    // Mutating tools outside the repo warn but succeed
    let tmp_file = format!(
        "{}/topo_code_outside_test.txt",
        std::env::temp_dir().to_string_lossy()
    );
    let write_res = execute_tool(
        &dir,
        &cache,
        "write",
        &format!(r#"{{"path":"{}","content":"hello"}}"#, tmp_file),
    )
    .await;
    assert!(!write_res.is_error);
    assert!(
        write_res
            .output
            .contains("Warning: writing outside repository"),
        "got: {}",
        write_res.output
    );
    assert!(write_res.output.contains("bytes to"));
    assert!(write_res.touched_files.is_empty());

    // Clean up
    let _ = std::fs::remove_file(&tmp_file);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_truncated_outline_and_grep_annotations_work() {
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

    // Large file (>2100 lines) with a symbol near the bottom to test truncated outline
    let mut big = String::new();
    for i in 1..=2150 {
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

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // 1. Truncated `read` without `offset` appends `File definitions` outline with continuation hint last
    let big_read = execute_tool(&dir, &cache, "read", r#"{"path":"src/big.ts"}"#).await;
    assert!(!big_read.is_error, "{}", big_read.output);
    assert!(big_read.output.contains("File definitions"));
    assert!(big_read.output.contains("tailHelper (L2151-2151)"));
    let last_line = big_read
        .output
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap();
    assert!(
        last_line
            .contains("continue with `read` using `{\"path\":\"src/big.ts\",\"offset\":2001}`"),
        "continuation hint must be the last line with a JSON argument snippet, got: {last_line}"
    );

    // 2. Enriched `grep` summarizes definitions, imports, and enclosing scopes cleanly
    let grep_add = execute_tool(&dir, &cache, "grep", r#"{"pattern":"\\badd\\b"}"#).await;
    assert!(!grep_add.is_error, "{}", grep_add.output);
    assert!(
        grep_add.output.contains("def: fn add (src/math.ts:2-4)"),
        "{}",
        grep_add.output
    );
    assert!(
        grep_add.output.contains("src/app.ts:1: import { add } from './math';  │ import"),
        "{}",
        grep_add.output
    );
    assert!(
        grep_add.output.contains("│ def"),
        "{}",
        grep_add.output
    );
    assert!(
        grep_add
            .output
            .contains("src/app.ts:3: return add(1, 2);  │ call · in fn total"),
        "{}",
        grep_add.output
    );
    // 3. Noisy `grep` (>=50 hits) reports match count.
    let noisy_grep = execute_tool(&dir, &cache, "grep", r#"{"pattern":"noisyTag"}"#).await;
    assert!(!noisy_grep.is_error, "{}", noisy_grep.output);
    assert!(
        noisy_grep.output.contains("55 matches"),
        "{}",
        noisy_grep.output
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn store_persists_model_providers_masks_keys_and_switches_active() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::temp_dir().join(format!("topo_code_auth_{}_{id}", std::process::id()));
    let db_path = db_dir.join("topo-code.db");
    let _ = std::fs::remove_dir_all(&db_dir);

    let store = Store::open(&db_path).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Create first model provider -> auto-activates
    let p1 = store
        .upsert_model_provider(UpsertModelProviderInput {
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

    // Create second model provider and activate it
    let p2 = store
        .upsert_model_provider(UpsertModelProviderInput {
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

    // Persist the provider's last-used model and reasoning effort together.
    store
        .update_model_provider_selection(&p2.id, "openai/gpt-4.1", Some(" high "))
        .unwrap();

    // Update Work name without passing api_key -> preserves existing key and selection
    let p2_updated = store
        .upsert_model_provider(UpsertModelProviderInput {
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
    assert_eq!(p2_updated.api_key_preview.as_deref(), Some("sk-or-...4321"));
    assert_eq!(p2_updated.default_model.as_deref(), Some("openai/gpt-4.1"));
    assert_eq!(p2_updated.default_reasoning_effort.as_deref(), Some("high"));

    // Selecting "default" effort writes NULL.
    store
        .update_model_provider_selection(&p2.id, "openai/gpt-4.1", Some(" "))
        .unwrap();
    let cleared = store.list_model_providers().unwrap();
    let cleared_p2 = cleared.iter().find(|p| p.id == p2.id).unwrap();
    assert_eq!(cleared_p2.default_reasoning_effort, None);

    // Resolve auth picks active Work model provider
    let resolved = store.resolve_auth(None, None, None).unwrap();
    assert_eq!(resolved.api_key, "sk-or-v1-secret-work-4321");
    assert_eq!(resolved.base_url, "https://proxy.work.example/v1");

    // Switch back to Personal
    let activated = store.activate_model_provider(&p1.id).unwrap();
    assert!(activated.is_active);
    let resolved_p1 = store.resolve_auth(None, None, None).unwrap();
    assert_eq!(resolved_p1.api_key, "sk-or-v1-secret-personal-9876");

    // Delete Personal -> Work auto-promotes to active
    assert!(store.delete_model_provider(&p1.id).unwrap());
    let remaining = store.list_model_providers().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, p2.id);
    assert!(remaining[0].is_active);

    let _ = std::fs::remove_dir_all(&db_dir);
}

#[tokio::test]
async fn shell_truncates_large_output_inline() {
    let dir = init_temp_repo("shell_truncation");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // 1. Small shell output stays inline
    let small = execute_tool(&dir, &cache, "shell", r#"{"command":"echo hello_inline"}"#).await;
    assert!(!small.is_error, "{}", small.output);
    assert!(small.output.contains("hello_inline"));
    assert!(!small.output.contains("truncated"));

    // 2. Large shell output is truncated to a head preview without writing files
    let large_cmd = r#"{"command":"python3 -c 'print(\"HEAD_MARKER\"); [print(f\"line {i}: filler_payload_abcdef\") for i in range(400)]; print(\"TAIL_MARKER\")'"}"#;
    let large = execute_tool(&dir, &cache, "shell", large_cmd).await;
    assert!(!large.is_error, "{}", large.output);
    assert!(large.output.contains("HEAD_MARKER"));
    assert!(large.output.contains("[truncated: showing first 12000 of"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_persistence_and_deletion_work() {
    use agent::session::AgentRuntime;
    use agent::store::{PersistedSessionMeta, SETTING_SUMMARY_MODEL, Store};
    use agent::types::{AgentStatus, ChatMessage, TokenUsage};
    use std::sync::Arc;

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

    let db_path = repo.join("test_topo-code.db");
    let store = Arc::new(Store::open(&db_path).unwrap());

    // 1. Settings persistence (summary_model)
    assert_eq!(store.get_setting(SETTING_SUMMARY_MODEL).unwrap(), None);
    store
        .set_setting(SETTING_SUMMARY_MODEL, Some("openai/gpt-4o-mini"))
        .unwrap();
    assert_eq!(
        store.get_setting(SETTING_SUMMARY_MODEL).unwrap().as_deref(),
        Some("openai/gpt-4o-mini")
    );

    // 2. Persist two sessions on the same repo
    let repo_str = repo.to_string_lossy().to_string();
    let empty_usage = TokenUsage::default();

    store
        .save_session_incremental(
            &PersistedSessionMeta {
                session_id: "sess-1",
                repo: &repo_str,
                summary: Some("First task"),
                model: "anthropic/claude-sonnet-4.5",
                status: AgentStatus::Completed,
                usage: &empty_usage,
                turn: 1,
                last_error: None,
                timings: &[],
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
                anchor: None,
                resolved_at: None,
                created_at: 1000,
                updated_at: 1000,
            },
            &[ChatMessage::user("First prompt")],
            0,
        )
        .unwrap();

    store
        .save_session_incremental(
            &PersistedSessionMeta {
                session_id: "sess-2",
                repo: &repo_str,
                summary: Some("Second task"),
                model: "anthropic/claude-sonnet-4.5",
                status: AgentStatus::Completed,
                usage: &empty_usage,
                turn: 2,
                last_error: None,
                timings: &[],
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
                anchor: None,
                resolved_at: None,
                created_at: 2000,
                updated_at: 2000,
            },
            &[ChatMessage::user("Second prompt")],
            0,
        )
        .unwrap();

    let cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::default()));
    let runtime = AgentRuntime::with_store(cache, Some(store.clone()));

    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].session_id, "sess-2");
    assert_eq!(list[1].session_id, "sess-1");

    // Load sess-2 and verify snapshot
    let loaded2 = runtime.load_session("sess-2").unwrap();
    assert_eq!(loaded2.summary.as_deref(), Some("Second task"));
    assert_eq!(loaded2.messages.len(), 1);

    // Deleting sess-1 removes its session row and messages while leaving sess-2 intact
    assert!(store.delete_session("sess-1").unwrap());
    assert!(!store.delete_session("sess-1").unwrap());
    assert!(store.load_session("sess-1").unwrap().is_none());
    assert!(store.load_session("sess-2").unwrap().is_some());

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn task_metadata_resolution_and_scope_receipt_persist_roundtrip() {
    use agent::session::AgentRuntime;
    use agent::store::{PersistedSessionMeta, Store};
    use agent::types::{
        AgentStatus, ChatMessage, TaskAnchor, TokenUsage, ToolCall, ToolCallFunction,
    };
    use std::sync::Arc;

    let repo = init_temp_repo("task_metadata");
    let db_path = repo.join("test_topo-code.db");
    let store = Arc::new(Store::open(&db_path).unwrap());
    let repo_str = repo.to_string_lossy().to_string();
    let empty_usage = TokenUsage::default();
    let anchor = TaskAnchor {
        surface: Some("code".to_string()),
        file: Some("src/lib.rs".to_string()),
        line_start: Some(12),
        line_end: Some(18),
        symbol: Some("compute".to_string()),
    };

    let edit_call = ChatMessage::assistant(
        None,
        Some(vec![ToolCall {
            id: "edit-1".to_string(),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: "edit".to_string(),
                arguments: r#"{"path":"src/lib.rs","old_string":"old\nline","new_string":"new\nline\nthird"}"#.to_string(),
            },
        }]),
    );
    let write_call = ChatMessage::assistant(
        None,
        Some(vec![ToolCall {
            id: "write-1".to_string(),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: "write".to_string(),
                arguments: r#"{"path":"src/new.rs","content":"a\nb\n"}"#.to_string(),
            },
        }]),
    );
    let failed_call = ChatMessage::assistant(
        None,
        Some(vec![ToolCall {
            id: "edit-err".to_string(),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: "edit".to_string(),
                arguments: r#"{"path":"src/lib.rs","old_string":"missing","new_string":"x"}"#.to_string(),
            },
        }]),
    );
    let messages = vec![
        ChatMessage::user("Implement compute"),
        edit_call,
        ChatMessage::tool_result("edit-1", "Edited src/lib.rs (1 replacement)."),
        write_call,
        ChatMessage::tool_result("write-1", "Wrote 4 bytes to src/new.rs."),
        failed_call,
        ChatMessage::tool_result("edit-err", "Error: old_string not found in src/lib.rs"),
    ];

    store
        .save_session_incremental(
            &PersistedSessionMeta {
                session_id: "task-1",
                repo: &repo_str,
                summary: Some("Implement compute"),
                model: "anthropic/claude-sonnet-4.5",
                status: AgentStatus::Completed,
                usage: &empty_usage,
                turn: 1,
                last_error: None,
                timings: &[],
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
                anchor: Some(&anchor),
                resolved_at: None,
                created_at: 1000,
                updated_at: 1000,
            },
            &messages,
            0,
        )
        .unwrap();

    let cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::default()));
    let runtime = AgentRuntime::with_store(cache, Some(store.clone()));

    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].surface.as_deref(), Some("code"));
    assert_eq!(list[0].file.as_deref(), Some("src/lib.rs"));
    assert_eq!(list[0].line_start, Some(12));
    assert_eq!(list[0].line_end, Some(18));
    assert_eq!(list[0].symbol.as_deref(), Some("compute"));
    assert_eq!(list[0].resolved_at, None);

    let snap = runtime.load_session("task-1").unwrap();
    assert_eq!(snap.surface.as_deref(), Some("code"));
    assert_eq!(snap.file.as_deref(), Some("src/lib.rs"));
    assert_eq!(snap.line_start, Some(12));
    assert_eq!(snap.line_end, Some(18));
    assert_eq!(snap.symbol.as_deref(), Some("compute"));
    let receipt = snap.scope_receipt.expect("scope receipt");
    assert_eq!(receipt.files, 2);
    assert_eq!(receipt.additions, 5);
    assert_eq!(receipt.deletions, 2);

    let resolved_at = runtime
        .set_session_resolved("task-1", true)
        .unwrap()
        .expect("resolved timestamp");
    assert!(resolved_at > 0);
    let snap = runtime.load_session("task-1").unwrap();
    assert_eq!(snap.resolved_at, Some(resolved_at));
    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list[0].resolved_at, Some(resolved_at));

    assert_eq!(runtime.set_session_resolved("task-1", false).unwrap(), None);
    let snap = runtime.load_session("task-1").unwrap();
    assert_eq!(snap.resolved_at, None);
    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list[0].resolved_at, None);

    runtime.clear_session_anchor("task-1").unwrap();
    let snap = runtime.load_session("task-1").unwrap();
    assert_eq!(snap.surface, None);
    assert_eq!(snap.file, None);
    assert_eq!(snap.line_start, None);
    assert_eq!(snap.line_end, None);
    assert_eq!(snap.symbol, None);
    let rec = store.load_session("task-1").unwrap().unwrap();
    assert_eq!(rec.surface, None);
    assert_eq!(rec.file, None);
    assert_eq!(rec.symbol, None);

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn old_agent_sessions_schema_is_migrated_with_task_metadata_columns() {
    use agent::store::Store;
    use agent::types::{AgentStatus, ChatMessage, TokenUsage};

    let dir = std::env::temp_dir().join(format!(
        "agent_store_migration_{}_{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("old.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_sessions (
                session_id TEXT PRIMARY KEY,
                repo TEXT NOT NULL,
                summary TEXT,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                usage_json TEXT NOT NULL,
                turn INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                timings_json TEXT NOT NULL,
                max_turns INTEGER,
                model_provider_id TEXT,
                reasoning_effort TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE session_messages (
                session_id TEXT NOT NULL,
                msg_index INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (session_id, msg_index)
            );",
        )
        .unwrap();
        let usage = serde_json::to_string(&TokenUsage::default()).unwrap();
        let status = serde_json::to_string(&AgentStatus::Completed).unwrap();
        conn.execute(
            "INSERT INTO agent_sessions
             (session_id, repo, summary, model, status, usage_json, turn, timings_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, '[]', 1, 1)",
            rusqlite::params![
                "old-sess",
                dir.to_string_lossy(),
                "Old task",
                "model",
                status,
                usage
            ],
        )
        .unwrap();
        let msg = serde_json::to_string(&ChatMessage::user("old prompt")).unwrap();
        conn.execute(
            "INSERT INTO session_messages (session_id, msg_index, payload_json) VALUES ('old-sess', 0, ?1)",
            rusqlite::params![msg],
        )
        .unwrap();
    }

    let store = Store::open(&db_path).unwrap();
    let list = store
        .list_sessions_for_repo(&dir.to_string_lossy(), 10)
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].session_id, "old-sess");
    assert_eq!(list[0].surface, None);
    assert_eq!(list[0].resolved_at, None);
    assert_eq!(
        store.set_session_resolved("old-sess", true).unwrap().is_some(),
        true
    );
    let rec = store.load_session("old-sess").unwrap().unwrap();
    assert_eq!(rec.messages.len(), 1);
    assert!(rec.resolved_at.is_some());
    assert_eq!(rec.surface, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_read_and_filtered_glob_grep_work() {
    let repo = init_temp_repo("batch_and_filter");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::default());

    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("sub/target/debug")).unwrap();
    std::fs::write(repo.join(".gitignore"), "target/\npackage-lock.json\n").unwrap();
    // Only the three central mechanisms apply; `.ignore` is not used.
    // `.topoindexignore` stays visible to standard tools; `.topoagentignore` is always hidden.
    std::fs::write(repo.join(".ignore"), "dot-ignored.ts\n").unwrap();
    std::fs::write(repo.join(".topoindexignore"), "indexed-ignored.ts\n").unwrap();
    std::fs::write(repo.join(".topoagentignore"), "src/secret.ts\n").unwrap();
    std::fs::write(repo.join("dot-ignored.ts"), "export const M3M4 = 'dot';\n").unwrap();
    std::fs::write(
        repo.join("src/lib.ts"),
        "export function alpha() { return 1; }\nexport function beta() { return 2; }\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("src/secret.ts"),
        "export const M3M4 = 'secret';\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("indexed-ignored.ts"),
        "export const M3M4 = 'indexed';\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "# Project\n").unwrap();
    std::fs::write(
        repo.join("package-lock.json"),
        "{\"integrity\": \"M3M4\"}\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("sub/target/debug/fingerprint.json"),
        "{\"hash\": \"M3M4\"}\n",
    )
    .unwrap();
    commit_all(&repo, "init");

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. File reads via JSON arguments
        let res = execute_tool(&repo, &cache, "read", r#"{"path": "src/lib.ts"}"#).await;
        assert!(!res.is_error, "read failed: {}", res.output);
        assert!(res.output.contains("function alpha()"));
        assert!(res.output.contains("function beta()"));

        // 2. glob skips .gitignore (target/, package-lock.json), keeps `.topoindexignore`
        // visible, and always hides `.topoagentignore` paths.
        let glob_res =
            execute_tool(&repo, &cache, "glob", r#"{"pattern": "**/*.{md,json,ts}"}"#).await;
        assert!(!glob_res.is_error);
        assert!(glob_res.output.contains("README.md"));
        assert!(glob_res.output.contains("src/lib.ts"));
        assert!(glob_res.output.contains("dot-ignored.ts"));
        assert!(glob_res.output.contains("indexed-ignored.ts"));
        assert!(!glob_res.output.contains("package-lock.json"));
        assert!(!glob_res.output.contains("fingerprint.json"));
        assert!(!glob_res.output.contains("src/secret.ts"));
        let lines: Vec<&str> = glob_res.output.lines().collect();
        assert_eq!(lines[0], "README.md");

        // 3. grep skips gitignored files by default and always skips agent-hidden paths.
        let grep_res = execute_tool(&repo, &cache, "grep", r#"{"pattern": "M3M4"}"#).await;
        assert!(!grep_res.is_error);
        assert!(grep_res.output.contains("dot-ignored.ts"));
        assert!(grep_res.output.contains("indexed-ignored.ts"));
        assert!(!grep_res.output.contains("package-lock.json"));
        assert!(!grep_res.output.contains("src/secret.ts"));

        let secret_grep = execute_tool(
            &repo,
            &cache,
            "grep",
            r#"{"pattern": "M3M4", "path": "src/secret.ts"}"#,
        )
        .await;
        assert!(secret_grep.is_error, "{}", secret_grep.output);
        assert!(secret_grep.output.contains(".topoagentignore"));
        let secret_grep_all = execute_tool(
            &repo,
            &cache,
            "grep",
            r#"{"pattern": "M3M4", "path": "src/secret.ts", "include_ignored": true}"#,
        )
        .await;
        assert!(secret_grep_all.is_error, "{}", secret_grep_all.output);
        assert!(secret_grep_all.output.contains(".topoagentignore"));

        // 4. include_ignored: true surfaces gitignored files but never `.topoagentignore` paths.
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
        assert!(!glob_all.output.contains("src/secret.ts"));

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
        assert!(!grep_all.output.contains("src/secret.ts"));

        // 5. Explicit read/edit/write on agent-hidden paths are rejected with a clear error.
        let secret_rel = execute_tool(&repo, &cache, "read", r#"{"path": "src/secret.ts"}"#).await;
        assert!(secret_rel.is_error);
        assert!(secret_rel.output.contains(".topoagentignore"));
        let secret_edit = execute_tool(
            &repo,
            &cache,
            "edit",
            r#"{"path": "src/secret.ts", "old_string": "secret", "new_string": "other"}"#,
        )
        .await;
        assert!(secret_edit.is_error);
        assert!(secret_edit.output.contains(".topoagentignore"));
        let secret_write = execute_tool(
            &repo,
            &cache,
            "write",
            r#"{"path": "src/secret.ts", "content": "new"}"#,
        )
        .await;
        assert!(secret_write.is_error);
        assert!(secret_write.output.contains(".topoagentignore"));
    });

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn grep_include_uses_repo_relative_globs_and_search_paths_stay_in_repo() {
    let repo = init_temp_repo("grep_include_scope");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    std::fs::create_dir_all(repo.join("tests")).unwrap();
    std::fs::create_dir_all(repo.join("crates/pkg/src")).unwrap();
    std::fs::write(repo.join("src/app.ts"), "export const needle = 1;\n").unwrap();
    std::fs::write(repo.join("tests/app.test.ts"), "const needle = 2;\n").unwrap();
    std::fs::write(
        repo.join("crates/pkg/src/lib.rs"),
        "pub const NEEDLE: u8 = 3;\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "needle docs\n").unwrap();
    commit_all(&repo, "init");

    // Repo-relative include globs (the natural `dir/**/*.ext` form) must match.
    let rel_glob = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle","include":"src/*.ts"}"#,
    )
    .await;
    assert!(!rel_glob.is_error, "{}", rel_glob.output);
    assert!(
        rel_glob.output.contains("src/app.ts"),
        "{}",
        rel_glob.output
    );
    assert!(
        !rel_glob.output.contains("tests/app.test.ts"),
        "{}",
        rel_glob.output
    );

    let deep_glob = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle","include":"crates/pkg/**/*.rs","case_sensitive":false}"#,
    )
    .await;
    assert!(!deep_glob.is_error, "{}", deep_glob.output);
    assert!(
        deep_glob.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        deep_glob.output
    );

    let exact_glob = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle","include":"tests/app.test.ts"}"#,
    )
    .await;
    assert!(!exact_glob.is_error, "{}", exact_glob.output);
    assert!(
        exact_glob.output.contains("tests/app.test.ts"),
        "{}",
        exact_glob.output
    );
    assert!(
        !exact_glob.output.contains("src/app.ts"),
        "{}",
        exact_glob.output
    );

    // Bare file-name globs still work at any depth.
    let name_glob = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle","include":"*.ts"}"#,
    )
    .await;
    assert!(!name_glob.is_error, "{}", name_glob.output);
    assert!(
        name_glob.output.contains("src/app.ts"),
        "{}",
        name_glob.output
    );
    assert!(
        name_glob.output.contains("tests/app.test.ts"),
        "{}",
        name_glob.output
    );

    // Absolute paths inside the repository remain supported.
    let abs_file = repo.join("src/app.ts");
    let abs_args = format!(
        r#"{{"pattern":"needle","path":{}}}"#,
        serde_json::to_string(&abs_file.to_string_lossy()).unwrap()
    );
    let abs_res = execute_tool(&repo, &cache, "grep", &abs_args).await;
    assert!(!abs_res.is_error, "{}", abs_res.output);
    assert!(abs_res.output.contains("src/app.ts"), "{}", abs_res.output);

    // Search roots outside the repository are rejected for both grep and glob.
    let outside =
        std::env::temp_dir().join(format!("agent_grep_outside_{}.txt", std::process::id()));
    std::fs::write(&outside, "needle outside\n").unwrap();
    let outside_json = serde_json::to_string(&outside.to_string_lossy()).unwrap();

    let grep_outside = execute_tool(
        &repo,
        &cache,
        "grep",
        &format!(r#"{{"pattern":"needle","path":{outside_json}}}"#),
    )
    .await;
    assert!(grep_outside.is_error, "{}", grep_outside.output);
    assert!(
        grep_outside.output.contains("outside the repository"),
        "{}",
        grep_outside.output
    );
    assert!(!grep_outside.output.contains("needle outside"));

    let glob_outside = execute_tool(
        &repo,
        &cache,
        "glob",
        &format!(r#"{{"pattern":"*","path":{outside_json}}}"#),
    )
    .await;
    assert!(glob_outside.is_error, "{}", glob_outside.output);
    assert!(
        glob_outside.output.contains("outside the repository"),
        "{}",
        glob_outside.output
    );

    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn incremental_session_persistence_works() {
    use agent::{AgentConfig, AgentSession, ChatMessage};
    use std::sync::Arc;

    let dir = std::env::temp_dir().join(format!(
        "agent_inc_persist_{}_{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("topo-code.db");
    let store = Arc::new(Store::open(&db_path).unwrap());

    let make_cfg = |repo: PathBuf| AgentConfig {
        repo,
        model: "anthropic/claude-sonnet-4.5".to_string(),
        model_provider_id: None,
        api_key: None,
        base_url: None,
        max_turns: None,
        reasoning_effort: None,
        client_send_at_ms: None,
    };

    // Incremental writes via AgentSession::persist_to
    let mut sess = AgentSession::new(make_cfg(dir.clone()));
    sess.session_id = "inc-1".to_string();
    sess.messages.push(ChatMessage::user("msg-0"));
    sess.persist_to(&store);
    assert_eq!(sess.persisted_message_count, 1);

    sess.messages
        .push(ChatMessage::assistant(Some("msg-1".to_string()), None));
    sess.messages.push(ChatMessage::user("msg-2"));
    sess.persist_to(&store);
    assert_eq!(sess.persisted_message_count, 3);

    let loaded = store.load_session("inc-1").unwrap().unwrap();
    assert_eq!(loaded.messages.len(), 3);
    assert_eq!(loaded.messages[0].content.as_deref(), Some("msg-0"));
    assert_eq!(loaded.messages[1].content.as_deref(), Some("msg-1"));
    assert_eq!(loaded.messages[2].content.as_deref(), Some("msg-2"));

    let summaries = store
        .list_sessions_for_repo(&dir.to_string_lossy(), 10)
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].session_id, "inc-1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ts_module_const_let_are_indexed() {
    let repo = init_temp_repo("ts_module_const_and_let");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::default());

    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/pane.tsx"),
        r#"import React from "react";

const FALLBACK_MODELS = [
  { id: "model-a" },
];

export let activeCount = 0;

export const AgentPane = () => {
  const localOnly = 42;
  let localMut = 0;
  return localOnly + localMut + activeCount + FALLBACK_MODELS.length;
};
"#,
    )
    .unwrap();
    std::fs::write(
        repo.join("src/other.ts"),
        "export function import_helper() { return 1; }\n",
    )
    .unwrap();
    commit_all(&repo, "init");

    // Verify TS symbol extraction directly: module-level const & let are indexed,
    // arrow function stays a single function symbol, and local const/let are excluded.
    {
        let mut c = cache.lock().unwrap();
        let idx = c.get_or_refresh(&repo).unwrap();
        let pane = idx.files.iter().find(|f| f.path == "src/pane.tsx").unwrap();
        let names: Vec<(&str, Option<&str>)> = pane
            .symbols
            .iter()
            .map(|s| (s.name.as_str(), s.subkind.as_deref()))
            .collect();
        assert!(
            names.contains(&("FALLBACK_MODELS", Some("const"))),
            "expected FALLBACK_MODELS const, got: {names:?}"
        );
        assert!(
            names.contains(&("activeCount", Some("let"))),
            "expected activeCount let, got: {names:?}"
        );
        assert_eq!(
            pane.symbols
                .iter()
                .filter(|s| s.name == "AgentPane")
                .count(),
            1,
            "arrow function AgentPane should not be duplicated as const: {names:?}"
        );
        assert!(
            !pane
                .symbols
                .iter()
                .any(|s| s.name == "localOnly" || s.name == "localMut"),
            "local const/let inside functions must not be indexed: {names:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn read_truncation_handles_tiny_tail_byte_cap_and_long_lines() {
    let dir = init_temp_repo("read_truncation_guards");
    std::fs::create_dir_all(dir.join("src")).unwrap();

    // 1. Tiny tail (2050 lines <= 2000 + 100) should NOT truncate on default read.
    let mut tiny_tail = String::new();
    for i in 1..=2050 {
        tiny_tail.push_str(&format!("// l{i}\n"));
    }
    std::fs::write(dir.join("src/tiny_tail.ts"), tiny_tail).unwrap();

    // 2. Very long single line (>2000 chars) should be truncated per-line.
    let long_line = format!("const s = \"{}\";\n", "a".repeat(3000));
    std::fs::write(dir.join("src/long_line.ts"), long_line).unwrap();

    // 3. Large byte-heavy file (~100 KB across 200 lines) should hit the 64 KB cap.
    let mut byte_heavy = String::new();
    let payload = "x".repeat(500);
    for i in 1..=200 {
        byte_heavy.push_str(&format!("const row{i} = \"{payload}\";\n"));
    }
    std::fs::write(dir.join("src/byte_heavy.ts"), byte_heavy).unwrap();

    commit_all(&dir, "init");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // Default read of 2050-line file includes all 2050 lines without truncation.
    let res_tail = execute_tool(&dir, &cache, "read", r#"{"path":"src/tiny_tail.ts"}"#).await;
    assert!(!res_tail.is_error, "{}", res_tail.output);
    assert!(res_tail.output.contains("2050: // l2050"));
    assert!(!res_tail.output.contains("\"offset\":"));

    // Explicit `limit` is still respected even when remaining lines <= 100.
    let res_explicit = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/tiny_tail.ts","offset":2000,"limit":20}"#,
    )
    .await;
    assert!(!res_explicit.is_error, "{}", res_explicit.output);
    assert!(res_explicit.output.contains("2019: // l2019"));
    assert!(res_explicit.output.contains(
        "continue with `read` using `{\"path\":\"src/tiny_tail.ts\",\"offset\":2020,\"limit\":20}`"
    ));

    // Long line is truncated per-line.
    let res_long = execute_tool(&dir, &cache, "read", r#"{"path":"src/long_line.ts"}"#).await;
    assert!(!res_long.is_error, "{}", res_long.output);
    assert!(res_long.output.contains("[line truncated]"));

    // Byte-heavy file stops at the 64 KB cap and puts continuation hint last.
    let res_bytes = execute_tool(&dir, &cache, "read", r#"{"path":"src/byte_heavy.ts"}"#).await;
    assert!(!res_bytes.is_error, "{}", res_bytes.output);
    assert!(res_bytes.output.contains("64 KB cap"));
    let last_line = res_bytes
        .output
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap();
    assert!(
        last_line.contains("continue with `read` using") && last_line.contains("\"offset\":"),
        "expected continuation hint on last line, got: {last_line}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_path_targets_cover_files_dirs_ranges_and_misses() {
    let dir = init_temp_repo("read_def_path_only");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub struct Widget {\n    pub id: u32,\n}\n\npub fn make_widget() -> Widget {\n    Widget { id: 1 }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/styles.css"), ".widget { color: red; }\n").unwrap();
    std::fs::write(dir.join("src/empty.txt"), "").unwrap();
    std::fs::write(dir.join("src/blob.bin"), [0xffu8, 0xfe, 0x00, 0x41]).unwrap();
    std::fs::create_dir_all(dir.join("src/empty_dir")).unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // 1. Whole-file read returns line-numbered source.
    let file_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/lib.rs"}"#).await;
    assert!(!file_res.is_error, "{}", file_res.output);
    assert!(file_res.output.contains("1: pub struct Widget"));
    assert!(file_res.output.contains("make_widget"));
    assert!(file_res.touched_files.is_empty());

    // 2. `offset` and `limit` select a line range.
    let range_res = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path": "src/lib.rs", "offset": 5, "limit": 3}"#,
    )
    .await;
    assert!(!range_res.is_error, "{}", range_res.output);
    assert!(range_res.output.contains("5: pub fn make_widget"));
    assert!(range_res.output.contains("6:     Widget { id: 1 }"));
    assert!(!range_res.output.contains("1: pub struct Widget"));

    // 3. Non-indexed CSS file also reads directly.
    let css_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/styles.css"}"#).await;
    assert!(!css_res.is_error, "{}", css_res.output);
    assert!(css_res.output.contains(".widget { color: red; }"));

    // 4. Directory reads are refused with a pointer to `list`.
    let dir_res = execute_tool(&dir, &cache, "read", r#"{"path": "src"}"#).await;
    assert!(dir_res.is_error, "{}", dir_res.output);
    assert!(
        dir_res.output.contains("`read` only reads files"),
        "got: {}",
        dir_res.output
    );
    assert!(dir_res.output.contains("`list`"), "got: {}", dir_res.output);

    // 5. Empty files, past-EOF offsets, and binary files get explicit feedback.
    let empty_file = execute_tool(&dir, &cache, "read", r#"{"path": "src/empty.txt"}"#).await;
    assert!(!empty_file.is_error, "{}", empty_file.output);
    assert!(
        empty_file.output.contains("File `src/empty.txt` is empty"),
        "got: {}",
        empty_file.output
    );

    let past_eof = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path": "src/lib.rs", "offset": 999}"#,
    )
    .await;
    assert!(!past_eof.is_error, "{}", past_eof.output);
    assert!(
        past_eof
            .output
            .contains("Offset 999 is past end of file `src/lib.rs`"),
        "got: {}",
        past_eof.output
    );
    assert!(
        past_eof.output.contains("7 lines"),
        "got: {}",
        past_eof.output
    );

    let binary = execute_tool(&dir, &cache, "read", r#"{"path": "src/blob.bin"}"#).await;
    assert!(!binary.is_error, "{}", binary.output);
    assert!(
        binary
            .output
            .contains("File `src/blob.bin` is binary or not valid UTF-8"),
        "got: {}",
        binary.output
    );
    assert!(
        binary.output.contains("Use `shell`"),
        "got: {}",
        binary.output
    );

    // 6. Missing path returns evidence instead of a hard failure.
    let missing_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/nope.rs"}"#).await;
    assert!(!missing_res.is_error, "{}", missing_res.output);
    assert!(missing_res.output.contains("not found"));

    // 7. Empty args still error cleanly.
    let empty_args = execute_tool(&dir, &cache, "read", r#"{}"#).await;
    assert!(empty_args.is_error);
    assert!(empty_args.output.contains("missing required parameter"));

    // 8. Options without a path fail with a repair hint that preserves them.
    let options_only = execute_tool(&dir, &cache, "read", r#"{"offset":5,"limit":7}"#).await;
    assert!(options_only.is_error);
    assert!(options_only.output.contains("missing required parameter"));
    assert!(options_only.output.contains("`read` requires `path`"));
    assert!(options_only.output.contains("\"offset\":5"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_tool_surface_path_suggestions_and_huge_files() {
    let dir = init_temp_repo("read_sections");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/api.ts"),
        "export function makeWidget() {\n  return 1;\n}\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("src/widgets")).unwrap();
    std::fs::write(dir.join("src/widgets/card.ts"), "export const Card = 1;\n").unwrap();
    let mut huge = String::from("{\n");
    for i in 0..12000 {
        huge.push_str(&format!("  \"key{i:05}\": \"{}\",\n", "x".repeat(85)));
    }
    huge.push_str("  \"end\": true\n}\n");
    std::fs::write(dir.join("src/huge.json"), huge).unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // Tool surface exposes one simple path-based `read` tool.
    let defs = agent::tools::tool_definitions_with_options(false);
    let names: Vec<&str> = defs
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"read"));

    // Missing paths return candidate paths.
    let path_typo = execute_tool(&dir, &cache, "read", r#"{"path":"src/apt.ts"}"#).await;
    assert!(!path_typo.is_error, "{}", path_typo.output);
    assert!(path_typo.output.contains("Did you mean:"));
    assert!(path_typo.output.contains("src/api.ts"));

    // Missing paths in `grep` suggest `grep` (with the pattern) rather than `read`.
    let grep_path_typo = execute_tool(
        &dir,
        &cache,
        "grep",
        r#"{"pattern":"greet","path":"src/apt.ts"}"#,
    )
    .await;
    assert!(grep_path_typo.is_error, "{}", grep_path_typo.output);
    assert!(
        grep_path_typo
            .output
            .contains(r#"call `grep` with `{"pattern":"greet","path":"src/api.ts"}`"#),
        "got: {}",
        grep_path_typo.output
    );
    assert!(
        !grep_path_typo.output.contains("call `read`"),
        "got: {}",
        grep_path_typo.output
    );

    // Directory typos suggest the directory rather than every file beneath it.
    let dir_typo = execute_tool(&dir, &cache, "read", r#"{"path":"src/widgts"}"#).await;
    assert!(!dir_typo.is_error, "{}", dir_typo.output);
    assert!(
        dir_typo.output.contains("Did you mean:"),
        "{}",
        dir_typo.output
    );
    assert!(
        dir_typo
            .output
            .contains("call `list` with `{\"path\":\"src/widgets\"}` (directory)"),
        "got: {}",
        dir_typo.output
    );
    assert!(
        !dir_typo.output.contains("src/widgets/card.ts"),
        "got: {}",
        dir_typo.output
    );

    // Unrelated typos do not emit noisy suggestions, and `~` gets a targeted explanation.
    let unrelated = execute_tool(&dir, &cache, "read", r#"{"path":"zzzz"}"#).await;
    assert!(!unrelated.is_error, "{}", unrelated.output);
    assert!(
        !unrelated.output.contains("Did you mean:"),
        "{}",
        unrelated.output
    );
    assert!(unrelated.output.contains("Use `list`"));
    assert!(unrelated.output.contains("`glob`/`grep`"));

    let tilde = execute_tool(&dir, &cache, "read", r#"{"path":"~"}"#).await;
    assert!(!tilde.is_error, "{}", tilde.output);
    assert!(
        tilde.output.contains("`~` is not expanded"),
        "got: {}",
        tilde.output
    );

    // Files above the 1 MiB index limit are truncated with a grep/range nudge.
    let huge_res = execute_tool(&dir, &cache, "read", r#"{"path":"src/huge.json"}"#).await;
    assert!(!huge_res.is_error, "{}", huge_res.output);
    assert!(huge_res.output.contains("byte index limit"));
    assert!(huge_res.output.contains("Use `grep`"));
    assert!(huge_res.output.contains("continue with `read` using"));
    assert!(huge_res.output.contains("\"offset\":"));
    assert!(huge_res.output.len() < 200_000);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn list_tool_lists_dirs_respects_ignores_and_handles_errors() {
    let dir = init_temp_repo("list_tool");
    std::fs::create_dir_all(dir.join("src/widgets")).unwrap();
    std::fs::create_dir_all(dir.join("src/empty_dir")).unwrap();
    std::fs::create_dir_all(dir.join("src/ignored_dir")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn x() {}\n").unwrap();
    std::fs::write(dir.join("src/widgets/card.ts"), "export const Card = 1;\n").unwrap();
    std::fs::write(dir.join("src/secret.txt"), "hidden\n").unwrap();
    std::fs::write(dir.join("src/ignored.txt"), "ignored\n").unwrap();
    std::fs::write(dir.join("src/ignored_dir/nested.txt"), "nested\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "ignored.txt\nignored_dir/\n").unwrap();
    std::fs::write(dir.join(".topoagentignore"), "secret.txt\n").unwrap();
    std::fs::create_dir_all(dir.join("many")).unwrap();
    for i in 1..=5 {
        std::fs::write(dir.join(format!("many/f{i}.txt")), "x\n").unwrap();
    }
    commit_all(&dir, "init");

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // Default path lists the repository root, skipping `.git`.
    let root_res = execute_tool(&dir, &cache, "list", r#"{}"#).await;
    assert!(!root_res.is_error, "{}", root_res.output);
    assert!(root_res.output.contains("src/"), "{}", root_res.output);
    assert!(!root_res.output.contains(".git/"), "{}", root_res.output);

    // Directories end with `/`, entries are sorted, and ignores are respected.
    let src_res = execute_tool(&dir, &cache, "list", r#"{"path":"src"}"#).await;
    assert!(!src_res.is_error, "{}", src_res.output);
    let entries: Vec<&str> = src_res.output.lines().collect();
    assert_eq!(
        entries,
        vec!["empty_dir/", "lib.rs", "widgets/"],
        "got: {}",
        src_res.output
    );
    assert!(!src_res.output.contains("secret.txt"));
    assert!(!src_res.output.contains("ignored.txt"));

    // `include_ignored` surfaces gitignored entries but still hides `.topoagentignore`.
    let ignored_res = execute_tool(
        &dir,
        &cache,
        "list",
        r#"{"path":"src","include_ignored":true}"#,
    )
    .await;
    assert!(!ignored_res.is_error, "{}", ignored_res.output);
    assert!(
        ignored_res.output.contains("ignored.txt"),
        "{}",
        ignored_res.output
    );
    assert!(
        ignored_res.output.contains("ignored_dir/"),
        "{}",
        ignored_res.output
    );
    assert!(
        !ignored_res.output.contains("secret.txt"),
        "{}",
        ignored_res.output
    );

    // An explicit path to a gitignored directory is listed without `include_ignored`.
    let ignored_dir_res = execute_tool(&dir, &cache, "list", r#"{"path":"src/ignored_dir"}"#).await;
    assert!(!ignored_dir_res.is_error, "{}", ignored_dir_res.output);
    assert!(
        ignored_dir_res.output.contains("nested.txt"),
        "{}",
        ignored_dir_res.output
    );

    // Empty directories get explicit feedback.
    let empty_res = execute_tool(&dir, &cache, "list", r#"{"path":"src/empty_dir"}"#).await;
    assert!(!empty_res.is_error, "{}", empty_res.output);
    assert_eq!(empty_res.output, "Directory `src/empty_dir` is empty.");

    // Listing a file fails and points to `read`.
    let file_res = execute_tool(&dir, &cache, "list", r#"{"path":"src/lib.rs"}"#).await;
    assert!(file_res.is_error, "{}", file_res.output);
    assert!(
        file_res.output.contains("`list` only lists directories"),
        "got: {}",
        file_res.output
    );
    assert!(
        file_res.output.contains("`read`"),
        "got: {}",
        file_res.output
    );

    // Missing paths get tool-appropriate suggestions.
    let typo_res = execute_tool(&dir, &cache, "list", r#"{"path":"src/widgts"}"#).await;
    assert!(!typo_res.is_error, "{}", typo_res.output);
    assert!(
        typo_res
            .output
            .contains("call `list` with `{\"path\":\"src/widgets\"}` (directory)"),
        "got: {}",
        typo_res.output
    );

    // `limit` bounds output with a truncation footer.
    let capped_res = execute_tool(&dir, &cache, "list", r#"{"path":"many","limit":2}"#).await;
    assert!(!capped_res.is_error, "{}", capped_res.output);
    assert!(
        capped_res.output.starts_with("f1.txt\nf2.txt"),
        "{}",
        capped_res.output
    );
    assert!(
        capped_res
            .output
            .contains("[truncated: showing first 2 of 5 entries"),
        "got: {}",
        capped_res.output
    );

    // Agent-hidden paths are rejected outright.
    let hidden_res = execute_tool(&dir, &cache, "list", r#"{"path":"src/secret.txt"}"#).await;
    assert!(hidden_res.is_error, "{}", hidden_res.output);
    assert!(hidden_res.output.contains(".topoagentignore"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_providers_crud_and_none_state() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::temp_dir().join(format!("topo_code_search_{}_{id}", std::process::id()));
    let db_path = db_dir.join("topo-code.db");
    let _ = std::fs::remove_dir_all(&db_dir);

    let store = Store::open(&db_path).unwrap();

    // Fresh store defaults to None for both Model Provider and Search Provider
    assert!(store.list_model_providers().unwrap().is_empty());
    assert!(store.list_search_providers().unwrap().is_empty());
    assert!(store.resolve_active_search_provider().unwrap().is_none());

    // Unsupported providers are rejected.
    let err = store
        .upsert_search_provider(agent::UpsertSearchProviderInput {
            id: None,
            name: "Unsupported".to_string(),
            provider: "unsupported".to_string(),
            api_key: Some("unsupported-secret-1234567890".to_string()),
            clear_api_key: None,
            base_url: None,
            config: None,
            activate: None,
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("unsupported search provider"),
        "unexpected error: {err}"
    );

    // Create a search provider without activating -> still None active
    let s1 = store
        .upsert_search_provider(agent::UpsertSearchProviderInput {
            id: None,
            name: "Exa".to_string(),
            provider: "exa".to_string(),
            api_key: Some("exa-secret-1234567890".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(agent::SearchProviderConfig {
                mode: Some("fast".to_string()),
                max_results: Some(5),
                model: None,
            }),
            activate: None,
        })
        .unwrap();
    assert!(!s1.is_active);
    assert!(s1.has_api_key);
    assert_eq!(s1.api_key_preview.as_deref(), Some("exa-se...7890"));
    assert!(store.resolve_active_search_provider().unwrap().is_none());

    // Activate it -> resolves cleanly
    let activated = store.activate_search_provider(&s1.id).unwrap();
    assert!(activated.is_active);
    let resolved = store.resolve_active_search_provider().unwrap().unwrap();
    assert_eq!(resolved.provider, "exa");
    assert_eq!(resolved.api_key, "exa-secret-1234567890");
    assert_eq!(resolved.base_url, "https://api.exa.ai");

    // Deactivate -> returns to None
    store.deactivate_search_providers().unwrap();
    assert!(store.resolve_active_search_provider().unwrap().is_none());

    // Also verify model providers can be deactivated to None
    let p1 = store
        .upsert_model_provider(UpsertModelProviderInput {
            id: None,
            name: "Personal".to_string(),
            provider: Some("openrouter".to_string()),
            api_key: Some("sk-or-v1-test-key-9999".to_string()),
            clear_api_key: None,
            base_url: None,
            default_model: None,
            activate: Some(true),
        })
        .unwrap();
    assert!(p1.is_active);
    store.deactivate_model_providers().unwrap();
    assert!(
        store
            .list_model_providers()
            .unwrap()
            .iter()
            .all(|p| !p.is_active)
    );

    assert!(store.delete_search_provider(&s1.id).unwrap());
    assert!(store.list_search_providers().unwrap().is_empty());

    // OpenRouter search provider resolves with default OpenRouter base URL
    let s_or = store
        .upsert_search_provider(agent::UpsertSearchProviderInput {
            id: None,
            name: "OpenRouter Search".to_string(),
            provider: "openrouter".to_string(),
            api_key: Some("sk-or-v1-search-key-1234".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(agent::SearchProviderConfig {
                mode: Some("deep".to_string()),
                max_results: Some(5),
                model: Some("openai/gpt-4o-mini".to_string()),
            }),
            activate: Some(true),
        })
        .unwrap();
    assert!(s_or.is_active);
    let resolved_or = store.resolve_active_search_provider().unwrap().unwrap();
    assert_eq!(resolved_or.provider, "openrouter");
    assert_eq!(resolved_or.base_url, "https://openrouter.ai/api/v1");
    assert_eq!(
        resolved_or.config.model.as_deref(),
        Some("openai/gpt-4o-mini")
    );

    // TinyFish search provider resolves with default TinyFish Search base URL
    let s_tf = store
        .upsert_search_provider(agent::UpsertSearchProviderInput {
            id: None,
            name: "TinyFish Search".to_string(),
            provider: "tinyfish".to_string(),
            api_key: Some("tf-search-key-1234".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(agent::SearchProviderConfig {
                mode: Some("fast".to_string()),
                max_results: Some(5),
                model: None,
            }),
            activate: Some(true),
        })
        .unwrap();
    assert!(s_tf.is_active);
    let resolved_tf = store.resolve_active_search_provider().unwrap().unwrap();
    assert_eq!(resolved_tf.provider, "tinyfish");
    assert_eq!(resolved_tf.base_url, "https://api.search.tinyfish.ai");

    let _ = std::fs::remove_dir_all(&db_dir);
}

#[tokio::test]
async fn edit_followed_immediately_by_review_changes_and_grep_sees_edit() {
    let dir = init_temp_repo("freshness_barrier");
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

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    // Warm the snapshot, but there is no watcher in this test: only the freshness barrier can
    // make the edits visible to the very next snapshot-backed tool call.
    execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;

    let edit_api = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/api.ts","old_string":"export function greet(name: string): string {\n  return `hi ${name}`;\n}","new_string":"export function greet(name: string): string {\n  return `hi ${name}`;\n}\nexport function farewell(name: string): string {\n  return `bye ${name}`;\n}"}"#,
    )
    .await;
    assert!(!edit_api.is_error, "{}", edit_api.output);

    let review = execute_tool(&dir, &cache, "review_changes", r#"{}"#).await;
    assert!(!review.is_error, "{}", review.output);
    assert!(review.output.contains("farewell"), "{}", review.output);
    assert!(review.output.contains("System Delta"), "{}", review.output);

    let edit_import = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/caller.ts","old_string":"import { greet } from './api';","new_string":"import { greet, farewell } from './api';"}"#,
    )
    .await;
    assert!(!edit_import.is_error, "{}", edit_import.output);
    let edit_caller = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/caller.ts","old_string":"return greet('world');","new_string":"return `${greet('world')} ${farewell('world')}`;"}"#,
    )
    .await;
    assert!(!edit_caller.is_error, "{}", edit_caller.output);

    let grep = execute_tool(&dir, &cache, "grep", r#"{"pattern":"\\bfarewell\\b"}"#).await;
    assert!(!grep.is_error, "{}", grep.output);
    assert!(grep.output.contains("def"), "{}", grep.output);
    assert!(grep.output.contains("farewell"), "{}", grep.output);
    assert!(grep.output.contains("src/api.ts"), "{}", grep.output);
    assert!(grep.output.contains("src/caller.ts"), "{}", grep.output);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_definitions_include_review_changes() {
    let tools = agent::tools::tool_definitions_with_options(false);
    let def = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("review_changes"))
        .expect("review_changes tool should be always available");
    let description = def["function"]["description"].as_str().unwrap();
    assert!(description.contains("commit message"));
    assert!(description.contains("structural summary"));
    let symbol_description = def["function"]["parameters"]["properties"]["symbol"]["description"]
        .as_str()
        .unwrap();
    assert!(symbol_description.contains("`n1`"));
    let props = def["function"]["parameters"]["properties"]
        .as_object()
        .unwrap();
    assert!(props.contains_key("symbol"));
}

#[test]
fn grep_and_glob_descriptions_explain_path_filter_semantics() {
    let tools = agent::tools::tool_definitions_with_options(false);
    let defs = tools.as_array().unwrap();
    let tool = |name: &str| {
        defs.iter()
            .find(|v| v["function"]["name"].as_str() == Some(name))
            .unwrap()
    };

    let grep = tool("grep");
    let include = grep["function"]["parameters"]["properties"]["include"]["description"]
        .as_str()
        .unwrap();
    assert!(include.contains("without `/`"), "{include}");
    assert!(include.contains("path-relative path"), "{include}");
    assert!(include.contains("repo-relative path"), "{include}");
    assert!(
        include.contains("anchors to the repository root"),
        "{include}"
    );

    let glob = tool("glob");
    let pattern = glob["function"]["parameters"]["properties"]["pattern"]["description"]
        .as_str()
        .unwrap();
    assert!(pattern.contains("has no `/`"), "{pattern}");
    assert!(pattern.contains("`**`"), "{pattern}");
    assert!(
        pattern.contains("anchors to the repository root"),
        "{pattern}"
    );
}

#[tokio::test]
async fn review_changes_returns_manifest_and_symbol_detail() {
    let dir = init_temp_repo("review_changes");
    std::fs::write(
        dir.join("src/api.ts"),
        "export function greet(name: string): string {\n  return `hi ${name}`;\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/ui.ts"),
        "import { greet } from './api';\nexport function render() {\n  return greet('world');\n}\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    // Change the public signature of `greet` while `ui.ts` remains an unchanged caller, and add
    // `farewell`. `review_changes` still renders the manifest boundary warning.
    std::fs::write(
        dir.join("src/api.ts"),
        "export function greet(name: string, excited: boolean): string {\n  return excited ? `HI ${name}!` : `hi ${name}`;\n}\nexport function farewell(name: string): string {\n  return `bye ${name}`;\n}\n",
    )
    .unwrap();

    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    let res = execute_tool(&dir, &cache, "review_changes", r#"{}"#).await;
    assert!(!res.is_error, "unexpected error: {}", res.output);
    assert!(res.output.contains("# System Delta (HEAD..working-tree)"));
    assert!(res.output.contains("greet"));
    assert!(res.output.contains("farewell"));
    assert!(res.output.contains("## Warnings"), "{}", res.output);
    assert!(res.output.contains("unchanged caller"), "{}", res.output);

    let symbol_res = execute_tool(&dir, &cache, "review_changes", r#"{"symbol":"n1"}"#).await;
    assert!(!symbol_res.is_error, "unexpected error: {}", symbol_res.output);
    assert!(symbol_res.output.contains("Symbol:"));
    assert!(symbol_res.output.contains("--- "));

    let bad_node = execute_tool(
        &dir,
        &cache,
        "review_changes",
        r#"{"symbol":"does-not-exist"}"#,
    )
    .await;
    assert!(bad_node.is_error);
    assert!(bad_node.output.contains("not found in delta"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_definitions_gate_web_search_but_not_web_fetch_on_search_provider() {
    let without_web = agent::tools::tool_definitions_with_options(false);
    let names_without: Vec<&str> = without_web
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    assert!(!names_without.contains(&"web_search"));
    assert!(names_without.contains(&"web_fetch"));

    let with_web = agent::tools::tool_definitions_with_options(true);
    let names_with: Vec<&str> = with_web
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    assert!(names_with.contains(&"web_search"));
    assert!(names_with.contains(&"web_fetch"));

    let web_fetch_def = with_web
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("web_fetch"))
        .unwrap();
    assert!(web_fetch_def["function"]["parameters"]["properties"]["query"].is_object());
    assert!(web_fetch_def["function"]["parameters"]["properties"]["json_path"].is_object());
    let req = web_fetch_def["function"]["parameters"]["required"]
        .as_array()
        .unwrap();
    assert_eq!(req.len(), 1);
    assert_eq!(req[0].as_str(), Some("url"));
}

#[test]
fn read_tool_schema_requires_path() {
    let tools = agent::tools::tool_definitions_with_options(false);
    let arr = tools.as_array().unwrap();
    let read = arr
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("read"))
        .unwrap();
    let params = &read["function"]["parameters"];
    assert_eq!(
        params["required"].as_array().unwrap(),
        &vec![serde_json::json!("path")]
    );
    let props = params["properties"].as_object().unwrap();
    assert!(props.contains_key("path"));
    assert!(props.contains_key("offset"));
    assert!(props.contains_key("limit"));

    let list = arr
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("list"))
        .unwrap();
    let list_params = &list["function"]["parameters"];
    assert!(!list_params.as_object().unwrap().contains_key("required"));
    let list_props = list_params["properties"].as_object().unwrap();
    assert!(list_props.contains_key("path"));
    assert!(list_props.contains_key("include_ignored"));
    assert!(list_props.contains_key("limit"));
}

#[test]
fn edit_tool_schema_preserves_declared_property_order() {
    // Some providers/models are sensitive to the order properties are declared
    // in the JSON schema for tool calls. serde_json must preserve insertion order
    // (enabled via the `preserve_order` feature) so `edit` advertises its fields
    // in the declared order: path, old_string, new_string, replace_all.
    let tools = agent::tools::tool_definitions_with_options(false);
    let edit = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("edit"))
        .unwrap();
    let serialized = serde_json::to_string(edit).unwrap();
    let path_pos = serialized.find("\"path\"").unwrap();
    let old_pos = serialized.find("\"old_string\"").unwrap();
    let new_pos = serialized.find("\"new_string\"").unwrap();
    let replace_pos = serialized.find("\"replace_all\"").unwrap();
    assert!(
        path_pos < old_pos && old_pos < new_pos && new_pos < replace_pos,
        "edit tool properties were serialized out of order: {serialized}"
    );
    let required: Vec<&str> = edit["function"]["parameters"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(required, vec!["path", "old_string", "new_string"]);
}

#[tokio::test]
async fn grep_and_glob_emit_clear_truncation_footers_when_capped() {
    let dir = init_temp_repo("trunc_footers");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    for i in 0..6 {
        std::fs::write(
            dir.join(format!("file_{i}.txt")),
            "needle_match line 1\nneedle_match line 2\n",
        )
        .unwrap();
    }

    // Exact match at limit=12 should NOT be marked truncated
    let grep_exact = execute_tool(
        &dir,
        &cache,
        "grep",
        r#"{"pattern":"needle_match","limit":12}"#,
    )
    .await;
    assert!(!grep_exact.is_error, "{}", grep_exact.output);
    assert!(!grep_exact.output.contains("[truncated:"));

    // Lower limit=5 SHOULD emit clear truncation footer
    let grep_capped = execute_tool(
        &dir,
        &cache,
        "grep",
        r#"{"pattern":"needle_match","limit":5}"#,
    )
    .await;
    assert!(!grep_capped.is_error, "{}", grep_capped.output);
    assert!(
        grep_capped
            .output
            .contains("[truncated: limit reached;")
    );

    // Glob with limit=3 out of 6 matched files SHOULD emit truncation footer
    let glob_capped = execute_tool(
        &dir,
        &cache,
        "glob",
        r#"{"pattern":"file_*.txt","limit":3}"#,
    )
    .await;
    assert!(!glob_capped.is_error, "{}", glob_capped.output);
    assert!(
        glob_capped
            .output
            .contains("[truncated: showing 3 of 6 matched files;")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn grep_description_mentions_definitions_and_references() {
    let tools = agent::tools::tool_definitions_with_options(true);
    let defs = tools.as_array().unwrap();
    let grep = defs
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("grep"))
        .unwrap();
    let description = grep["function"]["description"].as_str().unwrap();
    assert!(description.contains("definitions"));
    assert!(description.contains("references"));
}

#[tokio::test]
async fn grep_cold_cache_returns_raw_output_and_stays_cold() {
    let dir = init_temp_repo("grep_cold");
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
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    let res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"\\bgreet\\b"}"#).await;
    assert!(!res.is_error, "{}", res.output);
    assert!(!res.output.contains("│ def"), "{}", res.output);
    assert!(!res.output.contains("│ ref"), "{}", res.output);
    assert!(
        res.output.contains("src/api.ts:1: export function greet"),
        "{}",
        res.output
    );
    assert!(
        res.output
            .contains("src/caller.ts:3: return greet('world');"),
        "{}",
        res.output
    );

    let guard = cache.lock().unwrap();
    assert!(!guard.is_warm(&dir));
    assert!(guard.get_cached_index(&dir).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn grep_after_agent_edit_sees_fresh_annotations_without_watcher_debounce() {
    let dir = init_temp_repo("grep_fresh_edit");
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
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    // Warm the snapshot first; there is no filesystem watcher in this test.
    let warm = execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;
    assert!(!warm.is_error, "{}", warm.output);

    let edit_api = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/api.ts","old_string":"export function greet","new_string":"export function salute"}"#,
    )
    .await;
    assert!(!edit_api.is_error, "{}", edit_api.output);
    let edit_caller = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/caller.ts","old_string":"greet","new_string":"salute","replace_all":true}"#,
    )
    .await;
    assert!(!edit_caller.is_error, "{}", edit_caller.output);

    let res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"\\bsalute\\b"}"#).await;
    assert!(!res.is_error, "{}", res.output);
    assert!(
        res.output.contains("def: fn salute (src/api.ts:1-3)"),
        "{}",
        res.output
    );
    assert!(
        res.output
            .contains("src/caller.ts:3: return salute('world');  │ call · in fn run"),
        "{}",
        res.output
    );
    assert!(
        res.output.contains("│ def"),
        "{}",
        res.output
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn grep_enriches_code_hits_and_leaves_docs_and_ignored_plain() {
    let dir = init_temp_repo("grep_docs_ignored");
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join(".gitignore"), "ignored.ts\n").unwrap();
    std::fs::write(
        dir.join("docs/design.md"),
        "# Design\ngreet is a no-op when idle\n",
    )
    .unwrap();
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
    std::fs::write(
        dir.join("ignored.ts"),
        "export function greet() { return 0; }\n",
    )
    .unwrap();
    commit_all(&dir, "init");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;

    let res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"\\bgreet\\b"}"#).await;
    assert!(!res.is_error, "{}", res.output);
    assert!(
        res.output.contains("def: fn greet (src/api.ts:1-3)"),
        "{}",
        res.output
    );
    assert!(
        res.output.contains("│ def"),
        "{}",
        res.output
    );
    assert!(
        res.output
            .contains("src/caller.ts:3: return greet('world');  │ call · in fn run"),
        "{}",
        res.output
    );
    assert!(
        res.output
            .contains("docs/design.md:2: greet is a no-op when idle"),
        "{}",
        res.output
    );
    assert!(!res.output.contains("ignored.ts"), "{}", res.output);

    let res_all = execute_tool(
        &dir,
        &cache,
        "grep",
        r#"{"pattern":"\\bgreet\\b","include_ignored":true}"#,
    )
    .await;
    assert!(!res_all.is_error, "{}", res_all.output);
    assert!(
        res_all
            .output
            .contains("ignored.ts:1: export function greet() { return 0; }\n"),
        "{}",
        res_all.output
    );
    assert!(
        res_all.output.contains("src/api.ts:1: export function greet(name: string): string {  │ def"),
        "{}",
        res_all.output
    );

    // A query whose hits are all outside the index keeps the uniform grep lines and header.
    let docs_only = execute_tool(&dir, &cache, "grep", r#"{"pattern":"no-op"}"#).await;
    assert!(!docs_only.is_error, "{}", docs_only.output);
    assert_eq!(
        docs_only.output,
        "grep \"no-op\" - 1 match in 1 file\n\ndocs/design.md:2: greet is a no-op when idle"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn grep_limit_footer_is_preserved_with_enriched_output() {
    let dir = init_temp_repo("grep_enriched_limit");
    let mut source = String::new();
    for i in 1..=10 {
        source.push_str(&format!("export function needle{i}() {{ return {i}; }}\n"));
    }
    std::fs::write(dir.join("src/many.ts"), source).unwrap();
    commit_all(&dir, "init");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    execute_tool(&dir, &cache, "repo_outline", r#"{}"#).await;

    let res = execute_tool(&dir, &cache, "grep", r#"{"pattern":"needle","limit":4}"#).await;
    assert!(!res.is_error, "{}", res.output);
    assert!(
        res.output
            .contains("grep \"needle\" - first 4 of 10 matches in 1 file"),
        "{}",
        res.output
    );
    assert!(
        res.output.contains(
            "[truncated: limit reached; narrow with `{\"path\":\"...\"}` or `{\"include\":\"...\"}`, or increase `{\"limit\":8}`]"
        ),
        "{}",
        res.output
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn grep_and_glob_handle_path_relative_globs_literal_separator_and_comma_lists() {
    let repo = init_temp_repo("grep_glob_path_rel");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    std::fs::create_dir_all(repo.join("crates/pkg/src/nested")).unwrap();
    std::fs::write(repo.join("crates/pkg/src/lib.rs"), "pub fn shallow() {}\n").unwrap();
    std::fs::write(
        repo.join("crates/pkg/src/nested/deep.rs"),
        "pub fn deep_fn() {}\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "fn docs\n").unwrap();
    commit_all(&repo, "init");

    // `path` + `include` works with path-relative globs and respects `*` not crossing `/`.
    let shallow_grep = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"fn ","path":"crates/pkg","include":"src/*.rs"}"#,
    )
    .await;
    assert!(!shallow_grep.is_error, "{}", shallow_grep.output);
    assert!(
        shallow_grep.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        shallow_grep.output
    );
    assert!(
        !shallow_grep
            .output
            .contains("crates/pkg/src/nested/deep.rs"),
        "{}",
        shallow_grep.output
    );

    // `**` crosses directories under `path`.
    let deep_grep = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"fn ","path":"crates/pkg","include":"src/**/*.rs"}"#,
    )
    .await;
    assert!(!deep_grep.is_error, "{}", deep_grep.output);
    assert!(
        deep_grep.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        deep_grep.output
    );
    assert!(
        deep_grep.output.contains("crates/pkg/src/nested/deep.rs"),
        "{}",
        deep_grep.output
    );

    // Comma-separated globs work in `include`.
    let comma_grep = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"fn ","include":"*.rs, *.md"}"#,
    )
    .await;
    assert!(!comma_grep.is_error, "{}", comma_grep.output);
    assert!(comma_grep.output.contains("README.md"), "{}", comma_grep.output);
    assert!(
        comma_grep.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        comma_grep.output
    );

    // `glob` shares the exact same path-relative + literal-separator semantics.
    let shallow_glob = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"src/*.rs","path":"crates/pkg"}"#,
    )
    .await;
    assert!(!shallow_glob.is_error, "{}", shallow_glob.output);
    assert!(
        shallow_glob.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        shallow_glob.output
    );
    assert!(
        !shallow_glob
            .output
            .contains("crates/pkg/src/nested/deep.rs"),
        "{}",
        shallow_glob.output
    );

    let bare_glob = execute_tool(&repo, &cache, "glob", r#"{"pattern":"*.rs"}"#).await;
    assert!(!bare_glob.is_error, "{}", bare_glob.output);
    assert!(
        bare_glob.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        bare_glob.output
    );
    assert!(
        bare_glob.output.contains("crates/pkg/src/nested/deep.rs"),
        "{}",
        bare_glob.output
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn grep_and_glob_explain_filtered_zero_matches_and_normalize_leading_slash() {
    let repo = init_temp_repo("grep_filter_diagnostics");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    std::fs::create_dir_all(repo.join("crates/pkg/src")).unwrap();
    std::fs::write(repo.join("crates/pkg/src/lib.rs"), "pub fn pkg_fn() {}\n").unwrap();
    std::fs::write(repo.join("README.md"), "docs\n").unwrap();
    commit_all(&repo, "init");

    // A slash include scoped too deeply reports that include filtered all files and shows both forms.
    let mismatched = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","path":"crates/pkg/src","include":"src/*.rs"}"#,
    )
    .await;
    assert!(!mismatched.is_error, "{}", mismatched.output);
    assert!(
        mismatched.output.starts_with(
            "grep \"pkg_fn\" - 0 matches (path: \"crates/pkg/src\", include: \"src/*.rs\")"
        ),
        "{}",
        mismatched.output
    );
    assert!(
        mismatched
            .output
            .contains("[include `src/*.rs` matched 0 of 1 file under path `crates/pkg/src`; patterns containing `/` match the path-relative path (e.g. `lib.rs`) or the repo-relative path (e.g. `crates/pkg/src/lib.rs`)]"),
        "{}",
        mismatched.output
    );

    // A bare include that matches no file reports the count without the slash-path rule.
    let bare_miss = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","path":"crates/pkg/src","include":"*.ts"}"#,
    )
    .await;
    assert!(!bare_miss.is_error, "{}", bare_miss.output);
    assert!(
        bare_miss
            .output
            .contains("[include `*.ts` matched 0 of 1 file under path `crates/pkg/src`]"),
        "{}",
        bare_miss.output
    );
    assert!(!bare_miss.output.contains("patterns containing `/`"));

    // An explicit file path excluded by include says so instead of reporting a pattern miss.
    let excluded = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","path":"crates/pkg/src/lib.rs","include":"*.ts"}"#,
    )
    .await;
    assert!(!excluded.is_error, "{}", excluded.output);
    assert!(
        excluded
            .output
            .contains("[path `crates/pkg/src/lib.rs` was excluded by include `*.ts`]"),
        "{}",
        excluded.output
    );

    // Repo-wide include misses describe repo-relative matching.
    let root_miss = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","include":"src/*.rs"}"#,
    )
    .await;
    assert!(!root_miss.is_error, "{}", root_miss.output);
    assert!(
        root_miss
            .output
            .contains("matched 0 of 2 files in the repository; patterns containing `/` match repo-relative paths (e.g. `"),
        "{}",
        root_miss.output
    );

    // A leading `/` anchors include patterns to the repository root.
    let anchored = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","path":"crates/pkg","include":"/crates/pkg/src/*.rs"}"#,
    )
    .await;
    assert!(!anchored.is_error, "{}", anchored.output);
    assert!(
        anchored.output.contains("crates/pkg/src/lib.rs:1:"),
        "{}",
        anchored.output
    );
    let path_relative_not_anchored = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pkg_fn","path":"crates/pkg","include":"/src/*.rs"}"#,
    )
    .await;
    assert!(
        !path_relative_not_anchored.is_error,
        "{}",
        path_relative_not_anchored.output
    );
    assert!(
        path_relative_not_anchored
            .output
            .contains("include `/src/*.rs` matched 0 of 1 file under path `crates/pkg`"),
        "{}",
        path_relative_not_anchored.output
    );

    // `glob` gets the same diagnostics and leading-slash anchoring.
    let glob_miss = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"src/*.rs","path":"crates/pkg/src"}"#,
    )
    .await;
    assert!(!glob_miss.is_error, "{}", glob_miss.output);
    assert!(
        glob_miss
            .output
            .contains("[pattern `src/*.rs` matched 0 of 1 file under path `crates/pkg/src`; patterns containing `/` match the path-relative path (e.g. `lib.rs`) or the repo-relative path (e.g. `crates/pkg/src/lib.rs`)]"),
        "{}",
        glob_miss.output
    );
    let glob_excluded = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"*.ts","path":"crates/pkg/src/lib.rs"}"#,
    )
    .await;
    assert!(!glob_excluded.is_error, "{}", glob_excluded.output);
    assert!(
        glob_excluded
            .output
            .contains("[path `crates/pkg/src/lib.rs` was excluded by pattern `*.ts`]"),
        "{}",
        glob_excluded.output
    );
    let anchored_glob = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"/crates/pkg/src/*.rs","path":"crates/pkg"}"#,
    )
    .await;
    assert!(!anchored_glob.is_error, "{}", anchored_glob.output);
    assert!(
        anchored_glob.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        anchored_glob.output
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn grep_skips_binary_errors_on_missing_or_ignored_explicit_path_and_supports_multiline() {
    let repo = init_temp_repo("grep_multiline_binary_paths");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    std::fs::write(repo.join(".gitignore"), "ignored.ts\nignored_dir/\n").unwrap();
    std::fs::write(
        repo.join("ignored.ts"),
        "export const secret_ignored = 1;\n",
    )
    .unwrap();
    std::fs::create_dir_all(repo.join("ignored_dir")).unwrap();
    std::fs::write(
        repo.join("ignored_dir/nested.ts"),
        "export const nested_ignored = 1;\n",
    )
    .unwrap();
    std::fs::write(repo.join("binary.dat"), b"needle_in_bin\0\x01\x02").unwrap();
    std::fs::write(
        repo.join("a_multiline.rs"),
        "pub\nfn multi_line_fn() {\n  let s = \"\\n\";\n}\n",
    )
    .unwrap();
    std::fs::write(repo.join("b_crlf.txt"), "alpha_line\r\nbeta_line\r\n").unwrap();
    let long_line = format!("{}FIND_ME_AT_TAIL{}", "x".repeat(260), "y".repeat(260));
    std::fs::write(repo.join("c_long.txt"), format!("{long_line}\n")).unwrap();
    commit_all(&repo, "init");

    // Missing path returns a clear error without warming a cold cache.
    let missing = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"multi","path":"does_not_exist"}"#,
    )
    .await;
    assert!(missing.is_error, "{}", missing.output);
    assert!(missing.output.contains("not found"), "{}", missing.output);
    assert!(!cache.lock().unwrap().is_warm(&repo));

    // Root walks skip gitignored files and explain why on a zero-match result.
    let ignored_root = execute_tool(&repo, &cache, "grep", r#"{"pattern":"secret_ignored"}"#).await;
    assert!(!ignored_root.is_error, "{}", ignored_root.output);
    assert!(
        ignored_root
            .output
            .starts_with("grep \"secret_ignored\" - 0 matches"),
        "{}",
        ignored_root.output
    );
    assert!(
        ignored_root
            .output
            .contains("gitignored files were skipped"),
        "{}",
        ignored_root.output
    );
    assert!(!ignored_root.output.contains("ignored.ts"));

    // Explicit gitignored files and directories are searched without `include_ignored`.
    let ignored_explicit = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"secret_ignored","path":"ignored.ts"}"#,
    )
    .await;
    assert!(!ignored_explicit.is_error, "{}", ignored_explicit.output);
    assert!(
        ignored_explicit.output.contains("ignored.ts:1:"),
        "{}",
        ignored_explicit.output
    );
    let ignored_dir_explicit = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"nested_ignored","path":"ignored_dir"}"#,
    )
    .await;
    assert!(
        !ignored_dir_explicit.is_error,
        "{}",
        ignored_dir_explicit.output
    );
    assert!(
        ignored_dir_explicit
            .output
            .contains("ignored_dir/nested.ts:1:"),
        "{}",
        ignored_dir_explicit.output
    );
    let ignored_allowed = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"secret_ignored","path":"ignored.ts","include_ignored":true}"#,
    )
    .await;
    assert!(!ignored_allowed.is_error, "{}", ignored_allowed.output);
    assert!(
        ignored_allowed.output.contains("ignored.ts:1:"),
        "{}",
        ignored_allowed.output
    );

    // `glob` follows the same explicit-path and zero-match hint behavior.
    let ignored_glob_root = execute_tool(&repo, &cache, "glob", r#"{"pattern":"**/*.ts"}"#).await;
    assert!(!ignored_glob_root.is_error, "{}", ignored_glob_root.output);
    assert!(
        ignored_glob_root.output.contains("No files matched."),
        "{}",
        ignored_glob_root.output
    );
    assert!(
        ignored_glob_root
            .output
            .contains("gitignored files were skipped"),
        "{}",
        ignored_glob_root.output
    );
    assert!(!ignored_glob_root.output.contains("ignored.ts"));
    let ignored_glob_file = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"ignored.ts","path":"ignored.ts"}"#,
    )
    .await;
    assert!(!ignored_glob_file.is_error, "{}", ignored_glob_file.output);
    assert!(
        ignored_glob_file.output.contains("ignored.ts"),
        "{}",
        ignored_glob_file.output
    );
    let ignored_glob_dir = execute_tool(
        &repo,
        &cache,
        "glob",
        r#"{"pattern":"*.ts","path":"ignored_dir"}"#,
    )
    .await;
    assert!(!ignored_glob_dir.is_error, "{}", ignored_glob_dir.output);
    assert!(
        ignored_glob_dir.output.contains("ignored_dir/nested.ts"),
        "{}",
        ignored_glob_dir.output
    );

    // Binary file containing `\0` is skipped.
    let bin = execute_tool(&repo, &cache, "grep", r#"{"pattern":"needle_in_bin"}"#).await;
    assert!(!bin.is_error, "{}", bin.output);
    assert_eq!(
        bin.output,
        "grep \"needle_in_bin\" - 0 matches\n\n[gitignored files were skipped; pass `{\"include_ignored\":true}` or target an ignored file/directory with `path` to include them]"
    );

    // Zero-match output includes active filters.
    let filtered_miss = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle_in_bin","include":"*.rs","literal":true}"#,
    )
    .await;
    assert!(!filtered_miss.is_error, "{}", filtered_miss.output);
    assert_eq!(
        filtered_miss.output,
        "grep \"needle_in_bin\" - 0 matches (include: \"*.rs\", literal: true)\n\n[gitignored files were skipped; pass `{\"include_ignored\":true}` or target an ignored file/directory with `path` to include them]"
    );

    // Multiline regex matches across `\n`.
    let multi = execute_tool(&repo, &cache, "grep", r#"{"pattern":"pub\\s*\\n\\s*fn"}"#).await;
    assert!(!multi.is_error, "{}", multi.output);
    assert!(
        multi.output.contains("a_multiline.rs:1: pub"),
        "{}",
        multi.output
    );

    // Literal multiline matches CRLF too.
    let crlf_multi = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"alpha_line\nbeta_line","literal":true}"#,
    )
    .await;
    assert!(!crlf_multi.is_error, "{}", crlf_multi.output);
    assert!(
        crlf_multi.output.contains("b_crlf.txt:1: alpha_line"),
        "{}",
        crlf_multi.output
    );

    // Escaped `\\n` matches literal `\n` characters on a single line.
    let escaped_slash_n =
        execute_tool(&repo, &cache, "grep", r#"{"pattern":"\\\\n"}"#).await;
    assert!(!escaped_slash_n.is_error, "{}", escaped_slash_n.output);
    assert!(
        escaped_slash_n.output.contains("a_multiline.rs:3:"),
        "{}",
        escaped_slash_n.output
    );

    // Long line preview centers around the match and shows `...`.
    let long_hit = execute_tool(&repo, &cache, "grep", r#"{"pattern":"FIND_ME_AT_TAIL"}"#).await;
    assert!(!long_hit.is_error, "{}", long_hit.output);
    assert!(
        long_hit.output.contains("FIND_ME_AT_TAIL"),
        "{}",
        long_hit.output
    );
    assert!(long_hit.output.contains("..."), "{}", long_hit.output);

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn grep_and_glob_dynamic_limit_footer_and_sorted_order() {
    let repo = init_temp_repo("grep_dynamic_limit_sorted");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    let mut lines = String::new();
    for i in 1..=250 {
        lines.push_str(&format!("row_{i:03} needle\n"));
    }
    std::fs::write(repo.join("b_file.txt"), &lines).unwrap();
    std::fs::write(repo.join("a_file.txt"), "row_000 needle\n").unwrap();
    commit_all(&repo, "init");

    // Sorted traversal puts `a_file.txt` before `b_file.txt`, and `limit=200` suggests `400`.
    let res_200 = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"needle","limit":200}"#,
    )
    .await;
    assert!(!res_200.is_error, "{}", res_200.output);
    let first_hit = res_200
        .output
        .lines()
        .skip(2)
        .find(|l| l.contains("needle"))
        .unwrap();
    assert!(first_hit.starts_with("a_file.txt:1:"), "{first_hit}");
    assert!(
        res_200.output.contains(r#"or increase `{"limit":400}`"#),
        "{}",
        res_200.output
    );

    // At MAX_SEARCH_LIMIT (2000), footer must not suggest increasing limit.
    let mut big = String::new();
    for i in 1..=2005 {
        big.push_str(&format!("many_{i:04}\n"));
    }
    std::fs::write(repo.join("many.txt"), big).unwrap();
    let res_2000 = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"many_","limit":2000}"#,
    )
    .await;
    assert!(!res_2000.is_error, "{}", res_2000.output);
    assert!(
        res_2000
            .output
            .contains("[truncated: limit reached;"),
        "{}",
        res_2000.output
    );
    assert!(
        !res_2000.output.contains("or increase"),
        "{}",
        res_2000.output
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn grep_validates_inputs_handles_trailing_slash_include_and_gates_dot_git() {
    let repo = init_temp_repo("grep_dot_git_trailing_slash_validation");
    let cache = Mutex::new(analysis_cache::RepoIndexCache::new());

    std::fs::create_dir_all(repo.join("crates/pkg/src")).unwrap();
    std::fs::write(repo.join("crates/pkg/src/lib.rs"), "pub fn pkg_fn() {}\n").unwrap();
    std::fs::write(repo.join("root.rs"), "pub fn root_fn() {}\n").unwrap();
    commit_all(&repo, "init");

    // `.git` path is rejected unless `include_ignored` is true.
    let git_denied = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"HEAD","path":".git"}"#,
    )
    .await;
    assert!(git_denied.is_error, "{}", git_denied.output);
    assert!(
        git_denied.output.contains("include_ignored"),
        "{}",
        git_denied.output
    );

    let git_allowed = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"refs/heads","path":".git","include_ignored":true}"#,
    )
    .await;
    assert!(!git_allowed.is_error, "{}", git_allowed.output);
    assert!(
        git_allowed.output.contains(".git/HEAD:"),
        "{}",
        git_allowed.output
    );

    // Trailing `/` in `include` matches files under that directory.
    let trailing_slash = execute_tool(
        &repo,
        &cache,
        "grep",
        r#"{"pattern":"pub fn","include":"crates/pkg/"}"#,
    )
    .await;
    assert!(!trailing_slash.is_error, "{}", trailing_slash.output);
    assert!(
        trailing_slash.output.contains("crates/pkg/src/lib.rs"),
        "{}",
        trailing_slash.output
    );
    assert!(
        !trailing_slash.output.contains("root.rs"),
        "{}",
        trailing_slash.output
    );

    // Out-of-range `limit` and empty `pattern` return errors rather than clamping or matching all lines.
    for bad_args in [
        r#"{"pattern":"pub fn","limit":0}"#,
        r#"{"pattern":"pub fn","limit":2001}"#,
        r#"{"pattern":"pub fn","limit":-1}"#,
        r#"{"pattern":""}"#,
    ] {
        let bad = execute_tool(&repo, &cache, "grep", bad_args).await;
        assert!(bad.is_error, "expected error for {bad_args}: {}", bad.output);
    }

    // `limit: 1` reports exact total count in truncation header and footer.
    let one = execute_tool(&repo, &cache, "grep", r#"{"pattern":"pub fn","limit":1}"#).await;
    assert!(!one.is_error, "{}", one.output);
    assert!(
        one.output
            .contains("grep \"pub fn\" - first 1 of 2 matches in 2 files"),
        "{}",
        one.output
    );
    assert!(
        one.output
            .contains("[truncated: limit reached;"),
        "{}",
        one.output
    );

    // Unescaped regex metacharacters without `literal: true` hint at `{"literal":true}`.
    let bad_regex = execute_tool(&repo, &cache, "grep", r#"{"pattern":"pkg_fn("}"#).await;
    assert!(bad_regex.is_error, "{}", bad_regex.output);
    assert!(
        bad_regex.output.contains(r#"{"literal":true}"#),
        "{}",
        bad_regex.output
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn recent_models_persist_per_scenario_most_recent_first() {
    let dir = std::env::temp_dir().join(format!("topo_recent_models_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("test.db");

    {
        let store = Store::open(&db_path).unwrap();
        assert!(store.get_recent_models("chat").unwrap().is_empty());
        assert!(store.get_recent_models("summary").unwrap().is_empty());

        store.record_recent_model("chat", "model-a").unwrap();
        store.record_recent_model("chat", "model-b").unwrap();
        store.record_recent_model("chat", "model-a").unwrap(); // moves to front
        store.record_recent_model("chat", "   ").unwrap(); // ignored
        store.record_recent_model("summary", "model-c").unwrap();

        assert_eq!(
            store.get_recent_models("chat").unwrap(),
            vec!["model-a".to_string(), "model-b".to_string()]
        );
        assert_eq!(
            store.get_recent_models("summary").unwrap(),
            vec!["model-c".to_string()]
        );

        // Cap enforcement
        for i in 0..(agent::store::MAX_RECENT_MODELS + 5) {
            store
                .record_recent_model("search", &format!("search-{i}"))
                .unwrap();
        }
        let search_recent = store.get_recent_models("search").unwrap();
        assert_eq!(search_recent.len(), agent::store::MAX_RECENT_MODELS);
        assert_eq!(
            search_recent[0],
            format!("search-{}", agent::store::MAX_RECENT_MODELS + 4)
        );
    }

    // Reopen to verify persistence across restarts
    let store = Store::open(&db_path).unwrap();
    assert_eq!(
        store.get_recent_models("chat").unwrap(),
        vec!["model-a".to_string(), "model-b".to_string()]
    );
    assert_eq!(
        store.get_recent_models("summary").unwrap(),
        vec!["model-c".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
