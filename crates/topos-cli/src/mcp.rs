use anyhow::Result;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use topos_protocol::{RecommendedView, StructuralHunk};

/// Runs a JSON-RPC 2.0 MCP server over stdio exposing the 4 Topos pull tools:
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
        }
    ])
}

fn dispatch_tool(default_repo: &PathBuf, name: &str, args: &Value) -> Result<String> {
    let repo = args
        .get("repo")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_repo.clone());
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

            let mut out = format!(
                "Node: {} ({})\nid: {}\nops: {:?}\nrecommended_view: {:?}\n",
                node.qualified_name, node.handle, node.id, node.ops, node.recommended_view
            );
            if let Some(p) = node.preservation_ratio {
                out.push_str(&format!("preservation: {:.0}%\n", p * 100.0));
            }

            let use_structural = match view {
                "structural" => !node.structural_hunks.is_empty(),
                "text_diff" => false,
                _ => {
                    node.recommended_view == RecommendedView::Structural
                        && !node.structural_hunks.is_empty()
                }
            };

            if use_structural {
                out.push_str("\n--- Structural View ---\n");
                for h in &node.structural_hunks {
                    out.push_str(&format_structural_hunk(h));
                    out.push('\n');
                }
            }
            if let Some(diff) = &node.text_diff {
                if !use_structural {
                    out.push_str("\n--- Text Diff ---\n");
                    out.push_str(diff);
                }
            }
            Ok(out)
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

fn format_structural_hunk(h: &StructuralHunk) -> String {
    match h {
        StructuralHunk::Wrapper {
            wrapper_kind,
            outer_lines,
            preserved_before_lines,
            preserved_after_lines,
            preserved_line_count,
        } => format!(
            "[WRAPPED in {wrapper_kind}] lines {}..{} (preserved {preserved_line_count} unchanged lines: before {}..{} -> after {}..{})",
            outer_lines.0,
            outer_lines.1,
            preserved_before_lines.0,
            preserved_before_lines.1,
            preserved_after_lines.0,
            preserved_after_lines.1
        ),
        StructuralHunk::Unwrapper {
            removed_wrapper_kind,
            preserved_line_count,
            ..
        } => format!("[UNWRAPPED {removed_wrapper_kind}] preserved {preserved_line_count} unchanged lines"),
        StructuralHunk::UnchangedBlock {
            before_lines,
            after_lines,
            line_count,
        } => format!(
            "[UNCHANGED {line_count} lines] before {}..{} -> after {}..{}",
            before_lines.0, before_lines.1, after_lines.0, after_lines.1
        ),
        StructuralHunk::Inserted {
            after_lines,
            snippet,
        } => format!("[INSERTED lines {}..{}]\n{snippet}", after_lines.0, after_lines.1),
        StructuralHunk::Deleted {
            before_lines,
            snippet,
        } => format!("[DELETED lines {}..{}]\n{snippet}", before_lines.0, before_lines.1),
        StructuralHunk::LiteralDiff {
            node_kind,
            after_lines,
            diff,
            ..
        } => format!("[LITERAL DIFF ({node_kind}) lines {}..{}]\n{diff}", after_lines.0, after_lines.1),
    }
}
