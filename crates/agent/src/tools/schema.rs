use serde_json::{Value, json};

const INCLUDE_IGNORED_NOTE: &str =
    "Also search files ignored by `.gitignore` (e.g. build output or dependencies). Paths in `.topoagentignore` remain hidden.";

pub fn tool_definitions_with_options(include_web_tools: bool) -> Value {
    // `web_search` is gated on a configured search provider; `web_fetch` is always available.
    let mut defs = match json!([
        {
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file or list a directory. For a repository overview, use `repo_outline`; for symbol usages, use `find_references`.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Path to a file or directory, relative to the repository root or absolute, optionally with `:line` or `:start-end` for a line range." },
                        "offset": { "type": "integer", "minimum": 1, "description": "1-based line number to start reading from." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum number of lines to read (default 2000; output capped at 64 KB)." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit",
                "description": "Edit a file by replacing exact text. Use `old_string` and `new_string` for a single edit, or `edits` for multiple ordered edits applied together (all or nothing). Prefer `edits` when changing the same file multiple times. Each `old_string` must match exactly once unless `replace_all` is true.",
                "parameters": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file to edit, relative to the repository root or absolute." },
                        "old_string": { "type": "string", "description": "Exact text to replace (for a single edit)." },
                        "new_string": { "type": "string", "description": "Replacement text (for a single edit)." },
                        "replace_all": { "type": "boolean", "default": false, "description": "Replace every match instead of requiring a unique match." },
                        "edits": {
                            "type": "array",
                            "description": "Ordered edits to apply together in a single call; use this instead of `old_string`/`new_string`.",
                            "items": {
                                "type": "object",
                                "required": ["old_string", "new_string"],
                                "properties": {
                                    "old_string": { "type": "string", "description": "Exact text to replace." },
                                    "new_string": { "type": "string", "description": "Replacement text." },
                                    "replace_all": { "type": "boolean", "default": false, "description": "Replace every match instead of requiring a unique match." }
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
                "description": "Create or overwrite a file with `content`, creating parent directories as needed. Relative paths resolve against the repository root; absolute paths are allowed, with a warning when writing outside the repository.",
                "parameters": {
                    "type": "object",
                    "required": ["path", "content"],
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file to create or overwrite, relative to the repository root or absolute." },
                        "content": { "type": "string", "description": "Full file content to write." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Search file contents by regex or literal text. Respects `.gitignore` and `.topoagentignore` by default. Use for text patterns, comments, and config; for symbol usages, use `find_references`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string", "description": "Regular expression, or literal text when `literal` is true." },
                        "path": { "type": "string", "description": "Directory or file to search, relative to the repository root or absolute; defaults to the repository root." },
                        "include": { "type": "string", "description": "Glob filter matched against file names or paths (e.g. `*.md`)." },
                        "case_sensitive": { "type": "boolean", "default": true, "description": "Whether matching is case-sensitive." },
                        "literal": { "type": "boolean", "default": false, "description": "Treat `pattern` as literal text instead of a regular expression." },
                        "include_ignored": { "type": "boolean", "default": false, "description": INCLUDE_IGNORED_NOTE },
                        "limit": { "type": "integer", "default": 100, "description": "Maximum number of matching lines to return." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "find_references",
                "description": "Find direct callers, callees, and type references of a code symbol using an AST. Unlike `grep`, this filters out code comments and coincidental matches.",
                "parameters": {
                    "type": "object",
                    "required": ["symbol"],
                    "properties": {
                        "symbol": { "type": "string", "description": "Symbol name or qualified name (e.g. `Parent.child`)." },
                        "path": { "type": "string", "description": "File path to narrow ambiguous matches." },
                        "direction": { "type": "string", "enum": ["callers", "callees", "both"], "default": "callers", "description": "Which references to return." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find file paths matching a glob pattern. Respects `.gitignore` and `.topoagentignore` by default. For a package's overall files and symbols, use `repo_outline`.",
                "parameters": {
                    "type": "object",
                    "required": ["pattern"],
                    "properties": {
                        "pattern": { "type": "string", "description": "Glob pattern (e.g. `src/**/*`)." },
                        "path": { "type": "string", "description": "Directory to search under, relative to the repository root or absolute; defaults to the repository root." },
                        "include_ignored": { "type": "boolean", "default": false, "description": INCLUDE_IGNORED_NOTE },
                        "limit": { "type": "integer", "default": 100, "description": "Maximum number of file paths to return." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Run a bash command. Use only for tasks other tools cannot accomplish.",
                "parameters": {
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "string", "description": "Bash command to run." },
                        "workdir": { "type": "string", "description": "Working directory for the command, relative to the repository root or absolute; defaults to the repository root." },
                        "timeout_ms": { "type": "integer", "default": 60000, "description": "Timeout in milliseconds (default 60000, max 300000)." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "repo_outline",
                "description": "Show a compact structural outline of the repository's own source code files, grouped by package, listing files and key symbols with line ranges. Filter by `package`, or limit output with `max_symbols_per_file` and `max_lines`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "package": { "type": "string", "description": "Only include files under this package root (e.g. `path/to/package`)." },
                        "max_symbols_per_file": { "type": "integer", "description": "Maximum symbols to show per file (default 10)." },
                        "max_lines": { "type": "integer", "description": "Maximum output lines before switching to a ranked summary." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "review_changes",
                "description": "Inspect uncommitted changes against HEAD as a compact structural summary of changed symbols, calls and imports, public interface changes, affected callers, and file-level changes. Prefer over `git diff` when you want a broad summary of what changed.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "node": { "type": "string", "description": "Pass a handle from a previous summary to inspect that entry. Omit on the first call."}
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
                "description": "Search the web for current documentation, APIs, error messages, or external references. Returns ranked results with URLs and excerpts.",
                "parameters": {
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": { "type": "string", "description": "Search query." },
                        "max_results": { "type": "integer", "default": 5, "minimum": 1, "maximum": 10, "description": "Maximum number of results to return." },
                        "include_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Restrict results to these domains."
                        },
                        "exclude_domains": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Exclude results from these domains."
                        },
                        "recency": {
                            "type": "string",
                            "enum": ["day", "week", "month", "year"],
                            "description": "Only return results from this time range."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["fast", "deep"],
                            "default": "fast",
                            "description": "Use `fast` for concise excerpts or `deep` for broader coverage."
                        }
                    }
                }
            }
        }));
    }
    defs.push(json!({
        "type": "function",
        "function": {
            "name": "web_fetch",
            "description": "Fetch a public HTTP/HTTPS URL and extract its content. HTML is converted to Markdown; JSON responses are rendered as line-oriented RFC 6901 JSON Pointer paths, one leaf per line. Large responses return an outline or matching sections when `query` is provided.",
            "parameters": {
                "type": "object",
                "required": ["url"],
                "properties": {
                    "url": { "type": "string", "description": "Public HTTP or HTTPS URL to fetch." },
                    "query": { "type": "string", "description": "Search term for a large page or JSON response; returns matching sections instead of an outline." },
                    "json_path": { "type": "string", "description": "For JSON responses, an RFC 6901 JSON Pointer selecting a subtree to return (for example `/data/results/0`). Omit or pass an empty string for the whole document." }
                }
            }
        }
    }));

    Value::Array(defs)
}
