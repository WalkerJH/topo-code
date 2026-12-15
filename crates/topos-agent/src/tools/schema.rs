use serde_json::{Value, json};

const ARTIFACT_NOTE: &str =
    "Large outputs are saved to a scratch file; use `read_text` or `grep` on that path to inspect more.";

pub fn tool_definitions() -> Value {
    tool_definitions_with_options(false)
}

pub fn tool_definitions_with_options(include_web_tools: bool) -> Value {
    let mut defs = match json!([
        {
            "type": "function",
            "function": {
                "name": "read_symbol",
                "description": "Read a code symbol (function, method, struct, class, type, etc.) by name or id. Returns the symbol's source body with line numbers plus a compact reference summary (callers, callees, type_refs). Pass `include` to expand full `signature`, `imports`, `callers`, `callees`, or `type_refs` sections alongside the body. Supports symbol names (`NodeDelta`, `Type::method`, `Type.method`), canonical ids (`sym:path:name`), or file-scoped addresses (`path::symbol`).",
                "parameters": {
                    "type": "object",
                    "required": ["symbol"],
                    "properties": {
                        "symbol": { "type": "string", "description": "Symbol name, qualified name (`Type::method` or `Type.method`), canonical id (`sym:path:name`), or file-scoped `path::symbol`." },
                        "path": { "type": "string", "description": "Optional file path to disambiguate if multiple files define this symbol." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based line offset within the symbol body." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Max lines of the symbol body to show (default 2000, capped at 64 KB)." },
                        "include": {
                            "type": "array",
                            "uniqueItems": true,
                            "items": {
                                "type": "string",
                                "enum": ["body", "signature", "imports", "callers", "callees", "type_refs"]
                            },
                            "description": "Additional sections to expand alongside the source body (e.g. `[\"callers\", \"callees\"]`). Omit for body + compact reference summary."
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_text",
                "description": "Read raw file contents or a directory listing by file path. Use for non-indexed files, configs, scratch files, imports/module headers, or exact line ranges before editing; for code symbols, prefer `read_symbol`. Supports `path` (optionally with `:line` or `:start-end`), `offset`, and `limit`.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Repo-relative or absolute file or directory path (including scratch files), optionally with `:line` or `:start-end`." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Max lines to read (default 2000, capped at 64 KB)." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit",
                "description": "Edit a file by replacing exact text (`old_string` -> `new_string`), or apply multiple ordered edits to the same file atomically via `edits`. Prefer passing `edits` in one call when making multiple changes to the same file. By default each `old_string` must match uniquely unless `replace_all` is true.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string", "description": "Exact text to replace (for a single edit)" },
                        "new_string": { "type": "string", "description": "Replacement text (for a single edit)" },
                        "replace_all": { "type": "boolean", "default": false },
                        "edits": {
                            "type": "array",
                            "description": "Ordered list of edits to apply atomically to `path` in a single call.",
                            "items": {
                                "type": "object",
                                "required": ["old_string", "new_string"],
                                "properties": {
                                    "old_string": { "type": "string" },
                                    "new_string": { "type": "string" },
                                    "replace_all": { "type": "boolean", "default": false }
                                }
                            }
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write",
                "description": "Create or overwrite a file with the given content, creating parent directories if needed. Relative paths resolve against the repository root; absolute paths work anywhere. A warning is emitted when writing outside the repository.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "content"],
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Search file contents using regex or literal text matching, respecting .gitignore and .topoagentignore (pass `include_ignored: true` to search gitignored/external/generated files; .topoagentignore paths always stay hidden). Best for string literals, UI labels, CSS, comments, or config. For code symbol usages/callers, prefer `find_references`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string", "description": "Regex or literal text pattern" },
                        "path": { "type": "string", "description": "Optional directory or file to search" },
                        "include": { "type": "string", "description": "Optional glob filter (e.g. '*.rs', '*.ts')" },
                        "case_sensitive": { "type": "boolean", "default": true },
                        "literal": { "type": "boolean", "default": false },
                        "include_ignored": { "type": "boolean", "default": false, "description": "Search files matched by .gitignore (e.g. node_modules, target, vendor). Paths in .topoagentignore always remain hidden." },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "find_references",
                "description": "Find import-scoped callers, callees, and type references of a code symbol, filtering out comments, strings, and unrelated same-name symbols. Prefer this over `grep` for symbol usages.",
                "parameters": {
                    "type": "object",
                    "required": ["symbol"],
                    "properties": {
                        "symbol": { "type": "string", "description": "Symbol name or qualified name (e.g. `MyStruct::new` or `MyStruct.new`)" },
                        "path": { "type": "string", "description": "Optional file path to disambiguate if multiple files define this symbol" },
                        "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers", "description": "Which references to return (default: callers)" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find file paths matching a glob pattern (e.g. 'crates/**/*.rs'), respecting .gitignore and .topoagentignore (pass `include_ignored: true` to include gitignored/external/generated files; .topoagentignore paths always stay hidden). To inspect a package's files and symbols, prefer `repo_outline(package=...)`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Optional subdirectory" },
                        "include_ignored": { "type": "boolean", "default": false, "description": "Include files matched by .gitignore (e.g. node_modules, target, vendor). Paths in .topoagentignore always remain hidden." },
                        "limit": { "type": "integer", "default": 100 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": format!("Execute a bash command. Defaults to the repository directory; `workdir` accepts any path (repo-relative or absolute). Use only for tasks other tools can't accomplish. {ARTIFACT_NOTE}"),
                "parameters": {
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "string" },
                        "workdir": { "type": "string" },
                        "timeout_ms": { "type": "integer", "default": 60000 }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "repo_outline",
                "description": "Returns a compact structural outline of the repository grouped by package/crate, listing files and key symbols with line ranges. Pass `package` or `max_lines` to drill down.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "package": { "type": "string", "description": "Optional package root filter (e.g. 'crates/topos-core')" },
                        "max_symbols_per_file": { "type": "integer" },
                        "max_lines": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "review_changes",
                "description": "Inspect uncommitted working-snapshot changes vs current HEAD with Topos as a compact System Graph Delta: changed symbols and edit ops grouped into impact-ordered clusters, public boundary changes, added/removed calls and imports, unchanged-caller warnings, and unmapped files. Use this before writing a commit message for multiple changes landing in one commit or whenever a structural summary of what changed is useful; prefer it over raw `git diff`/`git status` for summary context. Skip it for trivial single-change commits where you already know the change, and don't use it for unrelated git operations like push. If only some working-tree changes are staged, scope the commit message to the staged set (check with git).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "node": { "type": "string", "description": "Optional node handle from the manifest (e.g. 'n1') to inspect that node's detailed structural or text diff." }
                    }
                }
            }
        },
    ]) {
        Value::Array(v) => v,
        _ => unreachable!(),
    };

    if include_web_tools {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": format!("Search the web for up-to-date documentation, APIs, error messages, or external references. Returns ranked URLs with verbatim relevant excerpts. Use `include_domains` to scope to official docs (e.g. `['docs.rs']`). {ARTIFACT_NOTE}"),
                "parameters": {
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": { "type": "string", "description": "Focused search query." },
                        "max_results": { "type": "integer", "default": 5, "minimum": 1, "maximum": 10, "description": "Number of results to return (default 5, max 10)." },
                        "include_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of domains to restrict results to (e.g. ['docs.rs', 'github.com'])."
                        },
                        "exclude_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of domains to exclude."
                        },
                        "recency": {
                            "type": "string",
                            "enum": ["day", "week", "month", "year"],
                            "description": "Optional freshness filter."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["fast", "deep"],
                            "default": "fast",
                            "description": "Use 'fast' (default) for concise excerpts or 'deep' for broader coverage."
                        }
                    }
                }
            }
        }));
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_fetch",
                "description": format!("Fetch a known public HTTP/HTTPS URL and extract its content as clean Markdown. Large pages return a heading outline + file path (or matching sections directly if `query` is provided). {ARTIFACT_NOTE}"),
                "parameters": {
                    "type": "object",
                    "required": ["url"],
                    "properties": {
                        "url": { "type": "string", "description": "Public http:// or https:// URL to fetch." },
                        "query": { "type": "string", "description": "Optional search term to extract matching sections from a large page directly instead of returning its outline." }
                    }
                }
            }
        }));
    }

    Value::Array(defs)
}
