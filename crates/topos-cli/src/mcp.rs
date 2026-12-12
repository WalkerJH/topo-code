use anyhow::Result;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use topos_protocol::RecommendedView;

/// Runs a JSON-RPC 2.0 MCP server over stdio exposing delta inspection and repository exploration tools.
pub fn run_mcp_server(default_repo: PathBuf) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut index_cache = topos_core::RepoIndexCache::new();

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(stdout, "{err}")?;
                stdout.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");

        // Notifications have no `id` and expect no response.
        let Some(id) = id else {
            continue;
        };

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "topos",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tool_definitions() }
            }),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(json!({}));
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match dispatch_tool(&default_repo, &mut index_cache, name, &args) {
                    Ok(text) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }]
                        }
                    }),
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "isError": true,
                            "content": [{ "type": "text", "text": format!("Error: {e}") }]
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }

    Ok(())
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_manifest",
            "description": "Returns a compact System Graph Delta manifest of code changes grouped by impact (boundary, logic, mechanical, unmapped), with short node handles (n1, n2, ...). Use get_node_diff or get_neighborhood to inspect specific nodes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": { "type": "string", "description": "Optional repository path (defaults to server repo)" },
                    "base": { "type": "string", "description": "Base git ref (default: HEAD)" },
                    "head": { "type": "string", "description": "Optional head git ref (omit for working tree incl. staged+unstaged+untracked)" }
                }
            }
        },
        {
            "name": "get_node_diff",
            "description": "Returns the structural or text diff for a specific node handle (e.g. n1) or canonical id from the System Graph Delta.",
            "inputSchema": {
                "type": "object",
                "required": ["node_id"],
                "properties": {
                    "node_id": { "type": "string", "description": "Node handle (e.g. n1) or canonical id" },
                    "view": { "type": "string", "enum": ["auto", "structural", "text_diff"], "description": "View mode (default: auto)" },
                    "repo": { "type": "string" },
                    "base": { "type": "string" },
                    "head": { "type": "string" }
                }
            }
        },
        {
            "name": "get_neighborhood",
            "description": "Returns callers and/or callees of a node (including unchanged repo-wide callers) along with their source code snippets.",
            "inputSchema": {
                "type": "object",
                "required": ["node_id"],
                "properties": {
                    "node_id": { "type": "string", "description": "Node handle (e.g. n1) or canonical id" },
                    "direction": { "type": "string", "enum": ["callers", "callees", "both"], "description": "Traversal direction (default: both)" },
                    "repo": { "type": "string" },
                    "base": { "type": "string" },
                    "head": { "type": "string" }
                }
            }
        },
        {
            "name": "get_unmapped_diff",
            "description": "Returns the raw unified diff for a file listed under Unmapped in the System Graph Delta.",
            "inputSchema": {
                "type": "object",
                "required": ["file"],
                "properties": {
                    "file": { "type": "string", "description": "Relative file path" },
                    "repo": { "type": "string" },
                    "base": { "type": "string" },
                    "head": { "type": "string" }
                }
            }
        },
        {
            "name": "repo_outline",
            "description": "Returns a compact structural outline of the repository grouped by package/crate, listing files and key symbols with line ranges. On large repos, pass max_lines or package to keep output compact.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": { "type": "string", "description": "Optional repository path (defaults to server repo)" },
                    "max_symbols_per_file": { "type": "integer", "description": "Max symbols shown per file (default: 10)" },
                    "max_lines": { "type": "integer", "description": "Optional line budget; when exceeded, ranks files and symbols by reference centrality" },
                    "package": { "type": "string", "description": "Optional package root filter (e.g. apps/studio)" }
                }
            }
        },
        {
            "name": "read_symbol",
            "description": "Reads the exact source span of a symbol (plus the file's imports) by canonical id, qualified_name, or unique symbol name. Use this to inspect reference functions/types in files you are NOT editing, avoiding full-file reads.",
            "inputSchema": {
                "type": "object",
                "required": ["symbol"],
                "properties": {
                    "symbol": { "type": "string", "description": "Canonical id (sym:...), qualified_name, or unique symbol name" },
                    "repo": { "type": "string" }
                }
            }
        },
        {
            "name": "symbol_neighborhood",
            "description": "Returns import-scoped callers, type references, and outgoing callees for a symbol in one call, filtering out unrelated same-named symbols and comments. Useful for impact analysis before modifying a shared or commonly named function/type.",
            "inputSchema": {
                "type": "object",
                "required": ["symbol"],
                "properties": {
                    "symbol": { "type": "string", "description": "Canonical id (sym:...), qualified_name, or unique symbol name" },
                    "direction": { "type": "string", "enum": ["callers", "callees", "both"], "description": "Traversal direction (default: both)" },
                    "repo": { "type": "string" }
                }
            }
        }
    ])
}

fn dispatch_tool(
    default_repo: &Path,
    index_cache: &mut topos_core::RepoIndexCache,
    name: &str,
    args: &Value,
) -> Result<String> {
    let repo = args
        .get("repo")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_repo.to_path_buf());

    match name {
        "repo_outline" => {
            let max_syms = args
                .get("max_symbols_per_file")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let max_lines = args
                .get("max_lines")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let package = args.get("package").and_then(|v| v.as_str());
            let index = index_cache.get_or_refresh(&repo)?;
            return Ok(index.repo_outline_with_options(max_syms, max_lines, package));
        }
        "read_symbol" => {
            let symbol = args
                .get("symbol")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: symbol"))?;
            let index = index_cache.get_or_refresh(&repo)?;
            return index.read_symbol(&repo, symbol);
        }
        "symbol_neighborhood" => {
            let symbol = args
                .get("symbol")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: symbol"))?;
            let direction = args
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("both");
            let index = index_cache.get_or_refresh(&repo)?;
            return index.symbol_neighborhood(symbol, direction);
        }
        _ => {}
    }

    let base = args
        .get("base")
        .and_then(|v| v.as_str())
        .unwrap_or("HEAD");
    let head = args.get("head").and_then(|v| v.as_str());

    let delta = topos_core::compute_delta(&repo, base, head)?;

    match name {
        "get_manifest" => Ok(delta.to_manifest()),
        "get_node_diff" => {
            let node_id = args
                .get("node_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: node_id"))?;
            let view = args.get("view").and_then(|v| v.as_str()).unwrap_or("auto");
            let Some(node) = topos_core::find_node(&delta, node_id) else {
                anyhow::bail!("node '{node_id}' not found in delta");
            };

            let view_override = match view {
                "structural" => Some(RecommendedView::Structural),
                "text_diff" => Some(RecommendedView::TextDiff),
                _ => None,
            };

            Ok(topos_protocol::manifest::format_node_diff(node, view_override))
        }
        "get_neighborhood" => {
            let node_id = args
                .get("node_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: node_id"))?;
            let direction = args
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("both");
            let res = topos_core::get_neighborhood(&delta, &repo, node_id, direction)?;
            Ok(serde_json::to_string_pretty(&res)?)
        }
        "get_unmapped_diff" => {
            let file = args
                .get("file")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: file"))?;
            let Some(raw) = delta.unmapped_hunks.iter().find(|u| u.file == file) else {
                anyhow::bail!("unmapped file '{file}' not found in delta");
            };
            Ok(raw.unified_diff.clone())
        }
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};

    static MCP_TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

    fn init_temp_repo() -> PathBuf {
        let id = MCP_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "topos_mcp_cache_test_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();

        assert!(Command::new("git").current_dir(&dir).args(["init"]).status().unwrap().success());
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

    fn write_and_bump_mtime(path: &Path, content: &str, bump_secs: u64) {
        std::fs::write(path, content).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let meta = file.metadata().unwrap();
        let next_mtime = meta
            .modified()
            .unwrap_or_else(|_| SystemTime::now())
            + Duration::from_secs(bump_secs);
        file.set_modified(next_mtime).unwrap();
    }

    #[test]
    fn mcp_dispatch_reuses_and_incrementally_refreshes_repo_index_cache() {
        let repo = init_temp_repo();
        std::fs::write(repo.join("src/helper.rs"), "pub fn ping() -> i32 { 1 }\n").unwrap();
        std::fs::write(
            repo.join("src/main.rs"),
            "mod helper;\nfn run() -> i32 { helper::ping() }\n",
        )
        .unwrap();

        let mut cache = topos_core::RepoIndexCache::new();

        let out1 = dispatch_tool(&repo, &mut cache, "repo_outline", &json!({})).unwrap();
        assert!(out1.contains("pub fn ping"));

        // Modified file is refreshed incrementally
        write_and_bump_mtime(
            &repo.join("src/helper.rs"),
            "pub fn pong() -> i32 { 2 }\n",
            5,
        );
        let out2 = dispatch_tool(&repo, &mut cache, "repo_outline", &json!({})).unwrap();
        assert!(out2.contains("pub fn pong"));
        assert!(!out2.contains("pub fn ping"));

        // Deleted file is evicted
        std::fs::remove_file(repo.join("src/helper.rs")).unwrap();
        let out3 = dispatch_tool(&repo, &mut cache, "repo_outline", &json!({})).unwrap();
        assert!(!out3.contains("src/helper.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }
}
