use serde_json::{Value, json};

pub fn tool_definitions() -> Value {
    tool_definitions_with_options(false)
}

pub fn tool_definitions_with_options(include_web_tools: bool) -> Value {
    let mut defs = match json!([
        {
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read source from a repo by semantic or physical address. Every call MUST include an address (`path` or `symbol`/`name`); `include`, `offset`, and `limit` only modify the addressed read and can never replace the address on their own. If a read fails for a missing address, re-issue the same call with the same `include`/`offset`/`limit` plus the intended address. Omit `include` to get only the source body. When you pass `include`, it exactly determines the sections returned; include `body` if you also want source text. Valid sections: `body`, `signature`, `imports`, `callers`, `callees`, `type_refs` (emitted in this fixed order). Prefer a single `read` call to combine related sections. Address forms (tolerant parser): a symbol name (`NodeDelta`, `ToposStore.output_store`, `Type::method`, `Type.method`); a canonical id (`sym:path:name`); a file with optional line range (`src/lib.rs`, `src/lib.rs:40-60`, `src/lib.rs:40`); or a file-scoped symbol (`src/lib.rs::make_widget`). For path/range reads, `body` and `imports` apply to the file/window, while `signature`, `callers`, `callees`, and `type_refs` resolve to indexed symbols whose spans overlap the selected file/range/window. When a symbol is ambiguous or unresolved, or a path is missing, the tool returns candidate ids/paths as evidence rather than guessing. For whole files, `offset`/`limit` select a 1-based line range (and narrow the symbol-overlap window for `include` sections); only the file head is shown by default and a continuation `offset` is provided when truncated. Files above 1 MiB are truncated with a grep/range nudge.",
                "parameters": {
                    "type": "object",
                    "anyOf": [
                        { "required": ["path"] },
                        { "required": ["symbol"] },
                        { "required": ["name"] }
                    ],
                    "properties": {
                        "path": { "type": "string", "description": "Repo-relative or absolute path, optionally with a `:line`/`:start-end` range or `::symbol` scope (address string). Required unless `symbol`/`name` is supplied." },
                        "symbol": { "type": "string", "description": "Symbol name, qualified name, canonical id (`sym:path:name`), or file-scoped `path::symbol`. Required unless `path` or `name` is supplied." },
                        "name": { "type": "string", "description": "Alias for `symbol`. Required unless `path` or `symbol` is supplied." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based starting line; for whole files selects a line from the file head (and narrows the `include` symbol window), for symbol reads it offsets into the symbol body (relative to its start). Must accompany `path` or `symbol`/`name`." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Max lines; for whole files caps lines read from the offset (and narrows the `include` symbol window), for symbol reads caps the body lines shown (default 2000, capped at 64 KB). Must accompany `path` or `symbol`/`name`." },
                        "include": {
                            "type": "array",
                            "uniqueItems": true,
                            "items": {
                                "type": "string",
                                "enum": ["body", "signature", "imports", "callers", "callees", "type_refs"]
                            },
                            "description": "Sections to return. Omit for body only; otherwise list every desired section, including `body` when source text is wanted. Emitted in fixed order."
                        }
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
                "description": "Execute a bash command. Defaults to the repository directory; `workdir` accepts any path (repo-relative or absolute).",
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
                "description": "Inspect uncommitted changes (or a git ref range) with Topos as a compact System Graph Delta: changed symbols and edit ops grouped into impact-ordered clusters, public boundary changes, added/removed calls and imports, unchanged-caller warnings, and unmapped files. Use this before writing a commit message for multiple changes landing in one commit or whenever a structural summary of what changed is useful; prefer it over raw `git diff`/`git status` for summary context. Skip it for trivial single-change commits where you already know the change, and don't use it for unrelated git operations like push. If only some working-tree changes are staged, scope the commit message to the staged set (check with git).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "base": { "type": "string", "description": "Base git ref to compare from (default: HEAD)." },
                        "head": { "type": "string", "description": "Optional head git ref (branch, commit, etc.). Omit to inspect the working tree (staged + unstaged + untracked)." },
                        "node": { "type": "string", "description": "Optional node handle from the manifest (e.g. 'n1') to inspect that node's detailed structural or text diff." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_output",
                "description": "Search externalized tool outputs (such as large `shell` outputs) stored in the session FTS5 index, or read a specific line range by `source` + `offset`/`limit`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "queries": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Search terms or phrases to look up in the indexed output."
                        },
                        "query": {
                            "type": "string",
                            "description": "Single search term or phrase (alternative to `queries`)."
                        },
                        "source": {
                            "type": "string",
                            "description": "Source ID filter (e.g. 's1'). Required when using `offset`/`limit` without queries."
                        },
                        "offset": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based starting line number to read sequentially from `source` (when no queries are given)."
                        },
                        "limit": {
                            "type": "integer",
                            "default": 5,
                            "description": "Max matching chunks per query (default 5, max 20), or max lines when using `offset` (default 80, max 400)."
                        }
                    }
                }
            }
        }
    ]) {
        Value::Array(v) => v,
        _ => unreachable!(),
    };

    if include_web_tools {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web for up-to-date documentation, APIs, error messages, or external references. Returns ranked URLs with verbatim relevant excerpts. Use `include_domains` to scope to official docs (e.g. `['docs.rs']`).",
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
                "description": "Fetch a known public HTTP/HTTPS URL and extract its content as clean Markdown. Large pages are automatically indexed into `OutputStore` and return a heading outline + `source_id` for `search_output` (or matching sections directly if `query` is provided).",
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
