use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use topos_agent::checkpoint::{create_checkpoint, revert_checkpoint};
use topos_agent::hooks::{format_boundary_warning_block, run_post_edit_hook};
use topos_agent::store::{AuthStore, UpsertProfileInput};
use topos_agent::tools::execute_tool;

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
    assert!(block.contains("symbol_neighborhood"));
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
