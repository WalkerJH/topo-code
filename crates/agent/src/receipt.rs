//! Deterministic Scope Receipts derived from persisted Task transcripts.
//!
//! Counting rules (kept intentionally simple and deterministic):
//!
//! - Only `edit` and `write` tool calls with a successful tool result count.
//!   Tool errors are persisted as `Error: ...` output and are ignored.
//! - `edit` counts lines in `old_string` as deletions and lines in `new_string`
//!   as additions. When `replace_all` is true, the counts are multiplied by the
//!   replacement count reported by the tool output (falling back to 1 when that
//!   count cannot be parsed).
//! - `write` counts lines in `content` as additions and zero deletions, because
//!   the previous on-disk contents are not part of the transcript.
//! - Files are deduplicated by normalized path; `files` is the number of unique
//!   paths successfully touched by `edit` / `write`.

use crate::types::{ChatMessage, ScopeReceipt};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const REPLACEMENT_MARKER: &str = "replacement";

pub fn compute_scope_receipt(messages: &[ChatMessage]) -> Option<ScopeReceipt> {
    let mut pending: HashMap<String, (String, String)> = HashMap::new();
    let mut files: HashSet<String> = HashSet::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;

    for msg in messages {
        if msg.role == "assistant" {
            if let Some(calls) = &msg.tool_calls {
                for tc in calls {
                    pending.insert(
                        tc.id.clone(),
                        (tc.function.name.clone(), tc.function.arguments.clone()),
                    );
                }
            }
            continue;
        }
        if msg.role != "tool" {
            continue;
        }
        let Some(call_id) = msg.tool_call_id.as_deref() else {
            continue;
        };
        let Some((name, arguments)) = pending.remove(call_id) else {
            continue;
        };
        if name != "edit" && name != "write" {
            continue;
        }
        let Some(output) = msg.content.as_deref() else {
            continue;
        };
        if output.trim_start().starts_with("Error:") {
            continue;
        }
        let Ok(args) = serde_json::from_str::<Value>(&arguments) else {
            continue;
        };
        let Some(path) = args.get("path").and_then(Value::as_str) else {
            continue;
        };
        let path = normalize_path(path);
        if path.is_empty() {
            continue;
        }

        if name == "edit" {
            let old_string = args
                .get("old_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            let new_string = args
                .get("new_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            let replace_all = args
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let replacements = if replace_all {
                parse_replacement_count(output).unwrap_or(1)
            } else {
                1
            };
            deletions += count_lines(old_string) * replacements;
            additions += count_lines(new_string) * replacements;
        } else {
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            additions += count_lines(content);
        }
        files.insert(path);
    }

    if files.is_empty() {
        None
    } else {
        Some(ScopeReceipt {
            files: files.len(),
            additions,
            deletions,
        })
    }
}

fn normalize_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let mut trimmed = replaced.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    trimmed.trim_matches('/').to_string()
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn parse_replacement_count(output: &str) -> Option<usize> {
    let marker_idx = output.rfind(REPLACEMENT_MARKER)?;
    let before_marker = &output[..marker_idx];
    let open_paren = before_marker.rfind('(')?;
    let digits: String = before_marker[open_paren + 1..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::compute_scope_receipt;
    use crate::types::{ChatMessage, ToolCall, ToolCallFunction};

    fn call(id: &str, name: &str, arguments: &str) -> ChatMessage {
        ChatMessage::assistant(
            None,
            Some(vec![ToolCall {
                id: id.to_string(),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: name.to_string(),
                    arguments: arguments.to_string(),
                },
            }]),
        )
    }

    #[test]
    fn counts_successful_edits_and_writes_deduping_files() {
        let messages = vec![
            call(
                "c1",
                "edit",
                r#"{"path":"./src/a.rs","old_string":"one\ntwo","new_string":"ONE\nTWO\nTHREE"}"#,
            ),
            ChatMessage::tool_result("c1", "Edited ./src/a.rs (1 replacement)."),
            call(
                "c2",
                "write",
                r#"{"path":"src/b.rs","content":"alpha\nbeta\n"}"#,
            ),
            ChatMessage::tool_result("c2", "Wrote 11 bytes to src/b.rs."),
            call(
                "c3",
                "edit",
                r#"{"path":"src/a.rs","old_string":"x","new_string":"y","replace_all":true}"#,
            ),
            ChatMessage::tool_result("c3", "Edited src/a.rs (3 replacements)."),
            call(
                "c4",
                "edit",
                r#"{"path":"src/c.rs","old_string":"nope","new_string":"y"}"#,
            ),
            ChatMessage::tool_result("c4", "Error: old_string not found in src/c.rs"),
            call("c5", "read", r#"{"path":"src/a.rs"}"#),
            ChatMessage::tool_result("c5", "contents"),
        ];

        let receipt = compute_scope_receipt(&messages).unwrap();
        assert_eq!(receipt.files, 2);
        // c1: 3 additions, 2 deletions; c2: 2 additions; c3: 3 additions, 3 deletions
        assert_eq!(receipt.additions, 8);
        assert_eq!(receipt.deletions, 5);
    }

    #[test]
    fn ignores_failed_edits_and_returns_none_without_edits() {
        let failed = vec![
            call(
                "c1",
                "edit",
                r#"{"path":"src/a.rs","old_string":"one","new_string":"two"}"#,
            ),
            ChatMessage::tool_result(
                "c1",
                "Error: file `src/a.rs` has unsaved changes in the Code editor",
            ),
        ];
        assert_eq!(compute_scope_receipt(&failed), None);
        assert_eq!(compute_scope_receipt(&[]), None);
    }
}
