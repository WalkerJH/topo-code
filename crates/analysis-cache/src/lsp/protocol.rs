//! Minimal JSON-RPC over stdio transport with LSP `Content-Length` framing.

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LspRange {
    pub start_line: u32,
    pub start_character: u32,
    pub end_line: u32,
    pub end_character: u32,
}

impl LspRange {
    pub fn from_json(value: &Value) -> Option<Self> {
        let start = value.get("start")?;
        let end = value.get("end")?;
        Some(Self {
            start_line: start.get("line")?.as_u64()? as u32,
            start_character: start.get("character")?.as_u64()? as u32,
            end_line: end.get("line")?.as_u64()? as u32,
            end_character: end.get("character")?.as_u64()? as u32,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub file: String,
    pub range: LspRange,
    /// LSP severity: 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u8,
    pub message: String,
    pub source: Option<String>,
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspLocation {
    pub file: String,
    pub range: LspRange,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LspProgress {
    pub percentage: Option<u32>,
    pub message: Option<String>,
    pub title: Option<String>,
}

pub type RpcResult = Result<Value, String>;

pub struct RpcConnection {
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcResult>>>>,
    next_id: AtomicI64,
}

impl RpcConnection {
    pub fn new(stdin: ChildStdin, pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcResult>>>>) -> Self {
        Self {
            stdin: tokio::sync::Mutex::new(stdin),
            pending,
            next_id: AtomicI64::new(1),
        }
    }

    pub fn next_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub async fn send_request(&self, method: &str, params: Value) -> Result<oneshot::Receiver<RpcResult>> {
        let id = self.next_id();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, tx);
        }
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = write_message(&self.stdin, &msg).await {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(err);
        }
        Ok(rx)
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        write_message(&self.stdin, &msg).await
    }

    pub async fn respond(&self, id: Value, result: Value) -> Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        write_message(&self.stdin, &msg).await
    }

    pub async fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        });
        write_message(&self.stdin, &msg).await
    }

    pub fn fail_all(&self, message: &str) {
        let entries: Vec<(i64, oneshot::Sender<RpcResult>)> = self
            .pending
            .lock()
            .map(|mut map| map.drain().collect())
            .unwrap_or_default();
        for (_, tx) in entries {
            let _ = tx.send(Err(message.to_string()));
        }
    }
}

async fn write_message(stdin: &tokio::sync::Mutex<ChildStdin>, msg: &Value) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut guard = stdin.lock().await;
    guard
        .write_all(header.as_bytes())
        .await
        .context("writing LSP header")?;
    guard
        .write_all(&body)
        .await
        .context("writing LSP body")?;
    guard.flush().await.context("flushing LSP message")?;
    Ok(())
}

/// Reads the next framed JSON-RPC message. Returns `Ok(None)` on clean EOF.
pub async fn read_message(reader: &mut BufReader<ChildStdout>) -> Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .context("reading LSP header line")?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("Content-Length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(len) = content_length else {
        return Err(anyhow!("LSP message missing Content-Length"));
    };
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .context("reading LSP message body")?;
    let value = serde_json::from_slice(&buf)
        .with_context(|| format!("parsing LSP message: {}", String::from_utf8_lossy(&buf)))?;
    Ok(Some(value))
}

/// Converts an absolute filesystem path into a `file://` URI.
pub fn path_to_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !raw.starts_with('/') {
        out.push('/');
    }
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Converts a `file://` URI to a local path.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(stripped) = rest.strip_prefix("localhost") {
        stripped
    } else {
        rest
    };
    let mut bytes = Vec::with_capacity(path_part.len());
    let raw = path_part.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok()?;
            if let Ok(val) = u8::from_str_radix(hex, 16) {
                bytes.push(val);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    {
        let s = s.strip_prefix('/').unwrap_or(&s).to_string();
        Some(PathBuf::from(s.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(s))
    }
}

/// Converts a filesystem path returned by a server into a repo-relative path.
pub fn repo_relative_path(repo: &Path, path: &Path) -> Option<String> {
    let repo_canon = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let path_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_canon
        .strip_prefix(&repo_canon)
        .or_else(|_| path.strip_prefix(&repo_canon))
        .or_else(|_| path_canon.strip_prefix(repo))
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

pub fn value_to_location(repo: &Path, value: &Value) -> Option<LspLocation> {
    let uri = value.get("uri")?.as_str()?;
    let path = uri_to_path(uri)?;
    let range = LspRange::from_json(value.get("range")?)?;
    let file = repo_relative_path(repo, &path)?;
    Some(LspLocation { file, range })
}

pub fn locations_from_value(repo: &Path, value: &Value) -> Vec<LspLocation> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| value_to_location(repo, item))
            .collect(),
        Value::Null => Vec::new(),
        other => value_to_location(repo, other).into_iter().collect(),
    }
}

/// Converts a 0-based LSP position to a byte offset in `source`.
pub fn lsp_position_to_byte(source: &str, line: u32, character: u32, utf8: bool) -> usize {
    let mut current_line = 0u32;
    let mut line_start = 0usize;
    for chunk in source.split_inclusive('\n') {
        if current_line == line {
            let line_text = chunk.strip_suffix('\n').unwrap_or(chunk);
            if utf8 {
                return line_start + (character as usize).min(line_text.len());
            }
            let mut units = 0u32;
            for (idx, ch) in line_text.char_indices() {
                if units >= character {
                    return line_start + idx;
                }
                units += ch.len_utf16() as u32;
            }
            return line_start + line_text.len();
        }
        line_start += chunk.len();
        current_line += 1;
    }
    source.len()
}
