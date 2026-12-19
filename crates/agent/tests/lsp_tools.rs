use agent::tools::{ToolContext, execute_tool_with_context};
use analysis_cache::LanguagePackRegistry;
use analysis_cache::lsp::LspManager;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn write_fake_server(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = r#"#!/usr/bin/env python3
import sys, json
def read_msg():
    h={}
    while True:
        line=sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        k,v=line.decode().split(":",1); h[k.lower()]=v.strip()
    return json.loads(sys.stdin.buffer.read(int(h.get("content-length","0"))))
def send(o):
    b=json.dumps(o).encode()
    sys.stdout.buffer.write(b"Content-Length: "+str(len(b)).encode()+b"\r\n\r\n"+b)
    sys.stdout.buffer.flush()
while True:
    m=read_msg()
    if m is None: break
    method=m.get("method"); mid=m.get("id")
    if method=="initialize": send({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{"positionEncoding":"utf-16"}}})
    elif method=="shutdown": send({"jsonrpc":"2.0","id":mid,"result":None})
    elif method=="exit": break
    elif method=="textDocument/didOpen":
        uri=m["params"]["textDocument"]["uri"]
        diags=[]
        if uri.endswith("src/lib.ts"):
            diags=[{"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":3}},"severity":1,"message":"bad line","source":"ts"},
                   {"range":{"start":{"line":4,"character":0},"end":{"line":4,"character":3}},"severity":1,"message":"other bad","source":"ts"},
                   {"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":3}},"severity":2,"message":"warn only","source":"ts"}]
        send({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":diags}})
"#;
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn read_and_grep_stamp_lsp_diagnostics() {
    let root = std::env::temp_dir().join(format!("agent_lsp_diag_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let data = root.join("data");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let source = "export const a = 1;\nexport const BAD = 2;\nexport const c = 3;\nexport const d = 4;\nexport const BAD2 = 5;\n";
    std::fs::write(repo.join("src/lib.ts"), source).unwrap();
    let bin = data.join("language-packs/typescript/node_modules/.bin/typescript-language-server");
    write_fake_server(&bin);
    std::fs::create_dir_all(data.join("language-packs")).unwrap();
    std::fs::write(data.join("language-packs/state.json"), r#"{"initialized":true,"installed":{"typescript":true}}"#).unwrap();
    let registry = Arc::new(Mutex::new(LanguagePackRegistry::open(data).unwrap()));
    let manager = LspManager::new(registry);
    manager.ensure_repo_started(&repo);
    for _ in 0..100 {
        if manager.is_ready_for_repo(&repo) { break; }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(manager.is_ready_for_repo(&repo));
    manager.sync_paths(&repo, &["src/lib.ts".to_string()]);
    tokio::time::sleep(Duration::from_millis(250)).await;
    let diags = manager.diagnostics_for_file(&repo, "src/lib.ts");
    assert_eq!(diags.len(), 3, "diags={diags:?}");

    let index_cache = Mutex::new(analysis_cache::RepoIndexCache::new());
    index_cache.lock().unwrap().get_or_refresh(&repo).unwrap();
    let ctx = ToolContext {
        repo: &repo,
        index_cache: &index_cache,
        http_client: None,
        search_provider: None,
        lsp: Some(&manager),
    };

    let read_visible = execute_tool_with_context(&ctx, "read", r#"{"path":"src/lib.ts","offset":2,"limit":1}"#).await;
    assert!(!read_visible.is_error, "{}", read_visible.output);
    assert!(read_visible.output.contains("^ error: bad line"), "{}", read_visible.output);
    assert!(read_visible.output.contains("L5"), "{}", read_visible.output);
    assert!(read_visible.output.contains("1 more error in file: L5"), "{}", read_visible.output);
    assert!(!read_visible.output.contains("warn only"), "{}", read_visible.output);

    let read_clean = execute_tool_with_context(&ctx, "read", r#"{"path":"src/lib.ts","offset":3,"limit":1}"#).await;
    assert!(!read_clean.is_error, "{}", read_clean.output);
    assert!(!read_clean.output.contains("^ error"), "{}", read_clean.output);
    assert!(read_clean.output.contains("2 more errors"), "{}", read_clean.output);

    let grep = execute_tool_with_context(&ctx, "grep", r#"{"pattern":"BAD"}"#).await;
    assert!(!grep.is_error, "{}", grep.output);
    assert!(grep.output.contains("error: bad line"), "{}", grep.output);
    assert!(grep.output.contains("error: other bad"), "{}", grep.output);
    assert!(!grep.output.contains("warn only"), "{}", grep.output);

    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&root);
}
