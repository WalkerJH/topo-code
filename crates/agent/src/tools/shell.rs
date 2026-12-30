use super::path::resolve_path;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

const STDOUT_MAX_CHARS: usize = 12_000;
const STDERR_MAX_CHARS: usize = 6_000;
const READ_BUF_BYTES: usize = 8 * 1024;

pub(super) async fn tool_shell(repo: &Path, args: &Value) -> Result<String> {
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
        .clamp(1, 300_000);

    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-c")
        .arg(command)
        .current_dir(&workdir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("failed to capture stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("failed to capture stderr"))?;

    let (stdout_text, stderr_text, status) =
        tokio::time::timeout(Duration::from_millis(timeout_ms), async {
            tokio::try_join!(
                read_stream_capped(stdout, STDOUT_MAX_CHARS),
                read_stream_capped(stderr, STDERR_MAX_CHARS),
                child.wait(),
            )
        })
        .await
        .map_err(|_| anyhow::anyhow!("command timed out after {timeout_ms}ms"))??;

    let code = status.code().unwrap_or(-1);

    let mut res = format!("exit_code: {code}\n");
    if !stdout_text.is_empty() {
        res.push_str(&stdout_text);
    }
    if !stderr_text.is_empty() {
        if !res.is_empty() && !res.ends_with('\n') {
            res.push('\n');
        }
        res.push_str("[stderr]\n");
        res.push_str(&stderr_text);
    }
    Ok(res)
}

async fn read_stream_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    max_chars: usize,
) -> std::io::Result<String> {
    let mut cap = CappedOutput::new(max_chars);
    let mut buf = [0u8; READ_BUF_BYTES];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        cap.push_bytes(&buf[..n]);
    }
    Ok(cap.finish())
}

struct CappedOutput {
    max_chars: usize,
    head: String,
    head_chars: usize,
    total_chars: usize,
    pending: Vec<u8>,
}

impl CappedOutput {
    fn new(max_chars: usize) -> Self {
        Self {
            max_chars,
            head: String::new(),
            head_chars: 0,
            total_chars: 0,
            pending: Vec::new(),
        }
    }

    fn push_bytes(&mut self, chunk: &[u8]) {
        let mut owned;
        let mut slice = if self.pending.is_empty() {
            chunk
        } else {
            owned = std::mem::take(&mut self.pending);
            owned.extend_from_slice(chunk);
            owned.as_slice()
        };

        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(text) => {
                    self.push_str(text);
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0
                        && let Ok(text) = std::str::from_utf8(&slice[..valid])
                    {
                        self.push_str(text);
                    }
                    match err.error_len() {
                        Some(len) => {
                            self.push_str("\u{FFFD}");
                            slice = &slice[valid + len..];
                        }
                        None => {
                            self.pending.extend_from_slice(&slice[valid..]);
                            break;
                        }
                    }
                }
            }
        }
    }

    fn push_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.total_chars += 1;
            if self.head_chars < self.max_chars {
                self.head.push(ch);
                self.head_chars += 1;
            }
        }
    }

    fn finish(mut self) -> String {
        if !self.pending.is_empty() {
            self.push_str("\u{FFFD}");
            self.pending.clear();
        }
        if self.total_chars <= self.max_chars {
            self.head
        } else {
            format!(
                "{}\n\n[truncated: showing first {} of {} chars]",
                self.head, self.max_chars, self.total_chars
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capped_output_handles_split_utf8_and_truncates() {
        let mut cap = CappedOutput::new(5);
        // "héllo wörld" -> 'é' split across two chunks
        let text = "héllo wörld";
        let bytes = text.as_bytes();
        cap.push_bytes(&bytes[..2]);
        cap.push_bytes(&bytes[2..]);
        let out = cap.finish();
        assert_eq!(out, "héllo\n\n[truncated: showing first 5 of 11 chars]");
    }

    #[test]
    fn capped_output_replaces_invalid_utf8_sequences() {
        let mut cap = CappedOutput::new(10);
        cap.push_bytes(b"ok\xff!");
        assert_eq!(cap.finish(), "ok\u{FFFD}!");
    }

    #[tokio::test]
    async fn tool_shell_truncates_large_stdout_and_stderr() {
        let repo = std::env::temp_dir();
        let args = json!({
            "command": "python3 -c 'import sys; sys.stdout.write(\"a\" * 20000); sys.stderr.write(\"b\" * 10000)'"
        });
        let out = tool_shell(&repo, &args).await.unwrap();
        assert!(
            out.starts_with("exit_code: 0\n"),
            "got prefix: {}",
            &out[..out.len().min(60)]
        );
        assert!(out.contains("[truncated: showing first 12000 of 20000 chars]"));
        assert!(out.contains("[stderr]\n"));
        assert!(out.contains("[truncated: showing first 6000 of 10000 chars]"));
    }
}
