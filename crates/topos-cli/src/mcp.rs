use anyhow::Result;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use topos_protocol::RecommendedView;

/// Runs a JSON-RPC 2.0 MCP server over stdio exposing:
/// - `get_manifest`
/// - `get_node_diff`
/// - `get_neighborhood`
/// - `get_unmapped_diff`
pub fn run_mcp_server(default_repo: PathBuf) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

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
                match dispatch_tool(&default_repo, name, &args) {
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
            "description": "Returns a compact structural outline of the repository grouped by package/crate, listing files and key symbols with line ranges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": { "type": "string", "description": "Optional repository path (defaults to server repo)" },
                    "max_symbols_per_file": { "type": "integer", "description": "Max symbols shown per file (default: 10)" }
                }
            }
        },
        {
            "name": "find_symbol",
            "description": "Searches symbols across the repository by name, qualified name, or file path, returning file:line-range, signature, and canonical id.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Symbol name, qualified name, or path substring" },
                    "kind": { "type": "string", "description": "Optional kind filter (fn, method, struct, class, interface, trait, enum, type, const, mod, component)" },
                    "limit": { "type": "integer", "description": "Max results (default: 25)" },
                    "repo": { "type": "string" }
                }
            }
        },
        {
            "name": "read_symbol",
            "description": "Reads the exact source span of a symbol (by canonical id, qualified_name, or unique name) without reading the entire file.",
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
            "description": "Returns repo-wide callers/referencers and/or callees/referenced types for any symbol in the codebase.",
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

fn dispatch_tool(default_repo: &PathBuf, name: &str, args: &Value) -> Result<String> {
    let repo = args
        .get("repo")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_repo.clone());

    match name {
        "repo_outline" => {
            let max_syms = args
                .get("max_symbols_per_file")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
            return Ok(index.repo_outline(max_syms));
        }
        "find_symbol" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: query"))?;
            let kind = args.get("kind").and_then(|v| v.as_str());
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
            return Ok(index.find_symbol(query, kind, limit));
        }
        "read_symbol" => {
            let symbol = args
                .get("symbol")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing required argument: symbol"))?;
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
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
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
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
