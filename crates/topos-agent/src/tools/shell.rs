use super::path::resolve_path;
use crate::output_artifacts::OutputArtifacts;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const SHELL_EXTERNALIZE_THRESHOLD_BYTES: usize = 16_384;
const SHELL_PREVIEW_HEAD_BYTES: usize = 2_048;
const SHELL_PREVIEW_TAIL_BYTES: usize = 2_048;

pub(super) async fn tool_shell(
    repo: &Path,
    output_artifacts: Option<&OutputArtifacts>,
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

    if let Some(artifacts) = output_artifacts
        && let Ok(saved) = artifacts.save("shell", "txt", &body)
    {
        let head = slice_head_lines(&body, SHELL_PREVIEW_HEAD_BYTES);
        let tail = slice_tail_lines(&body, SHELL_PREVIEW_TAIL_BYTES);

        let mut res = format!("exit_code: {code}\n");
        res.push_str(&head);
        if !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str(&format!(
            "\n... ({} bytes, {} lines; full output saved to \"{}\" — use `read_text` or `grep` on that path to inspect more) ...\n\n",
            saved.raw_bytes,
            saved.total_lines,
            saved.display_path()
        ));
        res.push_str(&tail);
        return Ok(res);
    }

    // Fallback when no artifact directory is attached.
    let mut res = format!("exit_code: {code}\n");
    if !stdout.is_empty() {
        res.push_str(&truncate_output(&stdout, 12_000));
    }
    if !stderr.is_empty() {
        if !res.is_empty() && !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str("[stderr]\n");
        res.push_str(&truncate_output(&stderr, 6_000));
    }
    Ok(res)
}

fn slice_head_lines(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(nl) = s[..end].rfind('\n') {
        &s[..=nl]
    } else {
        &s[..end]
    }
}

fn slice_tail_lines(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    if let Some(nl) = s[start..].find('\n') {
        &s[start + nl + 1..]
    } else {
        &s[start..]
    }
}

fn truncate_output(s: &str, max_chars: usize) -> String {
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n\n[truncated: showing first {max_chars} of {total_chars} chars]")
}
