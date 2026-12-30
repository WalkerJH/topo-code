use analysis_cache::LanguagePackRegistry;
use analysis_cache::lsp::{LspManager, LspServerState, map_position_result_with_index};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn write_fake_server(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = r#"#!/usr/bin/env python3
import sys, json, os
log = open("fake_lsp.log", "a")
def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode().split(":", 1)
        headers[k.lower()] = v.strip()
    n = int(headers.get("content-length", "0"))
    data = sys.stdin.buffer.read(n)
    return json.loads(data)
def send(obj):
    body = json.dumps(obj).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()
def logmsg(obj):
    log.write(json.dumps(obj) + "\n")
    log.flush()
while True:
    msg = read_msg()
    if msg is None:
        break
    logmsg(msg)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": {"callHierarchyProvider": True, "positionEncoding": "utf-16"}}})
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif method == "exit":
        break
    elif method == "textDocument/definition":
        uri = msg["params"]["textDocument"]["uri"]
        p = msg["params"]["position"]
        if uri.endswith("caller.ts"):
            send({"jsonrpc": "2.0", "id": mid, "result": {"uri": uri.replace("caller.ts", "api.ts"), "range": {"start": {"line": 0, "character": 16}, "end": {"line": 0, "character": 21}}}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"uri": uri, "range": {"start": p, "end": {"line": p["line"], "character": p["character"] + 5}}}})
    elif method == "textDocument/references":
        uri = msg["params"]["textDocument"]["uri"]
        locs = []
        if uri.endswith("api.ts"):
            locs.append({"uri": uri.replace("api.ts", "caller.ts"), "range": {"start": {"line": 2, "character": 9}, "end": {"line": 2, "character": 14}}})
        send({"jsonrpc": "2.0", "id": mid, "result": locs})
    elif method == "textDocument/hover":
        send({"jsonrpc": "2.0", "id": mid, "result": {"contents": {"kind": "plaintext", "value": "hover"}}})
"#;
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn fake_lsp_position_and_sync_work() {
    let root = std::env::temp_dir().join(format!("topo_lsp_fake_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/api.ts"),
        "export function greet() { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("src/caller.ts"),
        "import { greet } from './api';\nexport function run() {\n  return greet();\n}\n",
    )
    .unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    let mut idle = false;
    for _ in 0..100 {
        let status = manager.status(Some(&repo));
        if status.iter().any(|s| s.state == LspServerState::Idle) {
            idle = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(idle, "status={:?}", manager.status(Some(&repo)));
    let pos = manager
        .position(&repo, "src/caller.ts", 3, 10, Duration::from_millis(1000))
        .await;
    assert_eq!(pos.state, LspServerState::Ready, "err={:?}", pos.error);
    assert!(
        manager
            .status(Some(&repo))
            .iter()
            .any(|s| s.state == LspServerState::Ready),
        "expected Ready after first request: {:?}",
        manager.status(Some(&repo))
    );
    assert!(
        pos.definitions.iter().any(|d| d.file == "src/api.ts"),
        "defs={:?}",
        pos.definitions
    );
    assert_eq!(pos.hover.as_deref(), Some("hover"));

    // Open/change sync updates the server.
    std::fs::write(
        repo.join("src/api.ts"),
        "export function greet() { return 2; }\n",
    )
    .unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(700)).await;
    std::fs::write(
        repo.join("src/api.ts"),
        "export function greet() { return 3; }\n",
    )
    .unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(log.contains("textDocument/didOpen"), "{log}");
    assert!(log.contains("textDocument/didChange"), "{log}");

    // Manifest changes restart the target session.
    let old_pid = manager.status(Some(&repo))[0].pid.unwrap();
    std::fs::write(repo.join("tsconfig.json"), "{}\n").unwrap();
    manager.sync_paths(&repo, &["tsconfig.json".to_string()]);
    let mut restarted = false;
    for _ in 0..100 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next()
            && matches!(status.state, LspServerState::Idle | LspServerState::Ready)
            && status.pid.is_some()
            && status.pid != Some(old_pid)
        {
            restarted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(restarted, "status={:?}", manager.status(Some(&repo)));

    // Crash recovery restarts the session with backoff.
    let crashed_pid = manager.status(Some(&repo))[0].pid.unwrap();
    let _ = std::process::Command::new("kill")
        .args(["-9", &crashed_pid.to_string()])
        .status();
    let mut recovered = false;
    for _ in 0..120 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next()
            && matches!(status.state, LspServerState::Idle | LspServerState::Ready)
            && status.pid.is_some()
            && status.pid != Some(crashed_pid)
        {
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(recovered, "status={:?}", manager.status(Some(&repo)));

    manager.shutdown_all().await;
    // A stopped/untracked repo wakes lazily on a semantic request.
    manager.ensure_repo_semantic_started(&repo);
    let mut restarted = false;
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) {
            restarted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(restarted, "expected lazy restart after shutdown");
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

fn write_utf8_fake_server(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = r#"#!/usr/bin/env python3
import sys, json
log = open("fake_lsp_utf8.log", "a")
def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode().split(":", 1)
        headers[k.lower()] = v.strip()
    return json.loads(sys.stdin.buffer.read(int(headers.get("content-length", "0"))))
def send(obj):
    body = json.dumps(obj).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()
while True:
    msg = read_msg()
    if msg is None:
        break
    log.write(json.dumps(msg) + "\n")
    log.flush()
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": {"positionEncoding": "utf-8"}}})
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif method == "exit":
        break
    elif method == "textDocument/definition":
        uri = msg["params"]["textDocument"]["uri"].replace("caller.ts", "api.ts")
        send({"jsonrpc": "2.0", "id": mid, "result": {"uri": uri, "range": {"start": {"line": 0, "character": 13}, "end": {"line": 0, "character": 18}}}})
    elif method == "textDocument/references":
        send({"jsonrpc": "2.0", "id": mid, "result": []})
    elif method == "textDocument/hover":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
"#;
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn fake_lsp_utf8_positions_are_normalized() {
    let root = std::env::temp_dir().join(format!("topo_lsp_utf8_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let api = "export const café = 1;\n";
    let caller = "export function run() { const é = greet(); }\n";
    std::fs::write(repo.join("src/api.ts"), api).unwrap();
    std::fs::write(repo.join("src/caller.ts"), caller).unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_utf8_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager
            .status(Some(&repo))
            .iter()
            .any(|s| matches!(s.state, LspServerState::Idle | LspServerState::Ready))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    let greet_byte = caller.find("greet").unwrap();
    let greet_utf16: usize = caller[..greet_byte].chars().map(|ch| ch.len_utf16()).sum();
    let pos = manager
        .position(
            &repo,
            "src/caller.ts",
            1,
            greet_utf16,
            Duration::from_millis(1000),
        )
        .await;
    assert_eq!(pos.state, LspServerState::Ready, "err={:?}", pos.error);
    let def = pos.definitions.first().expect("definition");
    assert_eq!(def.file, "src/api.ts");
    // UTF-8 byte end is 18, but the public UTF-16 range has character 17.
    assert_eq!(def.range.start_character, 13);
    assert_eq!(def.range.end_character, 17);

    let log = std::fs::read_to_string(repo.join("fake_lsp_utf8.log")).unwrap_or_default();
    let definition = log
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|msg| msg.get("method").and_then(|m| m.as_str()) == Some("textDocument/definition"))
        .expect("definition request logged");
    assert_eq!(
        definition["params"]["position"]["character"].as_u64(),
        Some(greet_byte as u64),
        "request position should be converted from UTF-16 to UTF-8 bytes"
    );

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

fn write_progress_fake_server(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = r#"#!/usr/bin/env python3
import sys, json, time
def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode().split(":", 1)
        headers[k.lower()] = v.strip()
    return json.loads(sys.stdin.buffer.read(int(headers.get("content-length", "0"))))
def send(obj):
    body = json.dumps(obj).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()
while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": {"positionEncoding": "utf-16"}}})
    elif method == "initialized":
        send({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "warm", "value": {"kind": "begin", "title": "Warming", "percentage": 0}}})
        time.sleep(0.4)
        send({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "warm", "value": {"kind": "report", "percentage": 50}}})
        time.sleep(0.2)
        send({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "warm", "value": {"kind": "end"}}})
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif method == "exit":
        break
"#;
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn fake_lsp_tracks_progress_and_returns_to_ready() {
    let root = std::env::temp_dir().join(format!("topo_lsp_progress_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/api.ts"), "export const x = 1;\n").unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_progress_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    let mut saw_indexing = false;
    let mut saw_ready_after_progress = false;
    for _ in 0..200 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next() {
            if status.state == LspServerState::Indexing {
                saw_indexing = true;
            }
            if saw_indexing && status.state == LspServerState::Ready {
                saw_ready_after_progress = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(saw_indexing, "status={:?}", manager.status(Some(&repo)));
    assert!(
        saw_ready_after_progress,
        "status={:?}",
        manager.status(Some(&repo))
    );
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_coalesces_bursts_and_closes_deleted_documents() {
    let root = std::env::temp_dir().join(format!("topo_lsp_burst_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/api.ts"),
        "export function greet() { return 0; }\n",
    )
    .unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));
    // Open the document first so the burst below is delivered as didChange updates.
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;

    for i in 1..=5 {
        std::fs::write(
            repo.join("src/api.ts"),
            format!("export function greet() {{ return {i}; }}\n"),
        )
        .unwrap();
        manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    }
    let mut messages: Vec<serde_json::Value> = Vec::new();
    for _ in 0..40 {
        let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
        messages = log
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if messages.iter().any(|m| {
            m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didChange")
                && m["params"]["contentChanges"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("return 5;"))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let changes: Vec<&serde_json::Value> = messages
        .iter()
        .filter(|m| m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didChange"))
        .collect();
    assert!(!changes.is_empty(), "expected didChange messages");
    let last_change = changes.last().unwrap();
    let last_text = last_change["params"]["contentChanges"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        last_text.contains("return 5;"),
        "last change was stale: {last_text}"
    );

    std::fs::remove_file(repo.join("src/api.ts")).unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(
        log.contains("textDocument/didClose"),
        "expected didClose after delete: {log}"
    );
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_semantic_resolution_works() {
    let root = std::env::temp_dir().join(format!("topo_lsp_sem2_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let api_v1 = "export function greet() { return 1; }\n";
    let api_v2 = "export function greet() { return 2; }\n";
    let caller = "import { greet } from './api';\nexport function run() {\n  return greet();\n}\n";
    std::fs::write(repo.join("src/api.ts"), api_v1).unwrap();
    std::fs::write(repo.join("src/caller.ts"), caller).unwrap();
    for args in [
        vec!["init"],
        vec!["config", "user.email", "t@e.com"],
        vec!["config", "user.name", "T"],
    ] {
        std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap();
    }
    std::fs::write(repo.join(".gitignore"), "").unwrap();
    std::process::Command::new("git")
        .current_dir(&repo)
        .args(["add", "-A"])
        .status()
        .unwrap();
    std::process::Command::new("git")
        .current_dir(&repo)
        .args(["commit", "-m", "init"])
        .status()
        .unwrap();

    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();
    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager
            .status(Some(&repo))
            .iter()
            .any(|s| matches!(s.state, LspServerState::Idle | LspServerState::Ready))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    let mut cache = analysis_cache::RepoIndexCache::new();
    cache.get_or_refresh(&repo).unwrap();
    std::fs::write(repo.join("src/api.ts"), api_v2).unwrap();
    cache
        .sync_paths(&repo, &["src/api.ts".to_string()])
        .unwrap();
    let index = cache.get_cached_index(&repo).unwrap();
    let result = manager
        .position(&repo, "src/api.ts", 1, 16, Duration::from_millis(1000))
        .await;
    let mapped = map_position_result_with_index(&repo, "src/api.ts", 1, 16, result, false, index);
    assert_eq!(mapped["state"], "ready", "{mapped}");
    let references = mapped["references"].as_array().unwrap();
    assert!(
        references
            .iter()
            .any(|loc| loc["canonical_id"] == "sym:src/caller.ts:run"),
        "references={references:?}"
    );
    let definitions = mapped["definitions"].as_array().unwrap();
    assert!(
        definitions.iter().any(|loc| loc["file"] == "src/api.ts"),
        "definitions={definitions:?}"
    );

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_manifest_change_restarts_only_affected_target() {
    let root =
        std::env::temp_dir().join(format!("topo_lsp_scoped_manifest_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("apps/web/src")).unwrap();
    std::fs::create_dir_all(repo.join("apps/admin/src")).unwrap();
    std::fs::write(repo.join("apps/web/tsconfig.json"), "{}\n").unwrap();
    std::fs::write(repo.join("apps/web/package.json"), "{\"name\":\"web\"}\n").unwrap();
    std::fs::write(repo.join("apps/web/src/index.ts"), "export const w = 1;\n").unwrap();
    std::fs::write(repo.join("apps/admin/tsconfig.json"), "{}\n").unwrap();
    std::fs::write(
        repo.join("apps/admin/package.json"),
        "{\"name\":\"admin\"}\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("apps/admin/src/index.ts"),
        "export const a = 1;\n",
    )
    .unwrap();

    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);

    let mut initial_pids = None;
    for _ in 0..100 {
        let statuses = manager.status(Some(&repo));
        let web = statuses.iter().find(|s| s.root == "apps/web");
        let admin = statuses.iter().find(|s| s.root == "apps/admin");
        if let (Some(web), Some(admin)) = (web, admin)
            && matches!(web.state, LspServerState::Idle | LspServerState::Ready)
            && matches!(admin.state, LspServerState::Idle | LspServerState::Ready)
            && let (Some(wp), Some(ap)) = (web.pid, admin.pid)
        {
            initial_pids = Some((wp, ap));
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (web_pid_before, admin_pid_before) = initial_pids.expect("both targets should start");

    // Non-LSP structural files must not restart any LSP target.
    std::fs::write(repo.join(".topoagentignore"), "*.log\n").unwrap();
    manager.sync_paths(&repo, &[".topoagentignore".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let statuses = manager.status(Some(&repo));
    assert_eq!(
        statuses
            .iter()
            .find(|s| s.root == "apps/web")
            .and_then(|s| s.pid),
        Some(web_pid_before)
    );
    assert_eq!(
        statuses
            .iter()
            .find(|s| s.root == "apps/admin")
            .and_then(|s| s.pid),
        Some(admin_pid_before)
    );

    // Changing apps/web/package.json must restart ONLY apps/web, leaving apps/admin untouched.
    std::fs::write(
        repo.join("apps/web/package.json"),
        "{\"name\":\"web-v2\"}\n",
    )
    .unwrap();
    manager.sync_paths(&repo, &["apps/web/package.json".to_string()]);
    let mut web_restarted = false;
    for _ in 0..100 {
        let statuses = manager.status(Some(&repo));
        let web = statuses.iter().find(|s| s.root == "apps/web");
        let admin = statuses.iter().find(|s| s.root == "apps/admin");
        if let (Some(web), Some(admin)) = (web, admin)
            && matches!(web.state, LspServerState::Idle | LspServerState::Ready)
            && web.pid.is_some()
            && web.pid != Some(web_pid_before)
        {
            assert_eq!(
                admin.pid,
                Some(admin_pid_before),
                "apps/admin must not restart"
            );
            web_restarted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        web_restarted,
        "expected apps/web to restart: {:?}",
        manager.status(Some(&repo))
    );

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_lazy_startup_and_sync_are_target_scoped() {
    let root = std::env::temp_dir().join(format!("topo_lsp_lazy_target_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("apps/web/src")).unwrap();
    std::fs::create_dir_all(repo.join("apps/admin/src")).unwrap();
    std::fs::write(repo.join("apps/web/tsconfig.json"), "{}\n").unwrap();
    std::fs::write(repo.join("apps/web/src/index.ts"), "export const w = 1;\n").unwrap();
    std::fs::write(repo.join("apps/admin/tsconfig.json"), "{}\n").unwrap();
    std::fs::write(
        repo.join("apps/admin/src/index.ts"),
        "export const a = 1;\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "# docs\n").unwrap();

    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);

    // Syncing a non-LSP file must not start any target.
    manager.sync_paths(&repo, &["README.md".to_string()]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let statuses = manager.status(Some(&repo));
    assert!(
        statuses.iter().all(|s| s.state == LspServerState::Stopped),
        "{statuses:?}"
    );

    // Syncing a file in apps/web lazily starts ONLY apps/web.
    std::fs::write(repo.join("apps/web/src/index.ts"), "export const w = 2;\n").unwrap();
    manager.sync_paths(&repo, &["apps/web/src/index.ts".to_string()]);
    let mut web_ready = false;
    for _ in 0..100 {
        let statuses = manager.status(Some(&repo));
        let web = statuses.iter().find(|s| s.root == "apps/web");
        if web.is_some_and(|s| matches!(s.state, LspServerState::Idle | LspServerState::Ready)) {
            web_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        web_ready,
        "expected apps/web to start: {:?}",
        manager.status(Some(&repo))
    );
    let statuses = manager.status(Some(&repo));
    assert_eq!(
        statuses
            .iter()
            .find(|s| s.root == "apps/admin")
            .map(|s| s.state),
        Some(LspServerState::Stopped),
        "apps/admin must stay Stopped: {statuses:?}"
    );

    // ensure_file_semantic_started wakes apps/admin when specifically queried.
    manager.ensure_file_semantic_started(&repo, "apps/admin/src/index.ts");
    let mut admin_ready = false;
    for _ in 0..100 {
        let statuses = manager.status(Some(&repo));
        let admin = statuses.iter().find(|s| s.root == "apps/admin");
        if admin.is_some_and(|s| matches!(s.state, LspServerState::Idle | LspServerState::Ready)) {
            admin_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(admin_ready, "expected apps/admin to start on demand");

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_lru_evicts_open_docs_and_uses_watched_files_for_bulk_edits() {
    let root = std::env::temp_dir().join(format!("topo_lsp_lru_bulk_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/kept_open.ts"), "export const kept = 0;\n").unwrap();
    for i in 0..17 {
        std::fs::write(
            repo.join(format!("src/f{i}.ts")),
            format!("export const f{i} = {i};\n"),
        )
        .unwrap();
    }

    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    // Open one file directly, then send a bulk edit of >8 closed files + the open file.
    manager.sync_paths(&repo, &["src/kept_open.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(150)).await;

    std::fs::write(repo.join("src/kept_open.ts"), "export const kept = 1;\n").unwrap();
    let mut bulk = vec!["src/kept_open.ts".to_string()];
    for i in 0..10 {
        bulk.push(format!("src/f{i}.ts"));
    }
    manager.sync_paths(&repo, &bulk);
    let mut saw_watched = false;
    for _ in 0..40 {
        let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
        if log.contains("workspace/didChangeWatchedFiles") {
            saw_watched = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_watched,
        "expected workspace/didChangeWatchedFiles for bulk closed edit"
    );
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    let messages: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let opened_count = messages
        .iter()
        .filter(|m| m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didOpen"))
        .count();
    assert_eq!(
        opened_count, 1,
        "bulk closed files must not be didOpen-ed: {log}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didChange")),
        "expected already-open kept_open.ts to get didChange"
    );

    // Open 17 distinct files one by one via position queries to exceed default MAX_OPEN_DOCS (16).
    for i in 0..17 {
        let _ = manager
            .position(
                &repo,
                &format!("src/f{i}.ts"),
                1,
                0,
                Duration::from_millis(500),
            )
            .await;
    }
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(
        log.contains("textDocument/didClose"),
        "expected LRU eviction to emit textDocument/didClose: {log}"
    );

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_live_document_updates_and_clear() {
    let root = std::env::temp_dir().join(format!("topo_lsp_live_doc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/api.ts"),
        "export function greet() { return 0; }\n",
    )
    .unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    manager.update_document(
        &repo,
        "src/api.ts",
        "export function greet() { return 42; }\n".to_string(),
    );
    let mut saw_live = false;
    for _ in 0..80 {
        let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
        if log.contains("return 42;") {
            saw_live = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_live,
        "expected unsaved buffer to sync via didOpen/didChange"
    );

    manager.clear_live_document(&repo, "src/api.ts");
    let mut reverted = false;
    for _ in 0..80 {
        let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
        let last_text = log
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|msg| {
                msg.get("method").and_then(|v| v.as_str()) == Some("textDocument/didChange")
            })
            .last()
            .and_then(|msg| {
                msg["params"]["contentChanges"][0]["text"]
                    .as_str()
                    .map(str::to_string)
            });
        if last_text
            .as_deref()
            .is_some_and(|text| text.contains("return 0;"))
        {
            reverted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        reverted,
        "expected clearing live buffer to restore disk content"
    );
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}
