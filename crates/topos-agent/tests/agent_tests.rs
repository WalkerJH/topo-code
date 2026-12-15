use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use topos_agent::OutputArtifacts;
use topos_agent::checkpoint::{create_checkpoint, revert_checkpoint};
use topos_agent::store::{ToposStore, UpsertModelProviderInput};
use topos_agent::tools::{execute_tool, execute_tool_with_artifacts};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

fn init_temp_repo(prefix: &str) -> PathBuf {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("topos_agent_{prefix}_{}_{id}", std::process::id()));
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

fn saved_path_from_output(output: &str) -> PathBuf {
    let marker = "saved to \"";
    let start = output
        .find(marker)
        .expect("output should mention saved path")
        + marker.len();
    let end = output[start..]
        .find('"')
        .map(|offset| start + offset)
        .expect("saved path should be quoted");
    PathBuf::from(&output[start..end])
}

#[tokio::test]
async fn edit_and_write_results_contain_only_standard_output() {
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

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    let edit_res = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/api.ts","old_string":"greet(name: string): string","new_string":"greet(name: string, excited: boolean): string"}"#,
    )
    .await;
    assert!(!edit_res.is_error, "unexpected error: {}", edit_res.output);
    assert_eq!(edit_res.output, "Edited src/api.ts (1 replacement).");
    assert!(!edit_res.output.contains("boundary"));
    assert!(!edit_res.output.contains("System Delta"));
    assert!(!edit_res.output.contains("<edit_impact>"));
    assert!(!edit_res.output.contains("<boundary_warning>"));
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
    assert!(!write_res.output.contains("boundary"));
    assert!(!write_res.output.contains("System Delta"));
    assert!(!write_res.output.contains("<edit_impact>"));
    assert!(!write_res.output.contains("<boundary_warning>"));
    assert_eq!(write_res.touched_files, vec!["src/new.ts".to_string()]);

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
    assert_eq!(edit_res.output, "Edited src/math.ts (1 replacement).");
    assert_eq!(edit_res.touched_files, vec!["src/math.ts".to_string()]);

    // Multi-hunk edit: atomic rollback on error, then atomic apply on success
    let bad_multi = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/math.ts","edits":[{"old_string":"a + b + 0","new_string":"a + b + 1"},{"old_string":"DOES_NOT_EXIST","new_string":"x"}]}"#,
    )
    .await;
    assert!(bad_multi.is_error);
    assert!(
        std::fs::read_to_string(dir.join("src/math.ts"))
            .unwrap()
            .contains("a + b + 0")
    );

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
    let tmp_file = format!(
        "{}/topos_outside_test.txt",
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

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // 1. `read` includes doc comment, line numbers, and requested caller/callee sections
    let sym_read = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"add","include":["body","callers","callees"]}"#,
    )
    .await;
    assert!(!sym_read.is_error, "{}", sym_read.output);
    assert!(sym_read.output.contains("1: /// Adds two numbers."));
    assert!(sym_read.output.contains("2: export function add"));
    assert!(sym_read.output.contains("// Topos: Callers (1):"));
    assert!(sym_read.output.contains("total"));

    // 2. Truncated `read` without `offset` appends `File definitions` outline with continuation hint last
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
        last_line.contains("pass offset=2001 to continue"),
        "continuation hint must be the last line, got: {last_line}"
    );
    assert!(
        last_line.contains("read(path=\"src/big.ts\", offset=2001)"),
        "continuation hint must restate the path, got: {last_line}"
    );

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
fn store_persists_model_providers_masks_keys_and_switches_active() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::temp_dir().join(format!("topos_auth_{}_{id}", std::process::id()));
    let db_path = db_dir.join("topos.db");
    let _ = std::fs::remove_dir_all(&db_dir);

    let store = ToposStore::open(&db_path).unwrap();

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

    // Update Work name without passing api_key -> preserves existing key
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
async fn shell_externalizes_large_output_to_a_readable_artifact() {
    let dir = init_temp_repo("shell_artifact");
    let cache = Mutex::new(topos_core::RepoIndexCache::new());
    let artifacts = OutputArtifacts::new(dir.join("test_outputs"));

    // 1. Small shell output stays inline without creating an artifact
    let small = execute_tool_with_artifacts(
        &dir,
        &cache,
        Some(&artifacts),
        "shell",
        r#"{"command":"echo hello_inline"}"#,
    )
    .await;
    assert!(!small.is_error, "{}", small.output);
    assert!(small.output.contains("hello_inline"));
    assert!(!small.output.contains("saved to"));
    assert!(!artifacts.dir().exists());

    // 2. Large shell output (> 16 KB) is saved as a file with head + tail preview
    let large_cmd = r#"{"command":"python3 -c 'print(\"HEAD_MARKER\"); [print(f\"line {i}: filler_payload_abcdef\") for i in range(400)]; print(\"MIDDLE_FAILURE: BillingAccount::charge_card failed\"); [print(f\"line {i}: trailing_payload_xyz\") for i in range(400)]; print(\"TAIL_MARKER\")'"}"#;
    let large =
        execute_tool_with_artifacts(&dir, &cache, Some(&artifacts), "shell", large_cmd).await;
    assert!(!large.is_error, "{}", large.output);
    assert!(large.output.contains("HEAD_MARKER"));
    assert!(large.output.contains("TAIL_MARKER"));
    assert!(
        !large.output.contains("BillingAccount::charge_card"),
        "middle line should be out of context until inspected"
    );
    let artifact_path = saved_path_from_output(&large.output);
    assert_eq!(
        artifact_path.file_name().and_then(|n| n.to_str()),
        Some("shell-1.txt")
    );
    assert_eq!(
        std::fs::read_to_string(&artifact_path)
            .unwrap()
            .lines()
            .count(),
        803
    );

    // 3. Existing grep works directly on the artifact path (line numbers preserved)
    let artifact_str = artifact_path.to_string_lossy();
    let grep_res = execute_tool(
        &dir,
        &cache,
        "grep",
        &serde_json::json!({"pattern": "MIDDLE_FAILURE", "path": artifact_str}).to_string(),
    )
    .await;
    assert!(!grep_res.is_error, "{}", grep_res.output);
    assert!(
        grep_res
            .output
            .contains(":402: MIDDLE_FAILURE: BillingAccount::charge_card failed"),
        "{}",
        grep_res.output
    );

    // 4. Existing read + offset/limit reads the middle line range sequentially
    let range_res = execute_tool(
        &dir,
        &cache,
        "read",
        &serde_json::json!({"path": artifact_str, "offset": 401, "limit": 3}).to_string(),
    )
    .await;
    assert!(!range_res.is_error, "{}", range_res.output);
    assert!(
        range_res
            .output
            .contains("401: line 399: filler_payload_abcdef")
    );
    assert!(
        range_res
            .output
            .contains("402: MIDDLE_FAILURE: BillingAccount::charge_card failed")
    );
    assert!(
        range_res
            .output
            .contains("403: line 0: trailing_payload_xyz")
    );
    assert!(range_res.output.contains("pass offset=404 to continue"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_persistence_output_artifacts_and_can_revert_work() {
    use std::sync::Arc;
    use topos_agent::checkpoint::create_checkpoint;
    use topos_agent::session::AgentRuntime;
    use topos_agent::store::{PersistedSessionMeta, SETTING_SUMMARY_MODEL, ToposStore};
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
    let store = Arc::new(ToposStore::open(&db_path).unwrap());

    // 1. Settings persistence (summary_model)
    assert_eq!(store.get_setting(SETTING_SUMMARY_MODEL).unwrap(), None);
    store
        .set_setting(SETTING_SUMMARY_MODEL, Some("openai/gpt-4o-mini"))
        .unwrap();
    assert_eq!(
        store.get_setting(SETTING_SUMMARY_MODEL).unwrap().as_deref(),
        Some("openai/gpt-4o-mini")
    );

    // 2. Persist output artifacts scoped by session_id via shared ToposStore
    {
        let os1 = store.output_artifacts("sess-1");
        let saved1 = os1
            .save("shell", "txt", "line1\nUNIQUE_SESSION_ONE_MARKER\nline3\n")
            .unwrap();
        assert_eq!(
            saved1.path.file_name().and_then(|n| n.to_str()),
            Some("shell-1.txt")
        );

        let os2 = store.output_artifacts("sess-2");
        let saved2 = os2
            .save("shell", "txt", "line1\nUNIQUE_SESSION_TWO_MARKER\n")
            .unwrap();
        assert_eq!(
            saved2.path.file_name().and_then(|n| n.to_str()),
            Some("shell-1.txt")
        );
        assert_ne!(saved1.path, saved2.path);
    }

    // Reopen and verify artifact files persist and stay session-isolated
    let store_reopened = Arc::new(ToposStore::open(&db_path).unwrap());
    let os1_reopened = store_reopened.output_artifacts("sess-1");
    let contents1 = std::fs::read_to_string(os1_reopened.dir().join("shell-1.txt")).unwrap();
    assert!(contents1.contains("UNIQUE_SESSION_ONE_MARKER"));
    assert!(!contents1.contains("UNIQUE_SESSION_TWO_MARKER"));
    let contents2 = std::fs::read_to_string(
        store_reopened
            .output_artifacts("sess-2")
            .dir()
            .join("shell-1.txt"),
    )
    .unwrap();
    assert!(contents2.contains("UNIQUE_SESSION_TWO_MARKER"));
    assert!(!contents2.contains("UNIQUE_SESSION_ONE_MARKER"));

    // 3. Persist two sessions on the same repo
    let cp = create_checkpoint(&repo).unwrap();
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
                checkpoint: Some(&cp),
                usage: &empty_usage,
                turn: 1,
                last_error: None,
                timings: &[],
                inject_repo_outline: true,
                max_outline_lines: 120,
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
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
                checkpoint: Some(&cp),
                usage: &empty_usage,
                turn: 2,
                last_error: None,
                timings: &[],
                inject_repo_outline: true,
                max_outline_lines: 120,
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
                created_at: 2000,
                updated_at: 2000,
            },
            &[ChatMessage::user("Second prompt")],
            0,
        )
        .unwrap();

    let cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::default()));
    let runtime = AgentRuntime::with_store(cache, Some(store.clone()));

    let list = runtime.list_sessions(&repo).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].session_id, "sess-2");
    assert!(
        list[0].can_revert,
        "latest session at HEAD should be revertible"
    );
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

    // Deleting sess-1 removes its session row, messages, and artifact directory while leaving sess-2 intact
    assert!(store.delete_session("sess-1").unwrap());
    assert!(!store.delete_session("sess-1").unwrap());
    assert!(store.load_session("sess-1").unwrap().is_none());
    assert!(!store.output_artifacts("sess-1").dir().exists());
    assert!(store.load_session("sess-2").unwrap().is_some());
    let sess2_path = store.output_artifacts("sess-2").dir().join("shell-1.txt");
    assert!(sess2_path.exists());
    assert!(
        std::fs::read_to_string(sess2_path)
            .unwrap()
            .contains("UNIQUE_SESSION_TWO_MARKER")
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn batch_read_symbol_and_filtered_glob_grep_work() {
    let repo = init_temp_repo("batch_and_filter");
    let cache = Mutex::new(topos_core::RepoIndexCache::default());

    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("sub/target/debug")).unwrap();
    std::fs::write(repo.join(".gitignore"), "target/\npackage-lock.json\n").unwrap();
    // `.topoignore` is not recognized anymore; `.topoindexignore` stays visible to standard
    // tools; `.topoagentignore` is always hidden, even with `include_ignored`.
    std::fs::write(repo.join(".topoignore"), "legacy-visible.json\n").unwrap();
    std::fs::write(repo.join(".topoindexignore"), "indexed-ignored.ts\n").unwrap();
    std::fs::write(repo.join(".topoagentignore"), "src/secret.ts\n").unwrap();
    std::fs::write(
        repo.join("src/lib.ts"),
        "export function alpha() { return 1; }\nexport function beta() { return 2; }\n",
    )
    .unwrap();
    std::fs::write(repo.join("src/secret.ts"), "export const M3M4 = 'secret';\n").unwrap();
    std::fs::write(repo.join("indexed-ignored.ts"), "export const IND = 1;\n").unwrap();
    std::fs::write(repo.join("README.md"), "# Project\n").unwrap();
    std::fs::write(repo.join("legacy-visible.json"), "{\"legacy\": \"M3M4\"}\n").unwrap();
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
        // 1. Symbol reads via `read(symbol=...)`
        let res = execute_tool(&repo, &cache, "read", r#"{"symbol": "alpha"}"#).await;
        assert!(!res.is_error, "read alpha failed: {}", res.output);
        assert!(res.output.contains("function alpha()"));
        let res2 = execute_tool(&repo, &cache, "read", r#"{"symbol": "beta"}"#).await;
        assert!(!res2.is_error, "read beta failed: {}", res2.output);
        assert!(res2.output.contains("function beta()"));

        // 2. glob skips .gitignore (target/, package-lock.json), keeps `.topoignore` absent,
        // keeps `.topoindexignore` visible, and always hides `.topoagentignore` paths.
        let glob_res =
            execute_tool(&repo, &cache, "glob", r#"{"pattern": "**/*.{md,json,ts}"}"#).await;
        assert!(!glob_res.is_error);
        assert!(glob_res.output.contains("README.md"));
        assert!(glob_res.output.contains("src/lib.ts"));
        assert!(glob_res.output.contains("legacy-visible.json"));
        assert!(glob_res.output.contains("indexed-ignored.ts"));
        assert!(!glob_res.output.contains("package-lock.json"));
        assert!(!glob_res.output.contains("fingerprint.json"));
        assert!(!glob_res.output.contains("src/secret.ts"));
        let lines: Vec<&str> = glob_res.output.lines().collect();
        assert_eq!(lines[0], "README.md");

        // 3. grep skips gitignored files by default and always skips agent-hidden paths.
        let grep_res = execute_tool(&repo, &cache, "grep", r#"{"pattern": "M3M4"}"#).await;
        assert!(!grep_res.is_error);
        assert!(grep_res.output.contains("legacy-visible.json"));
        assert!(!grep_res.output.contains("package-lock.json"));
        assert!(!grep_res.output.contains("src/secret.ts"));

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
        let secret_rel = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/secret.ts"}"#,
        )
        .await;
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

#[test]
fn incremental_session_persistence_works() {
    use std::sync::Arc;
    use topos_agent::{AgentConfig, AgentSession, ChatMessage};

    let dir = std::env::temp_dir().join(format!(
        "topos_agent_inc_persist_{}_{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("topos.db");
    let store = Arc::new(ToposStore::open(&db_path).unwrap());

    let make_cfg = |repo: PathBuf| AgentConfig {
        repo,
        model: "anthropic/claude-sonnet-4.5".to_string(),
        model_provider_id: None,
        api_key: None,
        base_url: None,
        inject_repo_outline: true,
        max_outline_lines: 120,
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
fn read_symbol_address_scopes_fallback_and_ts_module_const_let_are_indexed() {
    let repo = init_temp_repo("read_symbol_contract_and_ts_const");
    let cache = Mutex::new(topos_core::RepoIndexCache::default());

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

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Symbol reads accept offset/limit and window the body; `name` aliases `symbol`.
        let sliced = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/pane.tsx", "offset": 2, "limit": 2, "symbol": "AgentPane"}"#,
        )
        .await;
        assert!(
            !sliced.is_error,
            "read with symbol+offset failed: {}",
            sliced.output
        );
        // offset=2 into the body: shows lines 10-11, skipping the declaration (line 9).
        assert!(sliced.output.contains("10:") && sliced.output.contains("const localOnly = 42;"));
        assert!(sliced.output.contains("11:") && sliced.output.contains("let localMut = 0;"));
        assert!(!sliced.output.contains("9: export const AgentPane"));

        let name_res = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/pane.tsx", "name": "AgentPane"}"#,
        )
        .await;
        assert!(
            !name_res.is_error,
            "read with name alias failed: {}",
            name_res.output
        );
        assert!(name_res.output.contains("const AgentPane"));

        // 2. Symbol reads can access module-level `const` and `let`.
        let const_res = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/pane.tsx", "symbol": "FALLBACK_MODELS"}"#,
        )
        .await;
        assert!(
            !const_res.is_error,
            "read FALLBACK_MODELS failed: {}",
            const_res.output
        );
        assert!(const_res.output.contains("const FALLBACK_MODELS"));

        let let_res = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/pane.tsx", "symbol": "activeCount"}"#,
        )
        .await;
        assert!(
            !let_res.is_error,
            "read activeCount failed: {}",
            let_res.output
        );
        assert!(let_res.output.contains("export let activeCount"));

        // 3. A scoped miss returns evidence without leaking symbols from other files.
        let miss_res = execute_tool(
            &repo,
            &cache,
            "read",
            r#"{"path": "src/pane.tsx", "symbol": "import"}"#,
        )
        .await;
        assert!(
            !miss_res.is_error,
            "scoped miss should return evidence: {}",
            miss_res.output
        );
        assert!(
            !miss_res.output.contains("import_helper"),
            "scoped read miss must not leak symbols from other files: {}",
            miss_res.output
        );
        assert!(
            miss_res
                .output
                .contains("Available definitions in `src/pane.tsx`"),
            "expected available definitions in file, got: {}",
            miss_res.output
        );
        assert!(
            miss_res
                .output
                .contains("id=sym:src/pane.tsx:FALLBACK_MODELS"),
            "expected canonical ids in evidence, got: {}",
            miss_res.output
        );
    });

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
    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // Default read of 2050-line file includes all 2050 lines without truncation.
    let res_tail = execute_tool(&dir, &cache, "read", r#"{"path":"src/tiny_tail.ts"}"#).await;
    assert!(!res_tail.is_error, "{}", res_tail.output);
    assert!(res_tail.output.contains("2050: // l2050"));
    assert!(!res_tail.output.contains("pass offset="));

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
    assert!(res_explicit.output.contains("pass offset=2020 to continue"));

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
        last_line.contains("pass offset=") && last_line.contains("to continue"),
        "expected continuation hint on last line, got: {last_line}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_symbol_normalizes_prefixed_queries_and_reports_touched_files() {
    let dir = init_temp_repo("read_def_norm_and_touched");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub struct IndexedFile { pub path: String }\n\npub static TS_ADAPTER: usize = 1;\n\npub fn alpha() -> usize { TS_ADAPTER }\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // Prefixed with kind, trailing `()`, or ` @ file:lines` footer copy-paste all resolve cleanly.
    for q in [
        "Struct IndexedFile",
        "static TS_ADAPTER",
        "alpha()",
        "fn alpha @ src/lib.rs:5-5",
    ] {
        let res = execute_tool(
            &dir,
            &cache,
            "read",
            &serde_json::json!({ "symbol": q }).to_string(),
        )
        .await;
        assert!(!res.is_error, "query `{q}` failed: {}", res.output);
        assert_eq!(
            res.touched_files,
            vec!["src/lib.rs".to_string()],
            "expected structured touched_files for `{q}`, got: {:?}",
            res.touched_files
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_symbol_embedded_path_and_canonical_id_forms_disambiguate() {
    let dir = init_temp_repo("read_def_embedded_path");
    std::fs::create_dir_all(dir.join("src/disambig")).unwrap();
    // Same symbol name in several files so bare `name` cannot disambiguate.
    for (file, val) in [("one", 1), ("two", 2), ("three", 3), ("four", 4)] {
        std::fs::write(
            dir.join(format!("src/disambig/{file}.rs")),
            format!("pub fn resolve() -> u32 {{ {val} }}\n"),
        )
        .unwrap();
    }
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // 1. Bare name is ambiguous and returns evidence with disambiguating forms.
    let bare = execute_tool(&dir, &cache, "read", r#"{"symbol":"resolve"}"#).await;
    assert!(!bare.is_error, "{}", bare.output);
    assert!(bare.output.contains("Multiple symbols match `resolve`"));
    assert!(bare.output.contains("sym:<file>:<symbol>"));
    assert!(bare.output.contains("id=sym:src/disambig/two.rs:resolve"));

    // 2. Embedded `path:symbol` sugar resolves to the right file.
    let sugar = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"src/disambig/two.rs:resolve"}"#,
    )
    .await;
    assert!(
        !sugar.is_error,
        "path:symbol sugar failed: {}",
        sugar.output
    );
    assert!(sugar.output.contains("src/disambig/two.rs"));
    assert!(sugar.output.contains("pub fn resolve() -> u32 { 2 }"));
    assert_eq!(sugar.touched_files, vec!["src/disambig/two.rs".to_string()]);

    // 3. Canonical `sym:path:symbol` form also resolves.
    let canonical = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"sym:src/disambig/one.rs:resolve"}"#,
    )
    .await;
    assert!(
        !canonical.is_error,
        "sym: form failed: {}",
        canonical.output
    );
    assert!(canonical.output.contains("src/disambig/one.rs"));
    assert!(canonical.output.contains("pub fn resolve() -> u32 { 1 }"));

    // 4. Path-scoped miss returns evidence with available definitions and canonical ids.
    let missing = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"nope","path":"src/disambig/one.rs"}"#,
    )
    .await;
    assert!(!missing.is_error);
    assert!(missing.output.contains("Symbol `nope` not found"));
    assert!(
        missing
            .output
            .contains("id=sym:src/disambig/one.rs:resolve")
    );
    assert!(!missing.output.contains("src/disambig/two.rs"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_path_targets_cover_files_dirs_ranges_path_symbols_and_misses() {
    let dir = init_temp_repo("read_def_path_only");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub struct Widget {\n    pub id: u32,\n}\n\npub fn make_widget() -> Widget {\n    Widget { id: 1 }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/styles.css"), ".widget { color: red; }\n").unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // 1. Whole-file read returns line-numbered source.
    let file_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/lib.rs"}"#).await;
    assert!(!file_res.is_error, "{}", file_res.output);
    assert!(file_res.output.contains("1: pub struct Widget"));
    assert!(file_res.output.contains("make_widget"));
    assert!(file_res.touched_files.is_empty());

    // 2. `path::symbol` addresses work through the path field.
    let scoped = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path": "src/lib.rs::make_widget"}"#,
    )
    .await;
    assert!(!scoped.is_error, "{}", scoped.output);
    assert!(scoped.output.contains("fn make_widget"));
    assert_eq!(scoped.touched_files, vec!["src/lib.rs".to_string()]);

    // 3. Physical line and range addresses work.
    let line_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/lib.rs:1"}"#).await;
    assert!(!line_res.is_error, "{}", line_res.output);
    assert!(line_res.output.contains("1: pub struct Widget"));
    let range_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/lib.rs:5-7"}"#).await;
    assert!(!range_res.is_error, "{}", range_res.output);
    assert!(range_res.output.contains("5: pub fn make_widget"));
    assert!(range_res.output.contains("6:     Widget { id: 1 }"));
    assert!(!range_res.output.contains("1: pub struct Widget"));

    // 4. Non-indexed CSS file also reads directly.
    let css_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/styles.css"}"#).await;
    assert!(!css_res.is_error, "{}", css_res.output);
    assert!(css_res.output.contains(".widget { color: red; }"));

    // 5. Directory read lists entries.
    let dir_res = execute_tool(&dir, &cache, "read", r#"{"path": "src"}"#).await;
    assert!(!dir_res.is_error, "{}", dir_res.output);
    assert!(dir_res.output.contains("lib.rs"));
    assert!(dir_res.output.contains("styles.css"));

    // 6. Missing path returns evidence instead of a hard failure.
    let missing_res = execute_tool(&dir, &cache, "read", r#"{"path": "src/nope.rs"}"#).await;
    assert!(!missing_res.is_error, "{}", missing_res.output);
    assert!(missing_res.output.contains("not found"));

    // 7. Empty args still error cleanly.
    let empty_res = execute_tool(&dir, &cache, "read", r#"{}"#).await;
    assert!(empty_res.is_error);
    assert!(empty_res.output.contains("missing required parameter"));

    // 8. Options without an address fail with a repair hint that preserves them.
    let options_only = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"offset":5,"limit":7,"include":["callers"]}"#,
    )
    .await;
    assert!(options_only.is_error);
    assert!(options_only.output.contains("missing required parameter"));
    assert!(options_only.output.contains("`path` or `symbol`"));
    assert!(options_only.output.contains("\"include\":[\"callers\"]"));
    assert!(options_only.output.contains("\"offset\":5"));
    assert!(
        options_only
            .output
            .contains("do not drop previously requested `include`")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_path_and_range_sections_apply_to_overlapping_symbols() {
    let dir = init_temp_repo("read_path_sections");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/types.ts"),
        "export interface Widget { id: number; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/api.ts"),
        "import { Widget } from './types';\nexport function makeWidget(): Widget {\n  return { id: 1 };\n}\nexport function useWidget(w: Widget) {\n  return makeWidget();\n}\n",
    )
    .unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // Whole-file read + callers/callees: source body plus graph sections for every indexed symbol.
    let whole = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/api.ts","include":["body","callers","callees"]}"#,
    )
    .await;
    assert!(!whole.is_error, "{}", whole.output);
    assert!(
        whole
            .output
            .contains("1: import { Widget } from './types';")
    );
    assert!(whole.output.contains("id=sym:src/api.ts:makeWidget"));
    assert!(whole.output.contains("id=sym:src/api.ts:useWidget"));
    assert!(whole.output.contains("// Topos: Callers"));
    assert!(whole.output.contains("// Topos: Callees"));
    assert!(
        whole
            .output
            .contains("file read; 2 indexed symbols in scope")
    );

    // Omitting body from include gives a structural-only view with imports/signatures/graphs and no source lines.
    let structural = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/api.ts","include":["signature","imports","callers","callees"]}"#,
    )
    .await;
    assert!(!structural.is_error, "{}", structural.output);
    assert!(!structural.output.contains("1: import"));
    assert!(structural.output.contains("// Imports: ./types"));
    assert!(structural.output.contains("// Signature:"));
    assert!(structural.output.contains("export function makeWidget"));
    assert!(structural.output.contains("id=sym:src/api.ts:useWidget"));
    assert!(structural.output.contains("// Topos: Callers"));

    // Explicit range sections resolve only symbols overlapping the selected window.
    let range = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/api.ts:5-6","include":["type_refs"]}"#,
    )
    .await;
    assert!(!range.is_error, "{}", range.output);
    assert!(range.output.contains("id=sym:src/api.ts:useWidget"));
    assert!(!range.output.contains("id=sym:src/api.ts:makeWidget"));
    assert!(range.output.contains("// Topos: Type refs"));
    assert!(range.output.contains("Widget"));
    assert!(!range.output.contains("5: export function useWidget"));

    // offset/limit narrows the symbol-overlap window as well as the source body.
    let windowed = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/api.ts","offset":1,"limit":4,"include":["signature"]}"#,
    )
    .await;
    assert!(!windowed.is_error, "{}", windowed.output);
    assert!(windowed.output.contains("id=sym:src/api.ts:makeWidget"));
    assert!(!windowed.output.contains("id=sym:src/api.ts:useWidget"));
    assert!(windowed.output.contains("export function makeWidget"));

    // imports-only read works without emitting source lines.
    let imports_only = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/api.ts","include":["imports"]}"#,
    )
    .await;
    assert!(!imports_only.is_error, "{}", imports_only.output);
    assert!(imports_only.output.contains("// Imports: ./types"));
    assert!(!imports_only.output.contains("1: import"));

    // Directory reads reject file sections with a clear message instead of ignoring them.
    let dir_res = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src","include":["callers","callees"]}"#,
    )
    .await;
    assert!(dir_res.is_error, "{}", dir_res.output);
    assert!(
        dir_res.output.contains("cannot be applied to a directory"),
        "got: {}",
        dir_res.output
    );

    // Non-indexed files still return their file sections with a 0-symbol note.
    let css_dir = init_temp_repo("read_path_sections_css");
    std::fs::write(css_dir.join("src/styles.css"), ".widget { color: red; }\n").unwrap();
    commit_all(&css_dir, "init");
    let css_cache = Mutex::new(topos_core::RepoIndexCache::new());
    let css = execute_tool(
        &css_dir,
        &css_cache,
        "read",
        r#"{"path":"src/styles.css","include":["callers","callees"]}"#,
    )
    .await;
    assert!(!css.is_error, "{}", css.output);
    assert!(css.output.contains("file read; 0 indexed symbols in scope"));
    assert!(css.output.contains("// Topos: symbols in scope (0): none"));
    assert!(!css.output.contains(".widget"));

    let _ = std::fs::remove_dir_all(&css_dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_include_sections_order_qualified_symbols_similarity_and_huge_files() {
    let dir = init_temp_repo("read_sections");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/types.ts"),
        "export interface Widget { id: number; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/api.ts"),
        "import { Widget } from './types';\nexport function makeWidget(): Widget {\n  return { id: 1 };\n}\nexport function useWidget(w: Widget) {\n  return makeWidget();\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub mod child;\npub use child::Thing;\npub struct Widget { pub id: u32 }\nimpl Widget {\n    pub fn new(id: u32) -> Self { Self { id } }\n}\n",
    )
    .unwrap();
    let mut huge = String::from("{\n");
    for i in 0..12000 {
        huge.push_str(&format!("  \"key{i:05}\": \"{}\",\n", "x".repeat(85)));
    }
    huge.push_str("  \"end\": true\n}\n");
    std::fs::write(dir.join("src/huge.json"), huge).unwrap();
    commit_all(&dir, "init");

    let cache = Mutex::new(topos_core::RepoIndexCache::new());

    // Tool surface replaced the old read/read_definition split.
    let defs = topos_agent::tools::tool_definitions();
    let names: Vec<&str> = defs
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"read"));
    assert!(!names.contains(&"read_definition"));

    // Sections follow canonical order regardless of include array order; omitting body suppresses it.
    let res = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"makeWidget","include":["type_refs","callers","imports","signature","callees"]}"#,
    )
    .await;
    assert!(!res.is_error, "{}", res.output);
    let callers_pos = res.output.find("// Topos: Callers").unwrap();
    let imports_pos = res.output.find("// Imports:").unwrap();
    let signature_pos = res.output.find("// Signature:").unwrap();
    let callees_pos = res.output.find("// Topos: Callees").unwrap();
    let type_refs_pos = res.output.find("// Topos: Type refs").unwrap();
    assert!(signature_pos < imports_pos);
    assert!(imports_pos < callers_pos);
    assert!(callers_pos < callees_pos);
    assert!(callees_pos < type_refs_pos);
    assert!(!res.output.contains("// Body:"));
    assert!(res.output.contains("function makeWidget"));
    assert!(res.output.contains("./types"));
    assert!(res.output.contains("useWidget"));
    assert!(res.output.contains("id=sym:src/api.ts:makeWidget"));

    // Caller/callee and type-ref sections resolve through the engine graph.
    let refs_res = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"useWidget","include":["type_refs"]}"#,
    )
    .await;
    assert!(!refs_res.is_error, "{}", refs_res.output);
    assert!(refs_res.output.contains("// Topos: Type refs"));
    assert!(refs_res.output.contains("Widget"));

    // Invalid and empty include lists fail with actionable validation messages.
    let bad_section = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"useWidget","include":["bogus"]}"#,
    )
    .await;
    assert!(bad_section.is_error);
    assert!(
        bad_section
            .output
            .contains("unknown `include` section `bogus`")
    );
    assert!(
        bad_section
            .output
            .contains("body, signature, imports, callers, callees, type_refs")
    );
    let empty_include = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"symbol":"useWidget","include":[]}"#,
    )
    .await;
    assert!(empty_include.is_error);
    assert!(empty_include.output.contains("`include` must not be empty"));

    // Trivial module declarations are omitted from per-symbol path sections.
    let trivial_mod = execute_tool(
        &dir,
        &cache,
        "read",
        r#"{"path":"src/lib.rs","include":["signature","imports"]}"#,
    )
    .await;
    assert!(!trivial_mod.is_error, "{}", trivial_mod.output);
    assert!(
        !trivial_mod.output.contains("Signature: mod child;"),
        "module declaration should be hidden:\n{}",
        trivial_mod.output
    );
    assert!(trivial_mod.output.contains("id=sym:src/lib.rs:Widget"));
    assert!(!trivial_mod.output.contains("sym:src/lib.rs:child"));

    // Qualified Rust method addresses accept both `::` and `.` separators.
    for query in ["Widget::new", "Widget.new"] {
        let method = execute_tool(
            &dir,
            &cache,
            "read",
            &serde_json::json!({ "symbol": query }).to_string(),
        )
        .await;
        assert!(!method.is_error, "{query} failed: {}", method.output);
        assert!(method.output.contains("pub fn new"));
        assert_eq!(method.touched_files, vec!["src/lib.rs".to_string()]);
    }

    // Unresolved symbol queries return ranked near-misses with canonical ids.
    let typo = execute_tool(&dir, &cache, "read", r#"{"symbol":"makeWidgt"}"#).await;
    assert!(!typo.is_error, "{}", typo.output);
    assert!(typo.output.contains("Did you mean:"));
    assert!(typo.output.contains("makeWidget"));
    assert!(typo.output.contains("id=sym:src/api.ts:makeWidget"));

    // Missing paths return candidate paths.
    let path_typo = execute_tool(&dir, &cache, "read", r#"{"path":"src/apt.ts"}"#).await;
    assert!(!path_typo.is_error, "{}", path_typo.output);
    assert!(path_typo.output.contains("Did you mean:"));
    assert!(path_typo.output.contains("src/api.ts"));

    // Files above the 1 MiB index limit are truncated with a grep/range nudge.
    let huge_res = execute_tool(&dir, &cache, "read", r#"{"path":"src/huge.json"}"#).await;
    assert!(!huge_res.is_error, "{}", huge_res.output);
    assert!(huge_res.output.contains("byte index limit"));
    assert!(huge_res.output.contains("Use `grep`"));
    assert!(huge_res.output.contains("pass offset="));
    assert!(huge_res.output.len() < 200_000);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_providers_crud_and_none_state() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_dir = std::env::temp_dir().join(format!("topos_search_{}_{id}", std::process::id()));
    let db_path = db_dir.join("topos.db");
    let _ = std::fs::remove_dir_all(&db_dir);

    let store = ToposStore::open(&db_path).unwrap();

    // Fresh store defaults to None for both Model Provider and Search Provider
    assert!(store.list_model_providers().unwrap().is_empty());
    assert!(store.list_search_providers().unwrap().is_empty());
    assert!(store.resolve_active_search_provider().unwrap().is_none());

    // Removed providers are rejected.
    for removed in ["perplexity", "tavily"] {
        let err = store
            .upsert_search_provider(topos_agent::UpsertSearchProviderInput {
                id: None,
                name: "Removed".to_string(),
                provider: removed.to_string(),
                api_key: Some("removed-secret-1234567890".to_string()),
                clear_api_key: None,
                base_url: None,
                config: None,
                activate: None,
            })
            .unwrap_err();
        assert!(
            err.to_string().contains("unsupported search provider"),
            "unexpected error for {removed}: {err}"
        );
    }

    // Create a search provider without activating -> still None active
    let s1 = store
        .upsert_search_provider(topos_agent::UpsertSearchProviderInput {
            id: None,
            name: "Exa".to_string(),
            provider: "exa".to_string(),
            api_key: Some("exa-secret-1234567890".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(topos_agent::SearchProviderConfig {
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
        .upsert_search_provider(topos_agent::UpsertSearchProviderInput {
            id: None,
            name: "OpenRouter Search".to_string(),
            provider: "openrouter".to_string(),
            api_key: Some("sk-or-v1-search-key-1234".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(topos_agent::SearchProviderConfig {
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
        .upsert_search_provider(topos_agent::UpsertSearchProviderInput {
            id: None,
            name: "TinyFish Search".to_string(),
            provider: "tinyfish".to_string(),
            api_key: Some("tf-search-key-1234".to_string()),
            clear_api_key: None,
            base_url: None,
            config: Some(topos_agent::SearchProviderConfig {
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
async fn edit_followed_immediately_by_review_changes_and_find_references_sees_edit() {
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

    let cache = Mutex::new(topos_core::RepoIndexCache::new());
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

    let edit_caller = execute_tool(
        &dir,
        &cache,
        "edit",
        r#"{"path":"src/caller.ts","edits":[{"old_string":"import { greet } from './api';","new_string":"import { greet, farewell } from './api';"},{"old_string":"return greet('world');","new_string":"return `${greet('world')} ${farewell('world')}`;"}]}"#,
    )
    .await;
    assert!(!edit_caller.is_error, "{}", edit_caller.output);

    let refs = execute_tool(&dir, &cache, "find_references", r#"{"symbol":"farewell"}"#).await;
    assert!(!refs.is_error, "{}", refs.output);
    assert!(refs.output.contains("run"), "{}", refs.output);
    assert!(refs.output.contains("caller.ts"), "{}", refs.output);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_revert_refreshes_snapshot_index() {
    use std::sync::Arc;
    use topos_agent::checkpoint::create_checkpoint;
    use topos_agent::session::AgentRuntime;
    use topos_agent::store::PersistedSessionMeta;
    use topos_agent::types::{AgentStatus, ChatMessage, TokenUsage};

    let repo = init_temp_repo("revert_refresh");
    std::fs::write(repo.join("src/lib.rs"), "pub fn old_fn() {}\n").unwrap();
    commit_all(&repo, "init");

    let checkpoint = create_checkpoint(&repo).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn new_fn() {}\n").unwrap();

    let cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::new()));
    {
        let mut guard = cache.lock().unwrap();
        guard.get_or_refresh(&repo).unwrap();
        let outline = guard
            .get_cached_index(&repo)
            .unwrap()
            .repo_outline(Some(10));
        assert!(outline.contains("new_fn"));
        assert!(!outline.contains("old_fn"));
    }

    let db_path = repo.join("revert_store.db");
    let store = Arc::new(ToposStore::open(&db_path).unwrap());
    let repo_str = repo.to_string_lossy().to_string();
    let usage = TokenUsage::default();
    store
        .save_session_incremental(
            &PersistedSessionMeta {
                session_id: "sess-revert",
                repo: &repo_str,
                summary: Some("revert"),
                model: "anthropic/claude-sonnet-4.5",
                status: AgentStatus::Completed,
                checkpoint: Some(&checkpoint),
                usage: &usage,
                turn: 1,
                last_error: None,
                timings: &[],
                inject_repo_outline: true,
                max_outline_lines: 120,
                max_turns: None,
                model_provider_id: None,
                reasoning_effort: None,
                created_at: 1,
                updated_at: 1,
            },
            &[ChatMessage::user("prompt")],
            0,
        )
        .unwrap();
    let runtime = AgentRuntime::with_store(cache.clone(), Some(store));
    runtime.load_session("sess-revert").unwrap();
    runtime.revert().unwrap();

    let guard = cache.lock().unwrap();
    let outline = guard
        .get_cached_index(&repo)
        .unwrap()
        .repo_outline(Some(10));
    assert!(outline.contains("old_fn"), "{outline}");
    assert!(!outline.contains("new_fn"), "{outline}");

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn tool_definitions_include_review_changes() {
    let tools = topos_agent::tools::tool_definitions();
    let def = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("review_changes"))
        .expect("review_changes tool should be always available");
    let description = def["function"]["description"].as_str().unwrap();
    assert!(description.contains("commit message"));
    assert!(description.contains("System Graph Delta"));
    let props = def["function"]["parameters"]["properties"]
        .as_object()
        .unwrap();
    assert!(!props.contains_key("base"));
    assert!(!props.contains_key("head"));
    assert!(props.contains_key("node"));
}

#[tokio::test]
async fn review_changes_returns_manifest_node_detail_and_rejects_range_args() {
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

    let cache = Mutex::new(topos_core::RepoIndexCache::new());
    let res = execute_tool(&dir, &cache, "review_changes", r#"{}"#).await;
    assert!(!res.is_error, "unexpected error: {}", res.output);
    assert!(res.output.contains("# System Delta (HEAD..working-tree)"));
    assert!(res.output.contains("greet"));
    assert!(res.output.contains("farewell"));
    assert!(res.output.contains("## Warnings"), "{}", res.output);
    assert!(res.output.contains("unchanged caller"), "{}", res.output);

    let node_res = execute_tool(&dir, &cache, "review_changes", r#"{"node":"n1"}"#).await;
    assert!(!node_res.is_error, "unexpected error: {}", node_res.output);
    assert!(node_res.output.contains("Node:"));
    assert!(node_res.output.contains("--- "));

    let base_arg = execute_tool(&dir, &cache, "review_changes", r#"{"base":"HEAD~1"}"#).await;
    assert!(base_arg.is_error);
    assert!(base_arg.output.contains("base"));
    let head_arg = execute_tool(&dir, &cache, "review_changes", r#"{"head":"HEAD"}"#).await;
    assert!(head_arg.is_error);
    assert!(head_arg.output.contains("head"));

    let bad_node = execute_tool(
        &dir,
        &cache,
        "review_changes",
        r#"{"node":"does-not-exist"}"#,
    )
    .await;
    assert!(bad_node.is_error);
    assert!(bad_node.output.contains("not found in delta"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_definitions_gate_web_tools_on_search_provider() {
    let without_web = topos_agent::tools::tool_definitions_with_options(false);
    let names_without: Vec<&str> = without_web
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    assert!(!names_without.contains(&"web_search"));
    assert!(!names_without.contains(&"web_fetch"));
    assert!(!names_without.contains(&"search_output"));

    let with_web = topos_agent::tools::tool_definitions_with_options(true);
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
    let req = web_fetch_def["function"]["parameters"]["required"]
        .as_array()
        .unwrap();
    assert_eq!(req.len(), 1);
    assert_eq!(req[0].as_str(), Some("url"));
}

#[test]
fn read_tool_schema_requires_an_address() {
    let tools = topos_agent::tools::tool_definitions();
    let read = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"]["name"].as_str() == Some("read"))
        .unwrap();
    let params = &read["function"]["parameters"];
    let description = read["function"]["description"].as_str().unwrap();
    assert!(description.contains("Every call MUST include an address"));
    assert!(description.contains("Omit `include` to get only the source body"));
    assert!(description.contains("Prefer a single `read` call to combine related sections"));
    let any_of = params["anyOf"].as_array().unwrap();
    let required: Vec<&str> = any_of
        .iter()
        .filter_map(|branch| branch["required"].as_array()?.first()?.as_str())
        .collect();
    assert_eq!(required, vec!["path", "symbol", "name"]);

    let props = params["properties"].as_object().unwrap();
    for removed in [
        "signature",
        "body",
        "imports",
        "callers",
        "callees",
        "type_refs",
        "neighborhood",
    ] {
        assert!(
            !props.contains_key(removed),
            "`{removed}` should be folded into `include`"
        );
    }
    let include = &props["include"];
    assert_eq!(include["type"].as_str(), Some("array"));
    assert_eq!(include["uniqueItems"].as_bool(), Some(true));
    let enum_values: Vec<&str> = include["items"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        enum_values,
        vec![
            "body",
            "signature",
            "imports",
            "callers",
            "callees",
            "type_refs"
        ]
    );
}

#[test]
fn edit_tool_schema_preserves_declared_property_order() {
    // Some providers/models are sensitive to the order properties are declared
    // in the JSON schema for tool calls. serde_json must preserve insertion order
    // (enabled via the `preserve_order` feature) so `edit` advertises its fields
    // in the declared order: path, old_string, new_string, replace_all, edits.
    let tools = topos_agent::tools::tool_definitions();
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
    let edits_pos = serialized.find("\"edits\"").unwrap();
    assert!(
        path_pos < old_pos && old_pos < new_pos && new_pos < replace_pos && replace_pos < edits_pos,
        "edit tool properties were serialized out of order: {serialized}"
    );
}

#[tokio::test]
async fn grep_and_glob_emit_clear_truncation_footers_when_capped() {
    let dir = init_temp_repo("trunc_footers");
    let cache = Mutex::new(topos_core::RepoIndexCache::new());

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
            .contains("[truncated: showing first 5 matches (limit reached);")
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
