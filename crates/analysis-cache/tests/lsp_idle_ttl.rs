use analysis_cache::LanguagePackRegistry;
use analysis_cache::lsp::{LspManager, LspServerState};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn write_idle_server(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = r#"#!/usr/bin/env python3
import sys, json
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
async fn idle_sessions_shut_down_after_ttl() {
    // This integration test lives in its own process, so mutating the test environment
    // cannot race with other LSP tests.
    unsafe {
        std::env::set_var("TOPO_CODE_LSP_IDLE_TTL_MS", "100");
        std::env::set_var("TOPO_CODE_LSP_SUPERVISOR_MS", "50");
    }
    let root = std::env::temp_dir().join(format!("topo_lsp_ttl_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/api.ts"), "export const x = 1;\n").unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_idle_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(
        data.join("language-packs/state.json"),
        r#"{"initialized":true,"installed":{"typescript":true}}"#,
    )
    .unwrap();

    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    let mut pid = None;
    for _ in 0..100 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next()
            && matches!(status.state, LspServerState::Idle | LspServerState::Ready)
        {
            pid = status.pid;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(pid.is_some(), "server did not become ready");

    let mut stopped = false;
    for _ in 0..150 {
        if let Some(status) = manager.status(Some(&repo)).into_iter().next()
            && status.state == LspServerState::Stopped
        {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        stopped,
        "session did not shut down after idle TTL: {:?}",
        manager.status(Some(&repo))
    );
    if let Some(pid) = pid {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "idle language server process {pid} was not reaped");
    }
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}
