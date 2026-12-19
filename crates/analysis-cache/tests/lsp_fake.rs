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

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}
