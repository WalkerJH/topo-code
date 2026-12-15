use super::output::{slice_head_lines, slice_tail_lines, truncate_output};
use super::path::resolve_path;
use crate::output_store::OutputStore;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const SHELL_EXTERNALIZE_THRESHOLD_BYTES: usize = 16_384;
const SHELL_PREVIEW_HEAD_BYTES: usize = 2_048;
const SHELL_PREVIEW_TAIL_BYTES: usize = 2_048;

pub(super) async fn tool_shell(
    repo: &Path,
    output_store: Option<&OutputStore>,
    args: &Value,
) -> Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing required parameter: command"))?;
    let workdir = match args.get("workdir").and_then(|v| v.as_str()) {
        Some(w) => resolve_path(repo, w)?,
        None => repo.to_path_buf(),
    };
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(60_000)
        .min(300_000);

    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-c").arg(command).current_dir(&workdir);
    cmd.kill_on_drop(true);

    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("command timed out after {timeout_ms}ms"))??;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let code = out.status.code().unwrap_or(-1);

    let mut body = String::new();
    if !stdout.is_empty() {
        body.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&stderr);
    }

    if body.len() <= SHELL_EXTERNALIZE_THRESHOLD_BYTES {
        let mut res = format!("exit_code: {code}\n");
        res.push_str(&body);
        return Ok(res);
    }

    if let Some(store) = output_store {
        let label = format!("shell: {}", inline_preview(command, 80));
        let indexed = store.index_output(&label, &body)?;
        let head = slice_head_lines(&body, SHELL_PREVIEW_HEAD_BYTES);
        let tail = slice_tail_lines(&body, SHELL_PREVIEW_TAIL_BYTES);

        let mut res = format!("exit_code: {code}\n");
        res.push_str(&head);
        if !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str(&format!(
            "\n... ({} bytes, {} lines, {} chunks externalized as `{}`; use `search_output` with `source: \"{}\"` and `queries: [...]` to inspect specific parts) ...\n\n",
            indexed.raw_bytes, indexed.total_lines, indexed.chunk_count, indexed.source_id, indexed.source_id
        ));
        res.push_str(&tail);
        return Ok(res);
    }

    // Fallback when no OutputStore is attached
    let mut res = format!("exit_code: {code}\n");
    if !stdout.is_empty() {
        res.push_str(&truncate_output(&stdout, 12_000));
    }
    if !stderr.is_empty() {
        if !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str("[stderr]\n");
        res.push_str(&truncate_output(&stderr, 6_000));
    }
    Ok(res)
}

fn inline_preview(s: &str, max_chars: usize) -> String {
    let single_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut out: String = single_line.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}
