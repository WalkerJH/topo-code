use anyhow::{Context, Result};
use axum::http::{HeaderMap, header};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

const OUTPUT_BUFFER_BYTES: usize = 128 * 1024;
const READ_CHUNK_BYTES: usize = 8 * 1024;
const BROADCAST_CAPACITY: usize = 256;
const DEFAULT_COLS: u16 = 80;
const DEFAULT_ROWS: u16 = 24;

#[derive(Debug, Clone, Serialize)]
pub struct ConsoleSessionInfo {
    pub id: String,
    pub title: String,
    pub shell: String,
    pub repo: String,
    pub exited: bool,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatedConsoleSession {
    #[serde(flatten)]
    pub info: ConsoleSessionInfo,
    pub token: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Exit { exit_code: Option<i32> },
}

struct Backlog {
    bytes: VecDeque<u8>,
    max_bytes: usize,
}

impl Backlog {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            max_bytes,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.len() >= self.max_bytes {
            self.bytes.clear();
            let start = chunk.len() - self.max_bytes;
            self.bytes.extend(&chunk[start..]);
            return;
        }
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(self.max_bytes);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(chunk);
    }

    fn snapshot(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }
}

pub struct ConsoleSession {
    id: String,
    token: String,
    title: String,
    shell: String,
    repo: PathBuf,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    output_tx: broadcast::Sender<Vec<u8>>,
    exit_tx: broadcast::Sender<Option<i32>>,
    backlog: Mutex<Backlog>,
    exited: AtomicBool,
    exit_code: Mutex<Option<i32>>,
    hidden: bool,
    on_exit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ConsoleSession {
    pub fn token_matches(&self, candidate: &str) -> bool {
        let expected = self.token.as_bytes();
        let actual = candidate.as_bytes();
        if expected.len() != actual.len() {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(actual.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    pub fn info(&self) -> ConsoleSessionInfo {
        ConsoleSessionInfo {
            id: self.id.clone(),
            title: self.title.clone(),
            shell: self.shell.clone(),
            repo: self.repo.to_string_lossy().into_owned(),
            exited: self.exited.load(Ordering::Acquire),
            exit_code: self.exit_code.lock().ok().and_then(|g| *g),
        }
    }

    pub fn subscribe(
        &self,
    ) -> (
        Vec<u8>,
        broadcast::Receiver<Vec<u8>>,
        broadcast::Receiver<Option<i32>>,
    ) {
        // Subscribe before snapshotting backlog to avoid losing bytes sent in between.
        let output_rx = self.output_tx.subscribe();
        let exit_rx = self.exit_tx.subscribe();
        let backlog = self
            .backlog
            .lock()
            .map(|b| b.snapshot())
            .unwrap_or_default();
        (backlog, output_rx, exit_rx)
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    pub fn current_exit_code(&self) -> Option<i32> {
        self.exit_code.lock().ok().and_then(|g| *g)
    }

    pub fn write_input(&self, data: &[u8]) -> Result<()> {
        if data.is_empty() || self.is_exited() {
            return Ok(());
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("console writer mutex poisoned"))?;
        if let Some(writer) = guard.as_mut() {
            writer.write_all(data).context("failed to write to pty")?;
            writer.flush().context("failed to flush pty")?;
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        let cols = cols.max(2);
        let rows = rows.max(1);
        let guard = self
            .master
            .lock()
            .map_err(|_| anyhow::anyhow!("console master mutex poisoned"))?;
        if let Some(master) = guard.as_ref() {
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .context("failed to resize pty")?;
        }
        Ok(())
    }

    pub fn kill(&self) {
        if let Ok(mut guard) = self.writer.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.killer.lock() {
            let _ = guard.kill();
        }
        if let Ok(mut guard) = self.master.lock() {
            guard.take();
        }
    }
}

#[derive(Default)]
pub struct ConsoleManager {
    sessions: Mutex<HashMap<String, Arc<ConsoleSession>>>,
}

impl ConsoleManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_session(
        &self,
        repo: &Path,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<CreatedConsoleSession> {
        let shell = resolve_default_shell();
        let title = shell_display_name(&shell);
        let cmd = build_shell_command(&shell, repo);
        self.spawn_session(repo, cols, rows, title, shell, cmd, false, None)
    }

    /// Creates a hidden PTY session running a single command (used for interactive git
    /// operations such as `git push`). Hidden sessions do not appear in the console tab list.
    /// `on_exit` runs once when the command exits (or its session is killed).
    pub fn create_command_session(
        &self,
        repo: &Path,
        program: &str,
        args: &[&str],
        title: &str,
        on_exit: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<CreatedConsoleSession> {
        let mut cmd = CommandBuilder::new(program);
        cmd.cwd(repo);
        for arg in args {
            cmd.arg(arg);
        }
        self.spawn_session(
            repo,
            None,
            None,
            title.to_string(),
            program.to_string(),
            cmd,
            true,
            on_exit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_session(
        &self,
        repo: &Path,
        cols: Option<u16>,
        rows: Option<u16>,
        title: String,
        shell: String,
        mut cmd: CommandBuilder,
        hidden: bool,
        on_exit: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<CreatedConsoleSession> {
        let cols = cols.unwrap_or(DEFAULT_COLS).max(2);
        let rows = rows.unwrap_or(DEFAULT_ROWS).max(1);

        #[cfg(unix)]
        {
            cmd.env("TERM", "xterm-256color");
            cmd.env("COLORTERM", "truecolor");
        }
        #[cfg(not(unix))]
        {
            cmd.env("TERM", "xterm-256color");
        }

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to open pty")?;

        let child: Box<dyn Child + Send + Sync> = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("failed to spawn '{shell}'"))?;
        // Drop slave in parent so EOF is signaled promptly when the child exits.
        drop(pair.slave);

        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("failed to clone pty reader")?;
        let writer = pair
            .master
            .take_writer()
            .context("failed to take pty writer")?;

        let (output_tx, _) = broadcast::channel::<Vec<u8>>(BROADCAST_CAPACITY);
        let (exit_tx, _) = broadcast::channel::<Option<i32>>(4);

        let id = Uuid::new_v4().to_string();
        let token = Uuid::new_v4().to_string();

        let session = Arc::new(ConsoleSession {
            id: id.clone(),
            token: token.clone(),
            title,
            shell,
            repo: repo.to_path_buf(),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            killer: Mutex::new(killer),
            output_tx,
            exit_tx,
            backlog: Mutex::new(Backlog::new(OUTPUT_BUFFER_BYTES)),
            exited: AtomicBool::new(false),
            exit_code: Mutex::new(None),
            hidden,
            on_exit: Mutex::new(on_exit),
        });

        let session_for_thread = Arc::clone(&session);
        let mut child_for_thread = child;
        std::thread::Builder::new()
            .name(format!("pty-reader-{}", &id[..8]))
            .spawn(move || {
                let mut buf = [0u8; READ_CHUNK_BYTES];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            if let Ok(mut backlog) = session_for_thread.backlog.lock() {
                                backlog.push(&chunk);
                            }
                            let _ = session_for_thread.output_tx.send(chunk);
                        }
                        Err(err) => {
                            if err.kind() == std::io::ErrorKind::Interrupted {
                                continue;
                            }
                            break;
                        }
                    }
                }
                let code = child_for_thread
                    .wait()
                    .ok()
                    .map(|status| status.exit_code() as i32);
                if let Ok(mut guard) = session_for_thread.exit_code.lock() {
                    *guard = code;
                }
                session_for_thread.exited.store(true, Ordering::Release);
                let _ = session_for_thread.exit_tx.send(code);
                let on_exit = session_for_thread
                    .on_exit
                    .lock()
                    .ok()
                    .and_then(|mut slot| slot.take());
                if let Some(on_exit) = on_exit {
                    on_exit();
                }
            })
            .context("failed to spawn pty reader thread")?;

        let info = session.info();
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(id, session);
        }

        Ok(CreatedConsoleSession { info, token })
    }

    pub fn list_sessions(&self, repo: Option<&Path>) -> Vec<ConsoleSessionInfo> {
        let Ok(map) = self.sessions.lock() else {
            return Vec::new();
        };
        map.values()
            .filter(|session| !session.hidden)
            .filter(|session| match repo {
                Some(r) => session.repo == r,
                None => true,
            })
            .map(|session| session.info())
            .collect()
    }

    pub fn get_session(&self, id: &str) -> Option<Arc<ConsoleSession>> {
        self.sessions.lock().ok()?.get(id).cloned()
    }

    pub fn close_session(&self, id: &str) -> bool {
        let removed = self.sessions.lock().ok().and_then(|mut map| map.remove(id));
        if let Some(session) = removed {
            session.kill();
            true
        } else {
            false
        }
    }

    pub fn close_repo(&self, repo: &Path) {
        let removed: Vec<Arc<ConsoleSession>> = match self.sessions.lock() {
            Ok(mut map) => {
                let ids: Vec<String> = map
                    .iter()
                    .filter(|(_, session)| session.repo == repo)
                    .map(|(id, _)| id.clone())
                    .collect();
                ids.into_iter().filter_map(|id| map.remove(&id)).collect()
            }
            Err(_) => Vec::new(),
        };
        for session in removed {
            session.kill();
        }
    }

    pub fn shutdown_all(&self) {
        let removed: Vec<Arc<ConsoleSession>> = match self.sessions.lock() {
            Ok(mut map) => map.drain().map(|(_, session)| session).collect(),
            Err(_) => Vec::new(),
        };
        for session in removed {
            session.kill();
        }
    }
}

fn build_shell_command(shell: &str, repo: &Path) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(shell);
    cmd.cwd(repo);
    cmd
}

pub fn resolve_default_shell() -> String {
    #[cfg(unix)]
    {
        if let Ok(shell) = std::env::var("SHELL") {
            let trimmed = shell.trim();
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                return trimmed.to_string();
            }
        }
        for candidate in [
            "/bin/zsh",
            "/bin/bash",
            "/usr/bin/zsh",
            "/usr/bin/bash",
            "/bin/sh",
        ] {
            if Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }
        "/bin/sh".to_string()
    }
    #[cfg(windows)]
    {
        if let Ok(comspec) = std::env::var("COMSPEC") {
            let trimmed = comspec.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        "powershell.exe".to_string()
    }
}

fn shell_display_name(shell: &str) -> String {
    let name = Path::new(shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell);
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "shell".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Validates that a browser `Origin` header comes from loopback or the Tauri desktop shell.
/// Requests without an `Origin` header (e.g. CLI/tests) are allowed.
pub fn is_allowed_origin(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = raw.to_str() else {
        return false;
    };
    let origin = origin.trim().trim_end_matches('/');
    if origin.eq_ignore_ascii_case("tauri://localhost")
        || origin.eq_ignore_ascii_case("http://tauri.localhost")
        || origin.eq_ignore_ascii_case("https://tauri.localhost")
    {
        return true;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if let Some(ipv6) = host_port.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn origin_check_allows_loopback_and_tauri_only() {
        let mut headers = HeaderMap::new();
        assert!(is_allowed_origin(&headers));

        for ok in [
            "http://localhost:5173",
            "http://127.0.0.1:4780",
            "https://localhost:3000",
            "http://[::1]:5173",
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
        ] {
            headers.insert(header::ORIGIN, HeaderValue::from_static(ok));
            assert!(is_allowed_origin(&headers), "expected allowed: {ok}");
        }

        for bad in [
            "https://evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example:4780",
            "null",
            "file://",
        ] {
            headers.insert(header::ORIGIN, HeaderValue::from_static(bad));
            assert!(!is_allowed_origin(&headers), "expected rejected: {bad}");
        }
    }

    #[test]
    fn backlog_caps_to_latest_bytes() {
        let mut b = Backlog::new(5);
        b.push(b"abc");
        assert_eq!(b.snapshot(), b"abc");
        b.push(b"defg");
        assert_eq!(b.snapshot(), b"cdefg");
        b.push(b"0123456789");
        assert_eq!(b.snapshot(), b"56789");
    }

    #[test]
    fn shell_display_name_uses_basename() {
        assert_eq!(shell_display_name("/bin/zsh"), "zsh");
        assert_eq!(shell_display_name("/usr/bin/fish"), "fish");
        assert!(!resolve_default_shell().is_empty());
    }

    #[tokio::test]
    async fn pty_session_runs_echo_resize_and_close() {
        let manager = ConsoleManager::new();
        let cwd = std::env::temp_dir();
        let created = manager
            .create_session(&cwd, Some(80), Some(24))
            .expect("spawn pty session");
        assert_eq!(manager.list_sessions(Some(&cwd)).len(), 1);

        let session = manager
            .get_session(&created.info.id)
            .expect("lookup created session");
        assert!(session.token_matches(&created.token));
        assert!(!session.token_matches("wrong-token"));

        let (_backlog, mut output_rx, _exit_rx) = session.subscribe();
        session.resize(100, 30).expect("resize pty");
        let marker = "TOPO_CONSOLE_OK_12345";
        let cmd = format!("echo {marker}\n");
        session.write_input(cmd.as_bytes()).expect("write input");

        let mut collected = Vec::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(250), output_rx.recv())
                .await
            {
                Ok(Ok(bytes)) => {
                    collected.extend_from_slice(&bytes);
                    if String::from_utf8_lossy(&collected).contains(marker) {
                        break;
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
        assert!(
            String::from_utf8_lossy(&collected).contains(marker),
            "did not observe marker in PTY output: {}",
            String::from_utf8_lossy(&collected)
        );

        assert!(manager.close_session(&created.info.id));
        assert!(manager.list_sessions(Some(&cwd)).is_empty());
    }
}
