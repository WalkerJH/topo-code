use analysis_cache::LanguagePackRegistry;
use analysis_cache::lsp::{LspManager, LspServerState, build_semantic_request};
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
    elif method == "textDocument/didOpen":
        uri = msg["params"]["textDocument"]["uri"]
        text = msg["params"]["textDocument"].get("text", "")
        diags = []
        if "BROKEN" in text:
            diags.append({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 6}}, "severity": 1, "message": "broken syntax", "source": "ts"})
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": diags}})
    elif method == "textDocument/didChange":
        uri = msg["params"]["textDocument"]["uri"]
        text = msg["params"]["contentChanges"][0].get("text", "")
        diags = []
        if "BAD" in text:
            diags.append({"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 3}}, "severity": 1, "message": "bad", "source": "ts"})
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": diags}})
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
    std::fs::write(repo.join("src/api.ts"), "export function greet() { return 1; }\n").unwrap();
    std::fs::write(repo.join("src/caller.ts"), "import { greet } from './api';\nexport function run() {\n  return greet();\n}\n").unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    let mut ready = false;
    for _ in 0..100 {
        let status = manager.status(Some(&repo));
        if status.iter().any(|s| s.state == LspServerState::Ready) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "status={:?}", manager.status(Some(&repo)));
    let pos = manager.position(&repo, "src/caller.ts", 3, 10, Duration::from_millis(1000)).await;
    assert_eq!(pos.state, LspServerState::Ready, "err={:?}", pos.error);
    assert!(pos.definitions.iter().any(|d| d.file == "src/api.ts"), "defs={:?}", pos.definitions);
    assert_eq!(pos.hover.as_deref(), Some("hover"));

    // Diagnostics via open/change.
    std::fs::write(repo.join("src/api.ts"), "export function greet() { BROKEN }\n").unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let diags = manager.diagnostics_for_repo(&repo);
    assert!(diags.iter().any(|d| d.message == "broken syntax"), "diags={:?}", diags);
    std::fs::write(repo.join("src/api.ts"), "export function greet() { BAD }\n").unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let diags = manager.diagnostics_for_repo(&repo);
    assert!(diags.iter().any(|d| d.message == "bad"), "diags={:?}", diags);

    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(log.contains("didOpen"), "{log}");
    assert!(log.contains("didChange"), "{log}");
    assert!(log.contains("didSave"), "{log}");

    // Manifest changes restart the target session.
    let old_pid = manager.status(Some(&repo))[0].pid.unwrap();
    std::fs::write(repo.join("tsconfig.json"), "{}\n").unwrap();
    manager.sync_paths(&repo, &["tsconfig.json".to_string()]);
    let mut restarted = false;
    for _ in 0..100 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next()
            && status.state == LspServerState::Ready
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
            && status.state == LspServerState::Ready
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
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.status(Some(&repo)).iter().any(|s| s.state == LspServerState::Ready) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    let greet_byte = caller.find("greet").unwrap();
    let greet_utf16: usize = caller[..greet_byte]
        .chars()
        .map(|ch| ch.len_utf16())
        .sum();
    let pos = manager
        .position(&repo, "src/caller.ts", 1, greet_utf16, Duration::from_millis(1000))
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
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();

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
    assert!(saw_ready_after_progress, "status={:?}", manager.status(Some(&repo)));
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
    std::fs::write(repo.join("src/api.ts"), "export function greet() { return 0; }\n").unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();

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
    tokio::time::sleep(Duration::from_millis(300)).await;
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    let messages: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let changes: Vec<&serde_json::Value> = messages
        .iter()
        .filter(|m| m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didChange"))
        .collect();
    assert!(!changes.is_empty(), "expected didChange messages");
    let last_change = changes.last().unwrap();
    let last_text = last_change["params"]["contentChanges"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(last_text.contains("return 5;"), "last change was stale: {last_text}");
    let saves = messages
        .iter()
        .filter(|m| m.get("method").and_then(|v| v.as_str()) == Some("textDocument/didSave"))
        .count();
    assert_eq!(saves, changes.len(), "each coalesced change should be saved");

    std::fs::remove_file(repo.join("src/api.ts")).unwrap();
    manager.sync_paths(&repo, &["src/api.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(log.contains("textDocument/didClose"), "expected didClose after delete: {log}");
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_temp_open_collects_and_closes_candidate_diagnostics() {
    let root = std::env::temp_dir().join(format!("topo_lsp_temp_open_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/api.ts"), "export const api = 1;\n").unwrap();
    std::fs::write(repo.join("src/caller.ts"), "export const BROKEN = 1;\n").unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();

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

    let diagnostics = manager
        .collect_diagnostics_with_temp_open(
            &repo,
            &["src/caller.ts".to_string()],
            Duration::from_millis(120),
        )
        .await;
    assert!(
        diagnostics
            .iter()
            .any(|diag| diag.file == "src/caller.ts" && diag.message == "broken syntax"),
        "diagnostics={diagnostics:?}"
    );
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        manager.diagnostics_for_repo(&repo).is_empty(),
        "temporary diagnostics should be cleared after closing candidate files"
    );
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(log.contains("textDocument/didClose"), "expected didClose for temp candidate");
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_semantic_resolution_and_grep_annotation_work() {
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
    for args in [vec!["init"], vec!["config", "user.email", "t@e.com"], vec!["config", "user.name", "T"]] {
        std::process::Command::new("git").current_dir(&repo).args(args).status().unwrap();
    }
    std::fs::write(repo.join(".gitignore"), "").unwrap();
    std::process::Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap();
    std::process::Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap();

    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();
    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.status(Some(&repo)).iter().any(|s| s.state == LspServerState::Ready) { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));

    let mut cache = analysis_cache::RepoIndexCache::new();
    cache.get_or_refresh(&repo).unwrap();
    std::fs::write(repo.join("src/api.ts"), api_v2).unwrap();
    cache.sync_paths(&repo, &["src/api.ts".to_string()]).unwrap();
    let delta = {
        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        let request = {
            let index = cache.get_cached_index(&repo).unwrap();
            build_semantic_request(&repo, index, &delta)
        };
        let outcome = manager.semantic_enrichment(&repo, &request, Duration::from_millis(1000)).await;
        let mut delta = delta;
        outcome.apply_to_delta(&mut delta);
        assert!(outcome.resolution.edges.iter().any(|e| e.from == "sym:src/caller.ts:run" && e.to == "sym:src/api.ts:greet" && e.kind == change_model::EdgeKind::Calls), "edges={:?}", outcome.resolution.edges);
        assert_eq!(outcome.resolution.language_keys.contains("ts"), true);
        assert!(delta.nodes.iter().any(|n| n.id == "sym:src/caller.ts:run" && n.role == change_model::NodeRole::Context));
        assert!(delta.edges.iter().any(|e| e.from == "sym:src/caller.ts:run" && e.to == "sym:src/api.ts:greet" && e.resolution == change_model::Resolution::Exact));
        delta
    };
    let _ = delta;

    // Grep annotation via LSP definition.
    let return_line_start = caller.find("  return").unwrap();
    let return_greet = caller[return_line_start..].find("greet").unwrap() + return_line_start;
    let hits = vec![code_analysis::search::SearchHit {
        path: "src/caller.ts".to_string(),
        line: 3,
        line_byte_start: return_line_start,
        line_byte_end: caller.find("}\n").unwrap() - 1,
        line_text: "  return greet();".to_string(),
        match_ranges: vec![(return_greet, return_greet + 5)],
    }];
    let mut report = code_analysis::search::SearchReport::unannotated(&hits);
    let snapshot = cache.semantic_snapshot(&repo).unwrap();
    let note = manager.annotate_search_report(&repo, &mut report, &snapshot, Duration::from_millis(1000)).await;
    assert!(note.is_none(), "note={note:?}");
    assert!(matches!(report.hits[0].enrichment, Some(code_analysis::search::SearchEnrichment::Ref { .. })), "{:?}", report.hits[0].enrichment);

    // Hits already resolved by tree-sitter should not issue LSP definition requests.
    let definition_requests_before = std::fs::read_to_string(repo.join("fake_lsp.log"))
        .unwrap_or_default()
        .matches("\"method\": \"textDocument/definition\"")
        .count();
    report.hits[0].enrichment = Some(code_analysis::search::SearchEnrichment::Import);
    report.hits[0].has_unresolved_ref = false;
    let note = manager.annotate_search_report(&repo, &mut report, &snapshot, Duration::from_millis(1000)).await;
    assert!(note.is_none(), "note={note:?}");
    let definition_requests_after = std::fs::read_to_string(repo.join("fake_lsp.log"))
        .unwrap_or_default()
        .matches("\"method\": \"textDocument/definition\"")
        .count();
    assert_eq!(
        definition_requests_before, definition_requests_after,
        "tree-sitter-resolved hits should skip LSP definition requests"
    );

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn fake_lsp_grep_references_inversion_and_budget_coverage() {
    use code_analysis::search::{SearchEnrichment, SearchHit, SearchReport};
    let root = std::env::temp_dir().join(format!("topo_lsp_grep_refs_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let api = "export function greet() { return 1; }\n";
    let caller = "import { greet } from './api';\nexport function run() {\n  return greet();\n}\n";
    std::fs::write(repo.join("src/api.ts"), api).unwrap();
    std::fs::write(repo.join("src/caller.ts"), caller).unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();
    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));
    let mut cache = analysis_cache::RepoIndexCache::new();
    cache.get_or_refresh(&repo).unwrap();
    let snapshot = cache.semantic_snapshot(&repo).unwrap();
    let api_greet = api.find("greet").unwrap();
    let call_start = caller.find("  return").unwrap();
    let call_greet = caller[call_start..].find("greet").unwrap() + call_start;
    let hits = vec![
        SearchHit {
            path: "src/api.ts".to_string(),
            line: 1,
            line_byte_start: 0,
            line_byte_end: api.len(),
            line_text: api.trim_end().to_string(),
            match_ranges: vec![(api_greet, api_greet + 5)],
        },
        SearchHit {
            path: "src/caller.ts".to_string(),
            line: 3,
            line_byte_start: call_start,
            line_byte_end: caller.find("}\n").unwrap(),
            line_text: "  return greet();".to_string(),
            match_ranges: vec![(call_greet, call_greet + 5)],
        },
    ];
    let mut report = SearchReport::unannotated(&hits);
    let def_symbol = snapshot
        .symbol_by_id("sym:src/api.ts:greet")
        .expect("symbol")
        .search_symbol();
    report.hits[0].enrichment = Some(SearchEnrichment::Def { symbol: def_symbol });
    report.hits[1].has_unresolved_ref = true;
    let note = manager
        .annotate_search_report(&repo, &mut report, &snapshot, Duration::from_millis(1000))
        .await;
    assert!(note.is_none(), "note={note:?}");
    match &report.hits[1].enrichment {
        Some(SearchEnrichment::Ref { target, .. }) => assert_eq!(target.qualified_name, "greet"),
        other => panic!("expected ref, got {other:?}"),
    }
    let log = std::fs::read_to_string(repo.join("fake_lsp.log")).unwrap_or_default();
    assert!(log.contains("textDocument/references"), "{log}");
    assert!(!log.contains("\"method\": \"textDocument/definition\""), "{log}");

    // Zero budget with an unresolved hit reports explicit partial coverage.
    report.hits[1].enrichment = None;
    report.hits[1].has_unresolved_ref = true;
    let note = manager
        .annotate_search_report(&repo, &mut report, &snapshot, Duration::ZERO)
        .await;
    let note = note.expect("coverage note");
    assert!(note.contains("unverified: LSP budget"), "note={note}");
    assert!(note.contains("exact"), "note={note}");
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}
