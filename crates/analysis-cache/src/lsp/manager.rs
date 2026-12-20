use super::adapters::{adapter_for_pack, adapter_for_path, known_pack_id};
use super::protocol::{
    LspDiagnostic, LspLocation, LspProgress, LspRange, RpcConnection, RpcResult, locations_from_value,
    lsp_position_to_byte, path_to_uri, read_message, repo_relative_path, uri_to_path,
};
use super::semantic::byte_to_lsp_position;
use crate::language_packs::{LanguagePackRegistry, LspServerSpec};
use anyhow::{Context, Result, anyhow, bail};
use code_analysis::lang::LanguageId;
use code_analysis::workspace::{IndexTarget, discover_index_targets, filter_targets_for_paths};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LspServerState {
    Stopped,
    Starting,
    Idle,
    Indexing,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct LspTargetStatus {
    pub pack_id: String,
    pub root: String,
    pub state: LspServerState,
    pub phase: LspServerState,
    pub error: Option<String>,
    pub message: Option<String>,
    pub progress: Option<LspProgress>,
    pub pid: Option<u32>,
    pub restart_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct LspStatusEvent {
    pub repo: String,
    pub pack_id: String,
    pub root: String,
    pub state: LspServerState,
    pub message: Option<String>,
    pub error: Option<String>,
    pub progress: Option<LspProgress>,
    pub finished: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionKey {
    pub repo_root: PathBuf,
    pub target_root: String,
    pub pack_id: String,
}

impl SessionKey {
    fn root_label(&self) -> &str {
        if self.target_root.is_empty() {
            "."
        } else {
            &self.target_root
        }
    }
}

#[derive(Debug, Clone)]
pub struct LspPositionResult {
    pub state: LspServerState,
    pub error: Option<String>,
    pub definitions: Vec<LspLocation>,
    pub references: Vec<LspLocation>,
    pub hover: Option<String>,
}

#[derive(Clone)]
struct SessionInternalState {
    state: LspServerState,
    error: Option<String>,
    message: Option<String>,
    progress: Option<LspProgress>,
    progress_tokens: HashMap<String, LspProgress>,
    restart_count: u32,
    next_retry_at: Option<Instant>,
    shutting_down: bool,
    fallback_ready_after: Option<Instant>,
    /// Last `quiescent` value reported by `experimental/serverStatus` (e.g. rust-analyzer).
    /// When `Some(false)`, the server is still actively working even between `$/progress` tokens.
    server_quiescent: Option<bool>,
    /// Invalidates any pending delayed transition to Ready when newer progress arrives.
    ready_settle_generation: u64,
}

impl Default for SessionInternalState {
    fn default() -> Self {
        Self {
            state: LspServerState::Stopped,
            error: None,
            message: None,
            progress: None,
            progress_tokens: HashMap::new(),
            restart_count: 0,
            next_retry_at: None,
            shutting_down: false,
            fallback_ready_after: None,
            server_quiescent: None,
            ready_settle_generation: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LspCapabilities {
    pub call_hierarchy: bool,
    pub utf8_positions: bool,
}

#[derive(Debug, Clone)]
struct DocumentState {
    version: i32,
    hash: u64,
}

struct SessionInner {
    key: SessionKey,
    repo: PathBuf,
    target_abs: PathBuf,
    state: Mutex<SessionInternalState>,
    diagnostics: Mutex<BTreeMap<String, Vec<LspDiagnostic>>>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcResult>>>>,
    connection: RpcConnection,
    capabilities: Mutex<LspCapabilities>,
    open_docs: Mutex<HashMap<String, DocumentState>>,
    temp_open_docs: Mutex<HashMap<String, Instant>>,
    doc_sync_lock: tokio::sync::Mutex<()>,
    child: Mutex<Option<tokio::process::Child>>,
    pid: AtomicU32,
    last_used_ms: AtomicI64,
    in_flight: AtomicUsize,
    status_tx: broadcast::Sender<LspStatusEvent>,
}

pub struct LspSession {
    inner: Arc<SessionInner>,
}

impl LspSession {
    fn touch(&self) {
        self.inner.last_used_ms.store(now_millis(), Ordering::Relaxed);
    }

    pub fn key(&self) -> &SessionKey {
        &self.inner.key
    }

    pub fn state(&self) -> LspServerState {
        self.inner
            .state
            .lock()
            .map(|s| s.state)
            .unwrap_or(LspServerState::Error)
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state(), LspServerState::Ready | LspServerState::Idle)
    }

    pub fn supports_call_hierarchy(&self) -> bool {
        self.inner
            .capabilities
            .lock()
            .map(|c| c.call_hierarchy)
            .unwrap_or(false)
    }

    pub fn position_encoding(&self) -> bool {
        self.inner
            .capabilities
            .lock()
            .map(|c| c.utf8_positions)
            .unwrap_or(false)
    }

    fn status_event(&self, state: &SessionInternalState) -> LspStatusEvent {
        LspStatusEvent {
            repo: self.inner.key.repo_root.to_string_lossy().to_string(),
            pack_id: self.inner.key.pack_id.clone(),
            root: self.inner.key.root_label().to_string(),
            state: state.state,
            message: state.message.clone(),
            error: state.error.clone(),
            progress: state.progress.clone(),
            finished: matches!(
                state.state,
                LspServerState::Idle
                    | LspServerState::Ready
                    | LspServerState::Stopped
                    | LspServerState::Error
            ),
        }
    }

    fn emit_status(&self) {
        if let Ok(state) = self.inner.state.lock() {
            let event = self.status_event(&state);
            let _ = self.inner.status_tx.send(event);
        }
    }

    fn set_state(
        &self,
        state: LspServerState,
        error: Option<String>,
        message: Option<String>,
        progress: Option<LspProgress>,
    ) {
        let event = {
            let Ok(mut guard) = self.inner.state.lock() else {
                return;
            };
            guard.state = state;
            guard.error = error;
            guard.message = message;
            guard.progress = progress;
            if matches!(
                state,
                LspServerState::Idle
                    | LspServerState::Ready
                    | LspServerState::Stopped
                    | LspServerState::Error
            ) {
                guard.progress_tokens.clear();
                guard.fallback_ready_after = None;
                guard.ready_settle_generation = guard.ready_settle_generation.wrapping_add(1);
            }
            self.status_event(&guard)
        };
        let _ = self.inner.status_tx.send(event);
    }

    fn status(&self) -> LspTargetStatus {
        let guard = self.inner.state.lock().ok();
        let (state, error, message, progress, restart_count) = guard
            .map(|g| {
                (
                    g.state,
                    g.error.clone(),
                    g.message.clone(),
                    g.progress.clone(),
                    g.restart_count,
                )
            })
            .unwrap_or((
                LspServerState::Error,
                Some("session state poisoned".to_string()),
                None,
                None,
                0,
            ));
        let pid = match self.inner.pid.load(Ordering::Relaxed) {
            0 => None,
            pid => Some(pid),
        };
        LspTargetStatus {
            pack_id: self.inner.key.pack_id.clone(),
            root: self.inner.key.root_label().to_string(),
            state,
            phase: state,
            error,
            message,
            progress,
            pid,
            restart_count,
        }
    }

    pub(crate) async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.touch();
        self.inner.in_flight.fetch_add(1, Ordering::Relaxed);
        let result = async {
            let rx = self
                .inner
                .connection
                .send_request(method, params)
                .await
                .with_context(|| format!("sending LSP request `{method}`"))?;
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(Ok(value))) => Ok(value),
                Ok(Ok(Err(message))) => bail!("{message}"),
                Ok(Err(_)) => bail!("LSP request `{method}` channel closed"),
                Err(_) => bail!("LSP request `{method}` timed out"),
            }
        }
        .await;
        self.inner.in_flight.fetch_sub(1, Ordering::Relaxed);
        if result.is_ok()
            && !matches!(method, "initialize" | "shutdown")
            && self.state() == LspServerState::Idle
        {
            self.set_state(LspServerState::Ready, None, None, None);
        }
        result
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.touch();
        self.inner
            .connection
            .notify(method, params)
            .await
            .with_context(|| format!("sending LSP notification `{method}`"))
    }

    pub(crate) async fn ensure_document(&self, rel_path: &str) -> Result<()> {
        let _guard = self.inner.doc_sync_lock.lock().await;
        let abs = self.inner.repo.join(rel_path);
        let text = match tokio::fs::read_to_string(&abs).await {
            Ok(text) => text,
            Err(_) => {
                let close = {
                    let mut open = self
                        .inner
                        .open_docs
                        .lock()
                        .map_err(|_| anyhow!("open docs poisoned"))?;
                    open.remove(rel_path).is_some()
                };
                if close {
                    let uri = path_to_uri(&abs);
                    self.notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": uri } }),
                    )
                    .await?;
                }
                if let Ok(mut temp) = self.inner.temp_open_docs.lock() {
                    temp.remove(rel_path);
                }
                if let Ok(mut diags) = self.inner.diagnostics.lock() {
                    diags.remove(rel_path);
                }
                return Ok(());
            }
        };
        let hash = hash_text(&text);
        let uri = path_to_uri(&abs);
        enum Action {
            None,
            Change { version: i32 },
            Open { version: i32 },
        }
        let action = {
            let mut open = self
                .inner
                .open_docs
                .lock()
                .map_err(|_| anyhow!("open docs poisoned"))?;
            match open.get(rel_path) {
                Some(doc) if doc.hash == hash => Action::None,
                Some(doc) => {
                    let next = doc.version + 1;
                    open.insert(
                        rel_path.to_string(),
                        DocumentState {
                            version: next,
                            hash,
                        },
                    );
                    Action::Change { version: next }
                }
                None => {
                    open.insert(
                        rel_path.to_string(),
                        DocumentState { version: 1, hash },
                    );
                    Action::Open { version: 1 }
                }
            }
        };
        match action {
            Action::None => Ok(()),
            Action::Open { version } => {
                let language_id = adapter_for_pack(&self.inner.key.pack_id)
                    .and_then(|adapter| adapter.language_id_for_path(rel_path))
                    .unwrap_or_else(|| language_id_for_path(rel_path));
                self.notify(
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": language_id,
                            "version": version,
                            "text": text,
                        }
                    }),
                )
                .await
            }
            Action::Change { version } => {
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": version },
                        "contentChanges": [{ "text": text }],
                    }),
                )
                .await?;
                let _ = self
                    .notify(
                        "textDocument/didSave",
                        json!({
                            "textDocument": { "uri": uri },
                            "text": text,
                        }),
                    )
                    .await;
                Ok(())
            }
        }
    }

    pub(crate) async fn did_close(&self, rel_path: &str) {
        let removed = self
            .inner
            .open_docs
            .lock()
            .map(|mut open| open.remove(rel_path).is_some())
            .unwrap_or(false);
        if removed {
            let uri = path_to_uri(&self.inner.repo.join(rel_path));
            let _ = self
                .notify(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": uri } }),
                )
                .await;
            if let Ok(mut temp) = self.inner.temp_open_docs.lock() {
                temp.remove(rel_path);
            }
            if let Ok(mut diags) = self.inner.diagnostics.lock() {
                diags.remove(rel_path);
            }
        }
    }

    fn is_open(&self, rel_path: &str) -> bool {
        self.inner
            .open_docs
            .lock()
            .map(|open| open.contains_key(rel_path))
            .unwrap_or(false)
    }

    async fn shutdown(&self) {
        {
            if let Ok(mut state) = self.inner.state.lock() {
                if state.shutting_down {
                    return;
                }
                state.shutting_down = true;
            }
        }
        let _ = self
            .request("shutdown", Value::Null, Duration::from_millis(500))
            .await;
        let _ = self.notify("exit", Value::Null).await;
        let child = self
            .inner
            .child
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(mut child) = child {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        }
        self.inner.connection.fail_all("language server shut down");
        if let Ok(mut open) = self.inner.open_docs.lock() {
            open.clear();
        }
        if let Ok(mut temp) = self.inner.temp_open_docs.lock() {
            temp.clear();
        }
        if let Ok(mut diags) = self.inner.diagnostics.lock() {
            diags.clear();
        }
        self.set_state(LspServerState::Stopped, None, None, None);
    }

    fn kill_sync(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.shutting_down = true;
        }
        if let Ok(mut guard) = self.inner.child.lock()
            && let Some(child) = guard.as_mut()
        {
            let _ = child.start_kill();
        }
        self.inner.connection.fail_all("language server shut down");
    }

    pub fn diagnostics(&self) -> Vec<LspDiagnostic> {
        self.inner
            .diagnostics
            .lock()
            .map(|map| {
                map.values()
                    .flat_map(|list| list.iter().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns diagnostics already pushed for one repository-relative file without any RPC.
    pub fn diagnostics_for_file(&self, rel_path: &str) -> Vec<LspDiagnostic> {
        self.inner
            .diagnostics
            .lock()
            .ok()
            .and_then(|map| map.get(rel_path).cloned())
            .unwrap_or_default()
    }

    fn temp_docs(&self) -> Vec<String> {
        self.inner
            .temp_open_docs
            .lock()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns temporary documents that have been open at least `min_age` and are not part of
    /// an in-flight request, so the supervisor can close them if the delayed cleanup skipped
    /// them because another request was running.
    fn stale_temp_docs(&self, min_age: Duration) -> Vec<String> {
        let now = Instant::now();
        self.inner
            .temp_open_docs
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(_, opened_at)| now.saturating_duration_since(**opened_at) >= min_age)
                    .map(|(path, _)| path.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for LspSession {
    fn drop(&mut self) {
        self.kill_sync();
    }
}

#[derive(Debug, Clone)]
struct FailedSession {
    error: String,
    restart_count: u32,
    next_retry_at: Instant,
}

enum SyncMsg {
    Paths { repo: PathBuf, paths: Vec<String> },
}

pub struct LspManager {
    language_packs: Arc<Mutex<LanguagePackRegistry>>,
    sessions: Mutex<HashMap<SessionKey, Arc<LspSession>>>,
    failed: Mutex<HashMap<SessionKey, FailedSession>>,
    starting: Mutex<HashSet<SessionKey>>,
    status_tx: broadcast::Sender<LspStatusEvent>,
    sync_tx: mpsc::UnboundedSender<SyncMsg>,
    sync_rx: Mutex<Option<mpsc::UnboundedReceiver<SyncMsg>>>,
    sync_started: AtomicBool,
    supervisor_started: AtomicBool,
    pub(crate) file_cache: Mutex<HashMap<(String, String, String), crate::lsp::semantic::CachedFileSemantic>>,
    pending_sync: Mutex<HashMap<PathBuf, BTreeSet<String>>>,
}

impl LspManager {
    pub fn new(language_packs: Arc<Mutex<LanguagePackRegistry>>) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(256);
        let (sync_tx, sync_rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            language_packs,
            sessions: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashMap::new()),
            starting: Mutex::new(HashSet::new()),
            status_tx,
            sync_tx,
            sync_rx: Mutex::new(Some(sync_rx)),
            sync_started: AtomicBool::new(false),
            supervisor_started: AtomicBool::new(false),
            file_cache: Mutex::new(HashMap::new()),
            pending_sync: Mutex::new(HashMap::new()),
        })
    }

    pub fn subscribe_status(&self) -> broadcast::Receiver<LspStatusEvent> {
        self.status_tx.subscribe()
    }

    pub(super) fn ensure_worker(self: &Arc<Self>) {
        if !self.sync_started.swap(true, Ordering::SeqCst) {
            let rx = self.sync_rx.lock().ok().and_then(|mut guard| guard.take());
            if let Some(rx) = rx {
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    sync_worker(weak, rx).await;
                });
            }
        }
        if !self.supervisor_started.swap(true, Ordering::SeqCst) {
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                supervisor_loop(weak).await;
            });
        }
    }

    pub(super) fn canonical_repo(repo: &Path) -> PathBuf {
        std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf())
    }

    fn registry_snapshot(&self) -> Option<LanguagePackRegistry> {
        self.language_packs.lock().ok().map(|registry| registry.clone())
    }

    pub(super) fn spec_for_target(&self, repo: &Path, target: &IndexTarget) -> Option<LspServerSpec> {
        let registry = self.registry_snapshot()?;
        registry.server_spec_for_target(repo, target)
    }

    pub(super) fn key_for(repo: &Path, target: &IndexTarget) -> SessionKey {
        SessionKey {
            repo_root: Self::canonical_repo(repo),
            target_root: target.root.clone(),
            pack_id: target.pack_id.to_string(),
        }
    }

    pub(super) fn target_for_file(repo: &Path, rel_path: &str) -> Option<IndexTarget> {
        let targets = discover_index_targets(repo);
        let mut matched = filter_targets_for_paths(&targets, &[rel_path.to_string()]);
        matched.sort_by(|a, b| b.root.len().cmp(&a.root.len()));
        if let Some(target) = matched.into_iter().next() {
            return Some(target);
        }
        // Fallback for single-language repos without a manifest yet.
        let pack_id = adapter_for_path(rel_path)?.pack_id();
        Some(IndexTarget {
            pack_id,
            root: String::new(),
        })
    }

    /// Lazily starts ready language servers for all discovered targets in `repo`.
    pub fn ensure_repo_started(self: &Arc<Self>, repo: &Path) {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let targets = discover_index_targets(&canonical);
        for target in targets {
            self.ensure_target_started(&canonical, target, false);
        }
    }

    /// Starts LSP sessions for `repo` when none are tracked (for example after idle TTL
    /// shutdown). Existing ready/starting/error sessions are left to the supervisor so a
    /// delta request does not rescan the repository on every poll.
    pub fn ensure_repo_semantic_started(self: &Arc<Self>, repo: &Path) {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let has_session = self
            .sessions
            .lock()
            .map(|map| map.keys().any(|key| key.repo_root == canonical))
            .unwrap_or(false);
        let has_failed = self
            .failed
            .lock()
            .map(|failed| failed.keys().any(|key| key.repo_root == canonical))
            .unwrap_or(false);
        if !has_session && !has_failed {
            self.ensure_repo_started(&canonical);
        }
    }

    /// Restarts all target sessions for `repo` after pack configuration changes.
    pub fn refresh_repo(self: &Arc<Self>, repo: &Path) {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let old_sessions: Vec<Arc<LspSession>> = self
            .sessions
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(key, _)| key.repo_root == canonical)
                    .map(|(_, session)| Arc::clone(session))
                    .collect()
            })
            .unwrap_or_default();
        let keys: Vec<SessionKey> = self
            .sessions
            .lock()
            .map(|map| {
                map.keys()
                    .filter(|key| key.repo_root == canonical)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(mut map) = self.sessions.lock() {
            for key in &keys {
                map.remove(key);
            }
        }
        for session in old_sessions {
            tokio::spawn(async move { session.shutdown().await });
        }
        if let Ok(mut failed) = self.failed.lock() {
            failed.retain(|key, _| key.repo_root != canonical);
        }
        self.ensure_repo_started(&canonical);
    }

    /// Stops sessions for one repository (used on repo switch).
    pub fn stop_repo(self: &Arc<Self>, repo: &Path) {
        let canonical = Self::canonical_repo(repo);
        let sessions: Vec<Arc<LspSession>> = {
            let mut map = match self.sessions.lock() {
                Ok(map) => map,
                Err(_) => return,
            };
            let keys: Vec<SessionKey> = map
                .keys()
                .filter(|key| key.repo_root == canonical)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| map.remove(&key))
                .collect()
        };
        tokio::spawn(async move {
            for session in sessions {
                session.shutdown().await;
            }
        });
        if let Ok(mut failed) = self.failed.lock() {
            failed.retain(|key, _| key.repo_root != canonical);
        }
    }

    /// Stops every language server session and background worker (repo switch/app exit).
    pub async fn shutdown_all(&self) {
        let sessions: Vec<Arc<LspSession>> = {
            let mut map = match self.sessions.lock() {
                Ok(map) => map,
                Err(_) => return,
            };
            map.drain().map(|(_, session)| session).collect()
        };
        for session in sessions {
            session.shutdown().await;
        }
        if let Ok(mut failed) = self.failed.lock() {
            failed.clear();
        }
    }

    pub(super) fn ensure_target_started(
        self: &Arc<Self>,
        repo: &Path,
        target: IndexTarget,
        force_restart: bool,
    ) {
        let canonical = Self::canonical_repo(repo);
        let key = Self::key_for(&canonical, &target);
        let mut existing_restart_count = 0u32;
        if !force_restart {
            if let Ok(map) = self.sessions.lock()
                && let Some(session) = map.get(&key)
            {
                match session.state() {
                    LspServerState::Ready
                    | LspServerState::Idle
                    | LspServerState::Starting
                    | LspServerState::Indexing => return,
                    LspServerState::Stopped => {}
                    LspServerState::Error => {
                        if let Ok(state) = session.inner.state.lock() {
                            existing_restart_count = state.restart_count;
                            if state
                                .next_retry_at
                                .is_some_and(|retry| Instant::now() < retry)
                            {
                                return;
                            }
                        }
                    }
                }
            }
            if let Ok(failed) = self.failed.lock()
                && let Some(fail) = failed.get(&key)
                && Instant::now() < fail.next_retry_at
            {
                return;
            }
        }
        if let Ok(mut starting) = self.starting.lock()
            && !starting.insert(key.clone())
        {
            return;
        }
        let Some(spec) = self.spec_for_target(&canonical, &target) else {
            if let Ok(mut starting) = self.starting.lock() {
                starting.remove(&key);
            }
            // Mark missing servers as error only when the pack is installed.
            let pack_installed = self
                .registry_snapshot()
                .and_then(|r| r.pack_info(&key.pack_id, Some(&canonical)))
                .is_some_and(|info| info.installed);
            if pack_installed {
                if let Ok(mut failed) = self.failed.lock() {
                    failed.insert(
                        key,
                        FailedSession {
                            error: format!("language server for pack '{}' is not available", target.pack_id),
                            restart_count: 0,
                            next_retry_at: Instant::now() + Duration::from_secs(5),
                        },
                    );
                }
            }
            return;
        };
        let prev_restart_count = self
            .sessions
            .lock()
            .ok()
            .and_then(|map| map.get(&key).map(|s| s.status().restart_count))
            .unwrap_or_else(|| {
                if existing_restart_count > 0 {
                    return existing_restart_count;
                }
                self.failed
                    .lock()
                    .ok()
                    .and_then(|failed| failed.get(&key).map(|f| f.restart_count))
                    .unwrap_or(0)
            });
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let result = start_session(
                canonical.clone(),
                &target,
                key.clone(),
                spec,
                prev_restart_count,
                manager.status_tx.clone(),
            )
            .await;
            if let Ok(mut starting) = manager.starting.lock() {
                starting.remove(&key);
            }
            match result {
                Ok(session) => {
                    let mut replaced = None;
                    if let Ok(mut map) = manager.sessions.lock() {
                        replaced = map.insert(key.clone(), Arc::clone(&session));
                    }
                    if let Some(old) = replaced {
                        let _ = old.shutdown().await;
                    }
                    if let Ok(mut failed) = manager.failed.lock() {
                        failed.remove(&key);
                    }
                    manager.flush_pending_for_session(&session);
                }
                Err(err) => {
                    let message = format!("{err:#}");
                    let restart_count = prev_restart_count.saturating_add(1);
                    let backoff = restart_backoff(restart_count);
                    if let Ok(mut failed) = manager.failed.lock() {
                        failed.insert(
                            key.clone(),
                            FailedSession {
                                error: message.clone(),
                                restart_count,
                                next_retry_at: Instant::now() + backoff,
                            },
                        );
                    }
                    let event = LspStatusEvent {
                        repo: canonical.to_string_lossy().to_string(),
                        pack_id: key.pack_id.clone(),
                        root: key.root_label().to_string(),
                        state: LspServerState::Error,
                        message: Some(message.clone()),
                        error: Some(message),
                        progress: None,
                        finished: true,
                    };
                    let _ = manager.status_tx.send(event);
                }
            }
        });
    }

    fn flush_pending_for_session(self: &Arc<Self>, session: &Arc<LspSession>) {
        let repo = session.inner.repo.clone();
        let target_root = session.inner.key.target_root.clone();
        let paths: Vec<String> = {
            let Ok(mut pending) = self.pending_sync.lock() else {
                return;
            };
            let Some(set) = pending.get_mut(&repo) else {
                return;
            };
            let matching: Vec<String> = set
                .iter()
                .filter(|path| {
                    (target_root.is_empty()
                        || path.as_str() == target_root
                        || path.starts_with(&format!("{target_root}/")))
                        && target_supports_path(&session.inner.key.pack_id, path)
                })
                .cloned()
                .collect();
            for path in &matching {
                set.remove(path);
            }
            if set.is_empty() {
                pending.remove(&repo);
            }
            matching
        };
        if paths.is_empty() {
            return;
        }
        let session = Arc::clone(session);
        tokio::spawn(async move {
            for path in paths {
                if session.is_ready()
                    && let Err(err) = session.ensure_document(&path).await
                {
                    eprintln!("topo-code: LSP pending sync failed for {path}: {err:#}");
                }
            }
        });
    }

    pub fn status(&self, repo: Option<&Path>) -> Vec<LspTargetStatus> {
        let mut out: Vec<LspTargetStatus> = Vec::new();
        let repo_canon = repo.map(Self::canonical_repo);
        if let Ok(map) = self.sessions.lock() {
            for (key, session) in map.iter() {
                if let Some(repo) = &repo_canon
                    && &key.repo_root != repo
                {
                    continue;
                }
                out.push(session.status());
            }
        }
        if let Ok(failed) = self.failed.lock() {
            for (key, fail) in failed.iter() {
                if let Some(repo) = &repo_canon
                    && &key.repo_root != repo
                {
                    continue;
                }
                if out
                    .iter()
                    .any(|s| s.pack_id == key.pack_id && s.root == key.root_label())
                {
                    continue;
                }
                out.push(LspTargetStatus {
                    pack_id: key.pack_id.clone(),
                    root: key.root_label().to_string(),
                    state: LspServerState::Error,
                    phase: LspServerState::Error,
                    error: Some(fail.error.clone()),
                    message: None,
                    progress: None,
                    pid: None,
                    restart_count: fail.restart_count,
                });
            }
        }
        if let Ok(starting) = self.starting.lock() {
            for key in starting.iter() {
                if let Some(repo) = &repo_canon
                    && &key.repo_root != repo
                {
                    continue;
                }
                if out
                    .iter()
                    .any(|s| s.pack_id == key.pack_id && s.root == key.root_label())
                {
                    continue;
                }
                out.push(LspTargetStatus {
                    pack_id: key.pack_id.clone(),
                    root: key.root_label().to_string(),
                    state: LspServerState::Starting,
                    phase: LspServerState::Starting,
                    error: None,
                    message: Some("starting language server".to_string()),
                    progress: None,
                    pid: None,
                    restart_count: 0,
                });
            }
        }
        if let Some(repo) = &repo_canon {
            let targets = discover_index_targets(repo);
            for target in targets {
                let root = target.display_root().to_string();
                if out
                    .iter()
                    .any(|s| s.pack_id == target.pack_id && s.root == root)
                {
                    continue;
                }
                out.push(LspTargetStatus {
                    pack_id: target.pack_id.to_string(),
                    root,
                    state: LspServerState::Stopped,
                    phase: LspServerState::Stopped,
                    error: None,
                    message: None,
                    progress: None,
                    pid: None,
                    restart_count: 0,
                });
            }
        }
        out.sort_by(|a, b| {
            a.pack_id
                .cmp(&b.pack_id)
                .then_with(|| a.root.cmp(&b.root))
        });
        out
    }

    /// Queues a coalesced file synchronization pass for the active LSP sessions.
    pub fn sync_paths(self: &Arc<Self>, repo: &Path, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        if let Ok(mut cache) = self.file_cache.lock() {
            cache.retain(|(path, _, _), _| {
                let prefix = format!("{}/", canonical.to_string_lossy());
                !path.starts_with(&prefix)
            });
        }
        let _ = self.sync_tx.send(SyncMsg::Paths {
            repo: canonical,
            paths: paths.to_vec(),
        });
    }

    fn is_manifest_change(path: &str) -> bool {
        let name = Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        matches!(
            name,
            "Cargo.toml" | "Cargo.lock" | "package.json" | "tsconfig.json" | "go.mod"
        )
    }

    pub(super) fn session_for_key(&self, key: &SessionKey) -> Option<Arc<LspSession>> {
        self.sessions.lock().ok()?.get(key).cloned()
    }

    fn ready_session_for_file(&self, repo: &Path, rel_path: &str) -> Option<Arc<LspSession>> {
        let canonical = Self::canonical_repo(repo);
        let target = Self::target_for_file(&canonical, rel_path)?;
        let key = Self::key_for(&canonical, &target);
        let session = self.session_for_key(&key)?;
        session.is_ready().then_some(session)
    }

    /// Returns true when the target covering `rel_path` has a ready LSP session.
    pub fn is_ready_for_file(&self, repo: &Path, rel_path: &str) -> bool {
        self.ready_session_for_file(repo, rel_path).is_some()
    }

    /// Returns true when any session for `repo` is ready.
    pub fn is_ready_for_repo(&self, repo: &Path) -> bool {
        let canonical = Self::canonical_repo(repo);
        self.sessions
            .lock()
            .map(|map| {
                map.iter()
                    .any(|(key, session)| key.repo_root == canonical && session.is_ready())
            })
            .unwrap_or(false)
    }

    /// Returns the readiness state for a repo (ready if any target is ready, otherwise the most
    /// advanced non-ready state).
    pub fn repo_readiness(&self, repo: &Path) -> (LspServerState, Option<String>) {
        let canonical = Self::canonical_repo(repo);
        let mut states: Vec<LspTargetStatus> = Vec::new();
        if let Ok(map) = self.sessions.lock() {
            for (key, session) in map.iter() {
                if key.repo_root == canonical {
                    states.push(session.status());
                }
            }
        }
        if states.iter().any(|s| s.state == LspServerState::Ready) {
            return (LspServerState::Ready, None);
        }
        if states.iter().any(|s| s.state == LspServerState::Idle) {
            return (LspServerState::Idle, None);
        }
        if states.iter().any(|s| s.state == LspServerState::Indexing) {
            let msg = states
                .iter()
                .find_map(|s| s.message.clone());
            return (LspServerState::Indexing, msg);
        }
        if states.iter().any(|s| s.state == LspServerState::Starting) {
            return (LspServerState::Starting, None);
        }
        if let Some(err) = states.iter().find_map(|s| s.error.clone()) {
            return (LspServerState::Error, Some(err));
        }
        if let Ok(failed) = self.failed.lock()
            && let Some((_, fail)) = failed
                .iter()
                .find(|(key, _)| key.repo_root == canonical)
        {
            return (LspServerState::Error, Some(fail.error.clone()));
        }
        (LspServerState::Stopped, None)
    }

    pub(super) fn spawn_start_for_file(self: &Arc<Self>, repo: &Path, rel_path: &str) {
        let canonical = Self::canonical_repo(repo);
        if let Some(target) = Self::target_for_file(&canonical, rel_path) {
            self.ensure_target_started(&canonical, target, false);
        }
    }

    /// Position query with immediate fallback while the server is warming up.
    /// Returned location ranges are normalized to UTF-16 character offsets.
    pub async fn position(
        self: &Arc<Self>,
        repo: &Path,
        file: &str,
        line: usize,
        column: usize,
        timeout: Duration,
    ) -> LspPositionResult {
        self.position_internal(repo, file, line, column, timeout, true)
            .await
            .0
    }

    /// Position query returning locations in the session's negotiated position encoding.
    /// The second tuple element is `true` when ranges use UTF-8 offsets, `false` for UTF-16.
    pub async fn position_with_encoding(
        self: &Arc<Self>,
        repo: &Path,
        file: &str,
        line: usize,
        column: usize,
        timeout: Duration,
    ) -> (LspPositionResult, bool) {
        self.position_internal(repo, file, line, column, timeout, false)
            .await
    }

    async fn position_internal(
        self: &Arc<Self>,
        repo: &Path,
        file: &str,
        line: usize,
        column: usize,
        timeout: Duration,
        normalize_to_utf16: bool,
    ) -> (LspPositionResult, bool) {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let Some(target) = Self::target_for_file(&canonical, file) else {
            return (
                LspPositionResult {
                    state: LspServerState::Stopped,
                    error: Some("no language target covers file".to_string()),
                    definitions: Vec::new(),
                    references: Vec::new(),
                    hover: None,
                },
                false,
            );
        };
        let key = Self::key_for(&canonical, &target);
        let session = match self.session_for_key(&key) {
            Some(session) if session.is_ready() => session,
            Some(session) => {
                let status = session.status();
                let retryable = matches!(
                    status.state,
                    LspServerState::Stopped | LspServerState::Error
                );
                if retryable {
                    self.ensure_target_started(&canonical, target, false);
                }
                return (
                    LspPositionResult {
                        state: status.state,
                        error: status.error,
                        definitions: Vec::new(),
                        references: Vec::new(),
                        hover: None,
                    },
                    false,
                );
            }
            None => {
                // Start lazily and fall back immediately for this request.
                self.ensure_target_started(&canonical, target, false);
                let error = self
                    .failed
                    .lock()
                    .ok()
                    .and_then(|failed| failed.get(&key).map(|f| f.error.clone()));
                let starting = self
                    .starting
                    .lock()
                    .map(|set| set.contains(&key))
                    .unwrap_or(false);
                let status_state = if error.is_some() {
                    LspServerState::Error
                } else if starting {
                    LspServerState::Starting
                } else {
                    LspServerState::Stopped
                };
                return (
                    LspPositionResult {
                        state: status_state,
                        error,
                        definitions: Vec::new(),
                        references: Vec::new(),
                        hover: None,
                    },
                    false,
                );
            }
        };
        if let Err(err) = session.ensure_document(file).await {
            return (
                LspPositionResult {
                    state: session.state(),
                    error: Some(format!("{err:#}")),
                    definitions: Vec::new(),
                    references: Vec::new(),
                    hover: None,
                },
                false,
            );
        }
        let abs = canonical.join(file);
        let uri = path_to_uri(&abs);
        let utf8_positions = session.position_encoding();
        let (request_line, request_character) =
            request_position(&canonical, file, line, column, utf8_positions);
        let position = json!({
            "line": request_line,
            "character": request_character,
        });
        let text_doc = json!({ "uri": uri });
        let definitions_params = json!({
            "textDocument": text_doc,
            "position": position,
        });
        let references_params = json!({
            "textDocument": text_doc,
            "position": position,
            "context": { "includeDeclaration": true },
        });
        let hover_params = json!({
            "textDocument": text_doc,
            "position": position,
        });
        let fut = async {
            let (def, refs, hover) = tokio::join!(
                session.request("textDocument/definition", definitions_params, timeout),
                session.request("textDocument/references", references_params, timeout),
                session.request("textDocument/hover", hover_params, timeout),
            );
            let mut definitions = def
                .map(|value| locations_from_value(&canonical, &value))
                .unwrap_or_default();
            let mut references = refs
                .map(|value| locations_from_value(&canonical, &value))
                .unwrap_or_default();
            if normalize_to_utf16 && utf8_positions {
                normalize_locations_to_utf16(&canonical, &mut definitions);
                normalize_locations_to_utf16(&canonical, &mut references);
            }
            let hover = hover.ok().and_then(|value| hover_text(&value));
            let result = LspPositionResult {
                state: LspServerState::Ready,
                error: None,
                definitions,
                references,
                hover,
            };
            let encoding_utf8 = !normalize_to_utf16 && utf8_positions;
            (result, encoding_utf8)
        };
        fut.await
    }

    /// Returns already-published diagnostics for one file in `repo`.
    ///
    /// This is a strictly non-blocking, read-only lookup over in-memory session state: it never
    /// sends an RPC and never starts a language server.
    pub fn diagnostics_for_file(&self, repo: &Path, rel_path: &str) -> Vec<LspDiagnostic> {
        let canonical = Self::canonical_repo(repo);
        let has_repo_session = self
            .sessions
            .lock()
            .map(|map| map.keys().any(|key| key.repo_root == canonical))
            .unwrap_or(false);
        if !has_repo_session {
            return Vec::new();
        }
        let Some(target) = Self::target_for_file(&canonical, rel_path) else {
            return Vec::new();
        };
        let key = Self::key_for(&canonical, &target);
        let Some(session) = self.session_for_key(&key) else {
            return Vec::new();
        };
        let mut out = session.diagnostics_for_file(rel_path);
        out.sort_by(|a, b| {
            a.range
                .start_line
                .cmp(&b.range.start_line)
                .then_with(|| a.range.start_character.cmp(&b.range.start_character))
                .then_with(|| a.severity.cmp(&b.severity))
                .then_with(|| a.message.cmp(&b.message))
        });
        out.dedup_by(|a, b| {
            a.range == b.range && a.message == b.message && a.severity == b.severity
        });
        out
    }

    /// Error-severity diagnostics already published for one file (no RPCs / no lazy startup).
    pub fn error_diagnostics_for_file(
        &self,
        repo: &Path,
        rel_path: &str,
    ) -> Vec<LspDiagnostic> {
        self.diagnostics_for_file(repo, rel_path)
            .into_iter()
            .filter(|diag| diag.severity == 1)
            .collect()
    }

    /// Collects published diagnostics across all active sessions for `repo`.
    pub fn diagnostics_for_repo(&self, repo: &Path) -> Vec<LspDiagnostic> {
        let canonical = Self::canonical_repo(repo);
        let mut out = Vec::new();
        if let Ok(map) = self.sessions.lock() {
            for (key, session) in map.iter() {
                if key.repo_root != canonical {
                    continue;
                }
                out.extend(session.diagnostics());
            }
        }
        out.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then_with(|| a.range.start_line.cmp(&b.range.start_line))
                .then_with(|| a.range.start_character.cmp(&b.range.start_character))
                .then_with(|| a.message.cmp(&b.message))
        });
        out.dedup_by(|a, b| {
            a.file == b.file
                && a.range == b.range
                && a.message == b.message
                && a.severity == b.severity
        });
        out
    }

    /// Temporarily opens candidate caller files in open-file-only servers (TypeScript) so
    /// their compiler diagnostics are published, waits briefly, then closes them when idle.
    pub async fn collect_diagnostics_with_temp_open(
        self: &Arc<Self>,
        repo: &Path,
        candidate_files: &[String],
        wait: Duration,
    ) -> Vec<LspDiagnostic> {
        self.ensure_worker();
        let canonical = Self::canonical_repo(repo);
        let candidates: Vec<String> = candidate_files.to_vec();
        let mut opened_sessions: Vec<Arc<LspSession>> = Vec::new();
        let mut opened_any = false;
        if !candidates.is_empty() {
            let targets = discover_index_targets(&canonical);
            for target in targets {
                let Some(adapter) = adapter_for_pack(&target.pack_id) else {
                    continue;
                };
                if !adapter.temporary_open_candidate_callers() {
                    continue;
                }
                let key = Self::key_for(&canonical, &target);
                let Some(session) = self.session_for_key(&key) else {
                    continue;
                };
                if !session.is_ready() {
                    continue;
                }
                let mut session_opened = false;
                for path in &candidates {
                    let belongs = target.root.is_empty()
                        || path == &target.root
                        || path.starts_with(&format!("{}/", target.root));
                    if !belongs || !adapter.supports_path(path) || session.is_open(path) {
                        continue;
                    }
                    if session.ensure_document(path).await.is_ok() {
                        if let Ok(mut temp) = session.inner.temp_open_docs.lock() {
                            temp.insert(path.clone(), Instant::now());
                        }
                        session_opened = true;
                        opened_any = true;
                    }
                }
                if session_opened {
                    opened_sessions.push(Arc::clone(&session));
                }
            }
        }
        if opened_any && !wait.is_zero() {
            tokio::time::sleep(wait.min(Duration::from_millis(300))).await;
        }
        let diagnostics = self.diagnostics_for_repo(&canonical);
        if !opened_sessions.is_empty() {
            let weak_sessions: Vec<Weak<LspSession>> = opened_sessions
                .iter()
                .map(Arc::downgrade)
                .collect();
            let delay_ms = std::env::var("TOPO_CODE_LSP_TEMP_OPEN_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(500);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                for weak in weak_sessions {
                    let Some(session) = weak.upgrade() else {
                        continue;
                    };
                    for path in session.temp_docs() {
                        if session.inner.in_flight.load(Ordering::Relaxed) == 0 {
                            session.did_close(&path).await;
                        }
                    }
                }
            });
        }
        diagnostics
    }

    /// Closes temporary documents on idle/error sessions; also shuts down idle sessions.
    fn run_supervisor_pass(self: &Arc<Self>) {
        let ttl_ms = std::env::var("TOPO_CODE_LSP_IDLE_TTL_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(5 * 60 * 1000);
        let now = now_millis();
        let idle_sessions: Vec<(SessionKey, Arc<LspSession>)> = {
            let Ok(mut map) = self.sessions.lock() else {
                return;
            };
            let mut stop = Vec::new();
            for (key, session) in map.iter() {
                let last = session.inner.last_used_ms.load(Ordering::Relaxed);
                let idle = now.saturating_sub(last) as u64;
                if idle >= ttl_ms && session.inner.in_flight.load(Ordering::Relaxed) == 0 {
                    stop.push((key.clone(), Arc::clone(session)));
                }
            }
            for (key, _) in &stop {
                map.remove(key);
            }
            stop
        };
        for (_, session) in idle_sessions {
            tokio::spawn(async move {
                session.shutdown().await;
            });
        }
        // Refresh fallback-ready for servers that accepted initialize but emitted no progress.
        let ready_fallback: Vec<Arc<LspSession>> = {
            let Ok(map) = self.sessions.lock() else {
                return;
            };
            map.values()
                .filter(|session| {
                    session.state() == LspServerState::Indexing
                        && session.inner.state.lock().ok().is_some_and(|state| {
                            state.progress_tokens.is_empty()
                                && state
                                    .fallback_ready_after
                                    .is_some_and(|deadline| Instant::now() >= deadline)
                        })
                })
                .cloned()
                .collect()
        };
        for session in ready_fallback {
            session.set_state(LspServerState::Ready, None, None, None);
        }
        // Close temporary diagnostics documents that were left open because a request was
        // in flight during their initial cleanup pass.
        let stale_temp: Vec<(Arc<LspSession>, String)> = {
            let Ok(map) = self.sessions.lock() else {
                return;
            };
            map.values()
                .filter(|session| session.inner.in_flight.load(Ordering::Relaxed) == 0)
                .flat_map(|session| {
                    session
                        .stale_temp_docs(Duration::from_secs(1))
                        .into_iter()
                        .map(move |path| (Arc::clone(session), path))
                })
                .collect()
        };
        for (session, path) in stale_temp {
            tokio::spawn(async move {
                session.did_close(&path).await;
            });
        }
        // Retry crashed sessions and failed starts once their backoff has elapsed.
        let mut retry_targets: Vec<(PathBuf, IndexTarget)> = Vec::new();
        if let Ok(map) = self.sessions.lock() {
            for (key, session) in map.iter() {
                if session.state() == LspServerState::Error
                    && let Ok(state) = session.inner.state.lock()
                    && state.next_retry_at.is_some_and(|retry| Instant::now() >= retry)
                    && let Some(pack_id) = known_pack_id(&key.pack_id)
                {
                    retry_targets.push((
                        key.repo_root.clone(),
                        IndexTarget {
                            pack_id,
                            root: key.target_root.clone(),
                        },
                    ));
                }
            }
        }
        if let Ok(failed) = self.failed.lock() {
            for (key, fail) in failed.iter() {
                if Instant::now() >= fail.next_retry_at
                    && let Some(pack_id) = known_pack_id(&key.pack_id)
                {
                    retry_targets.push((
                        key.repo_root.clone(),
                        IndexTarget {
                            pack_id,
                            root: key.target_root.clone(),
                        },
                    ));
                }
            }
        }
        for (repo, target) in retry_targets {
            self.ensure_target_started(&repo, target, false);
        }
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        let sessions: Vec<Arc<LspSession>> = self
            .sessions
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        for session in sessions {
            session.kill_sync();
        }
    }
}

async fn supervisor_loop(weak: Weak<LspManager>) {
    let interval_ms = std::env::var("TOPO_CODE_LSP_SUPERVISOR_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(2_000);
    let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms.max(50)));
    loop {
        ticker.tick().await;
        let Some(manager) = weak.upgrade() else {
            return;
        };
        manager.run_supervisor_pass();
    }
}

async fn sync_worker(weak: Weak<LspManager>, mut rx: mpsc::UnboundedReceiver<SyncMsg>) {
    loop {
        let Some(first) = rx.recv().await else {
            return;
        };
        let mut pending: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
        let handle = |msg: SyncMsg, pending: &mut BTreeMap<PathBuf, BTreeSet<String>>| match msg {
            SyncMsg::Paths { repo, paths } => {
                let entry = pending.entry(repo).or_default();
                entry.extend(paths);
            }
        };
        handle(first, &mut pending);
        while let Ok(msg) = rx.try_recv() {
            handle(msg, &mut pending);
        }
        let Some(manager) = weak.upgrade() else {
            return;
        };
        for (repo, paths) in pending {
            let paths: Vec<String> = paths.into_iter().collect();
            let manifest_changed = paths.iter().any(|p| LspManager::is_manifest_change(p));
            if manifest_changed {
                let targets = discover_index_targets(&repo);
                for target in targets {
                    let key = LspManager::key_for(&repo, &target);
                    let old = manager.sessions.lock().ok().and_then(|mut map| map.remove(&key));
                    if let Some(old) = old {
                        old.shutdown().await;
                    }
                    manager.ensure_target_started(&repo, target, true);
                }
            }
            let sessions: Vec<(Arc<LspSession>, TargetInfo)> = {
                let Ok(map) = manager.sessions.lock() else {
                    continue;
                };
                map.iter()
                    .filter(|(key, _)| key.repo_root == repo)
                    .map(|(key, session)| {
                        (
                            Arc::clone(session),
                            TargetInfo {
                                root: key.target_root.clone(),
                                pack_id: key.pack_id.clone(),
                                repo: key.repo_root.clone(),
                            },
                        )
                    })
                    .collect()
            };
            let mut handled_paths: HashSet<String> = HashSet::new();
            for (session, target) in sessions {
                let state = session.state();
                for path in &paths {
                    if !target.contains(path) || LspManager::is_manifest_change(path) {
                        continue;
                    }
                    if matches!(
                        state,
                        LspServerState::Ready | LspServerState::Idle | LspServerState::Indexing
                    ) {
                        handled_paths.insert(path.clone());
                        if let Err(err) = session.ensure_document(path).await {
                            eprintln!(
                                "topo-code: LSP sync failed for {path}: {}",
                                format!("{err:#}")
                            );
                        }
                    }
                }
                if state == LspServerState::Error
                    && let Some(pack_id) = known_pack_id(&target.pack_id)
                {
                    manager.ensure_target_started(
                        &repo,
                        IndexTarget {
                            pack_id,
                            root: target.root.clone(),
                        },
                        false,
                    );
                }
            }
            let unhandled: Vec<String> = paths
                .into_iter()
                .filter(|path| {
                    !handled_paths.contains(path) && !LspManager::is_manifest_change(path)
                })
                .collect();
            if !unhandled.is_empty() {
                if let Ok(mut pending) = manager.pending_sync.lock() {
                    let entry = pending.entry(repo.clone()).or_default();
                    entry.extend(unhandled);
                }
                // Ensure targets are lazily started for repos with pending edits.
                manager.ensure_repo_started(&repo);
            }
        }
    }
}

struct TargetInfo {
    root: String,
    pack_id: String,
    #[allow(dead_code)]
    repo: PathBuf,
}

impl TargetInfo {
    fn contains(&self, path: &str) -> bool {
        let in_root = if self.root.is_empty() {
            true
        } else {
            path == self.root || path.starts_with(&format!("{}/", self.root))
        };
        in_root && target_supports_path(&self.pack_id, path)
    }
}

fn target_supports_path(pack_id: &str, path: &str) -> bool {
    adapter_for_pack(pack_id).is_some_and(|adapter| adapter.supports_path(path))
}

async fn start_session(
    repo: PathBuf,
    target: &IndexTarget,
    key: SessionKey,
    spec: LspServerSpec,
    restart_count: u32,
    status_tx: broadcast::Sender<LspStatusEvent>,
) -> Result<Arc<LspSession>> {
    let target_abs = target.abs_dir(&repo);
    if !target_abs.is_dir() {
        bail!("target directory does not exist: {}", target_abs.display());
    }
    let mut command = tokio::process::Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&target_abs)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("spawning language server {}", spec.program.display()))?;
    let pid = child.id().unwrap_or(0);
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("language server stdin unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("language server stdout unavailable"))?;
    let stderr = child.stderr.take();
    let adapter = adapter_for_pack(&spec.pack_id)
        .ok_or_else(|| anyhow!("no adapter registered for language server '{}'", spec.pack_id))?;
    let pending = Arc::new(Mutex::new(HashMap::new()));
    let connection = RpcConnection::new(stdin, Arc::clone(&pending));
    let now = now_millis();
    let fallback_ready_after = adapter
        .fallback_ready_delay()
        .map(|delay| Instant::now() + delay);
    let initial_state = LspServerState::Starting;
    let inner = Arc::new(SessionInner {
        key: key.clone(),
        repo: repo.clone(),
        target_abs: target_abs.clone(),
        state: Mutex::new(SessionInternalState {
            state: initial_state,
            error: None,
            message: Some("starting language server".to_string()),
            progress: None,
            progress_tokens: HashMap::new(),
            restart_count,
            next_retry_at: None,
            shutting_down: false,
            fallback_ready_after,
            server_quiescent: None,
            ready_settle_generation: 0,
        }),
        diagnostics: Mutex::new(BTreeMap::new()),
        pending: Arc::clone(&pending),
        connection,
        capabilities: Mutex::new(LspCapabilities::default()),
        open_docs: Mutex::new(HashMap::new()),
        temp_open_docs: Mutex::new(HashMap::new()),
        doc_sync_lock: tokio::sync::Mutex::new(()),
        child: Mutex::new(Some(child)),
        pid: AtomicU32::new(pid),
        last_used_ms: AtomicI64::new(now),
        in_flight: AtomicUsize::new(0),
        status_tx: status_tx.clone(),
    });
    let session = LspSession {
        inner: Arc::clone(&inner),
    };
    session.emit_status();

    if let Some(stderr) = stderr {
        let pack_id = spec.pack_id.to_string();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            let mut tail = Vec::new();
            while let Ok(Some(line)) = reader.next_line().await {
                if !line.trim().is_empty() {
                    tail.push(line);
                    if tail.len() > 20 {
                        tail.remove(0);
                    }
                }
            }
            let _ = (pack_id, tail);
        });
    }

    let reader_inner = Arc::clone(&inner);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_message(&mut reader).await {
                Ok(Some(message)) => {
                    handle_incoming(&reader_inner, message).await;
                }
                Ok(None) => {
                    reader_inner.connection.fail_all("language server exited");
                    if let Ok(mut state) = reader_inner.state.lock() {
                        if state.shutting_down {
                            return;
                        }
                        state.state = LspServerState::Error;
                        state.error = Some("language server exited unexpectedly".to_string());
                        state.message = None;
                        state.progress = None;
                        let restart_count = state.restart_count.saturating_add(1);
                        state.restart_count = restart_count;
                        state.next_retry_at = Some(Instant::now() + restart_backoff(restart_count));
                        let event = LspStatusEvent {
                            repo: reader_inner.key.repo_root.to_string_lossy().to_string(),
                            pack_id: reader_inner.key.pack_id.clone(),
                            root: reader_inner.key.root_label().to_string(),
                            state: state.state,
                            message: None,
                            error: state.error.clone(),
                            progress: None,
                            finished: true,
                        };
                        let _ = reader_inner.status_tx.send(event);
                    }
                    let child = reader_inner.child.lock().ok().and_then(|mut guard| guard.take());
                    if let Some(mut child) = child {
                        let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
                    }
                    return;
                }
                Err(err) => {
                    reader_inner.connection.fail_all(&format!("LSP read error: {err:#}"));
                    let mut state = match reader_inner.state.lock() {
                        Ok(state) => state,
                        Err(_) => return,
                    };
                    if !state.shutting_down {
                        state.state = LspServerState::Error;
                        state.error = Some(format!("LSP read error: {err:#}"));
                        let restart_count = state.restart_count.saturating_add(1);
                        state.restart_count = restart_count;
                        state.next_retry_at =
                            Some(Instant::now() + restart_backoff(restart_count));
                    }
                    return;
                }
            }
        }
    });

    // Initialize handshake.
    let root_uri = path_to_uri(&target_abs);
    let root_name = target_abs
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("workspace")
        .to_string();
    let mut init_params = json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "topo-code", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root_uri,
        "rootPath": target_abs.to_string_lossy(),
        "workspaceFolders": [{
            "uri": root_uri,
            "name": root_name,
        }],
        "capabilities": {
            "general": { "positionEncodings": ["utf-16", "utf-8"] },
            "workspace": {
                "workspaceFolders": true,
                "configuration": true,
                "workDoneProgress": true,
                "diagnostics": { "refreshSupport": true }
            },
            "textDocument": {
                "synchronization": {
                    "dynamicRegistration": false,
                    "willSave": false,
                    "willSaveWaitUntil": false,
                    "didSave": true
                },
                "definition": { "linkSupport": true },
                "references": {},
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "callHierarchy": {},
                "publishDiagnostics": { "relatedInformation": true }
            },
            "window": { "workDoneProgress": true },
            "experimental": { "serverStatusNotification": true }
        }
    });
    if let Some(options) = adapter.initialization_options(&repo, &target_abs) {
        init_params["initializationOptions"] = options;
    }
    let init_rx = session
        .inner
        .connection
        .send_request("initialize", init_params)
        .await
        .context("sending initialize")?;
    let init_value = match tokio::time::timeout(Duration::from_secs(15), init_rx).await {
        Ok(Ok(Ok(value))) => value,
        Ok(Ok(Err(message))) => bail!("initialize failed: {message}"),
        Ok(Err(_)) => bail!("initialize channel closed"),
        Err(_) => bail!("initialize timed out"),
    };
    let capabilities = init_value.get("capabilities");
    let call_hierarchy = capabilities
        .and_then(|c| c.get("callHierarchyProvider"))
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
    let utf8_positions = capabilities
        .and_then(|c| c.get("positionEncoding"))
        .and_then(|v| v.as_str())
        .is_some_and(|enc| enc.eq_ignore_ascii_case("utf-8"));
    if let Ok(mut caps) = session.inner.capabilities.lock() {
        caps.call_hierarchy = call_hierarchy;
        caps.utf8_positions = utf8_positions;
    }
    session
        .inner
        .connection
        .notify("initialized", json!({}))
        .await
        .context("sending initialized")?;

    let initial = if adapter.indexes_on_start() {
        LspServerState::Indexing
    } else {
        LspServerState::Idle
    };
    let message = if initial == LspServerState::Indexing {
        Some("indexing workspace".to_string())
    } else {
        None
    };
    if initial == LspServerState::Indexing
        && let Ok(mut state) = session.inner.state.lock()
    {
        state.fallback_ready_after =
            Some(Instant::now() + adapter.fallback_ready_delay().unwrap_or(Duration::from_secs(2)));
    }
    session.set_state(initial, None, message, None);
    Ok(Arc::new(session))
}

async fn handle_incoming(inner: &Arc<SessionInner>, message: Value) {
    let method = message.get("method").and_then(|m| m.as_str());
    let id = message.get("id").cloned();
    if let Some(method) = method {
        if let Some(id) = id {
            // Server-to-client request.
            let result = match method {
                "workspace/configuration" => {
                    let count = message
                        .get("params")
                        .and_then(|p| p.get("items"))
                        .and_then(|i| i.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    Value::Array(vec![Value::Null; count])
                }
                "workspace/workspaceFolders" => {
                    let target_uri = path_to_uri(&inner.target_abs);
                    json!([{ "uri": target_uri, "name": "workspace" }])
                }
                "window/workDoneProgress/create"
                | "client/registerCapability"
                | "client/unregisterCapability"
                | "window/showMessageRequest" => Value::Null,
                _ => {
                    let _ = inner
                        .connection
                        .respond_error(id, -32601, &format!("method not found: {method}"))
                        .await;
                    return;
                }
            };
            let _ = inner.connection.respond(id, result).await;
            return;
        }
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "textDocument/publishDiagnostics" => {
                handle_publish_diagnostics(inner, &params);
            }
            "$/progress" => {
                handle_progress(inner, &params);
            }
            "experimental/serverStatus" => {
                let quiescent = params
                    .get("quiescent")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let message = params
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let mut settle_generation: Option<u64> = None;
                let mut emit = false;
                {
                    let Ok(mut state) = inner.state.lock() else {
                        return;
                    };
                    state.server_quiescent = Some(quiescent);
                    state.fallback_ready_after = None;
                    state.ready_settle_generation = state.ready_settle_generation.wrapping_add(1);
                    if quiescent {
                        if state.state == LspServerState::Indexing {
                            if state.progress_tokens.is_empty() {
                                // Brief quiet window avoids flashing Ready between rust-analyzer's
                                // indexing phase and its immediate post-index `cargo check` pass.
                                state.progress = None;
                                settle_generation = Some(state.ready_settle_generation);
                            }
                        } else if state.state != LspServerState::Ready {
                            state.state = LspServerState::Ready;
                            state.error = None;
                            state.message = message;
                            state.progress = None;
                            state.progress_tokens.clear();
                            emit = true;
                        }
                    } else {
                        state.state = LspServerState::Indexing;
                        state.message = message;
                        emit = true;
                    }
                }
                if emit {
                    emit_inner_status(inner);
                }
                if let Some(generation) = settle_generation {
                    schedule_ready_settle(Arc::clone(inner), generation);
                }
            }
            "window/logMessage" | "window/showMessage" => {
                if let Some(msg) = params.get("message").and_then(|v| v.as_str()) {
                    eprintln!("topo-code lsp [{}]: {msg}", inner.key.pack_id);
                }
            }
            _ => {}
        }
        return;
    }
    if let Some(id) = id.and_then(|v| v.as_i64()) {
        let sender = inner.pending.lock().ok().and_then(|mut map| map.remove(&id));
        if let Some(sender) = sender {
            if let Some(error) = message.get("error") {
                let msg = error
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown LSP error")
                    .to_string();
                let _ = sender.send(Err(msg));
            } else {
                let _ = sender.send(Ok(message.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
    }
}

fn emit_inner_status(inner: &Arc<SessionInner>) {
    if let Ok(state) = inner.state.lock() {
        let event = LspStatusEvent {
            repo: inner.key.repo_root.to_string_lossy().to_string(),
            pack_id: inner.key.pack_id.clone(),
            root: inner.key.root_label().to_string(),
            state: state.state,
            message: state.message.clone(),
            error: state.error.clone(),
            progress: state.progress.clone(),
            finished: matches!(
                state.state,
                LspServerState::Idle
                    | LspServerState::Ready
                    | LspServerState::Stopped
                    | LspServerState::Error
            ),
        };
        let _ = inner.status_tx.send(event);
    }
}

fn handle_publish_diagnostics(inner: &Arc<SessionInner>, params: &Value) {
    let Some(uri) = params.get("uri").and_then(|u| u.as_str()) else {
        return;
    };
    let Some(path) = uri_to_path(uri) else {
        return;
    };
    let Some(rel) = repo_relative_path(&inner.repo, &path) else {
        return;
    };
    let mut diagnostics = Vec::new();
    if let Some(items) = params.get("diagnostics").and_then(|d| d.as_array()) {
        for item in items {
            let Some(range) = item.get("range").and_then(LspRange::from_json) else {
                continue;
            };
            let severity = item
                .get("severity")
                .and_then(|s| s.as_u64())
                .unwrap_or(1) as u8;
            let message = item
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string();
            let source = item
                .get("source")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let code = item.get("code").map(|code| match code {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            diagnostics.push(LspDiagnostic {
                file: rel.clone(),
                range,
                severity,
                message,
                source,
                code,
            });
        }
    }
    if let Ok(mut map) = inner.diagnostics.lock() {
        if diagnostics.is_empty() {
            map.remove(&rel);
        } else {
            map.insert(rel, diagnostics);
        }
    }
}

fn handle_progress(inner: &Arc<SessionInner>, params: &Value) {
    let token = match params.get("token") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => return,
    };
    let Some(value) = params.get("value") else {
        return;
    };
    let kind = value.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let mut changed_event: Option<LspStatusEvent> = None;
    let mut settle_generation: Option<u64> = None;
    {
        let Ok(mut state) = inner.state.lock() else {
            return;
        };
        match kind {
            "begin" => {
                let progress = LspProgress {
                    percentage: value.get("percentage").and_then(|v| v.as_u64()).map(|v| v as u32),
                    message: value
                        .get("message")
                        .or_else(|| value.get("title"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    title: value.get("title").and_then(|v| v.as_str()).map(str::to_string),
                };
                state.progress_tokens.insert(token, progress.clone());
                state.progress = Some(progress.clone());
                state.state = LspServerState::Indexing;
                state.message = progress.message.clone().or(progress.title.clone());
                // The server emits progress, so the no-progress fallback no longer applies.
                state.fallback_ready_after = None;
                state.ready_settle_generation = state.ready_settle_generation.wrapping_add(1);
                changed_event = Some(status_event_for_inner(inner, &state));
            }
            "report" => {
                let existing = state.progress_tokens.entry(token.clone()).or_default().clone();
                let progress = LspProgress {
                    percentage: value
                        .get("percentage")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .or(existing.percentage),
                    message: value
                        .get("message")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or(existing.message),
                    title: existing.title,
                };
                state.progress_tokens.insert(token, progress.clone());
                state.progress = Some(progress.clone());
                state.message = progress.message.clone();
                if matches!(state.state, LspServerState::Ready | LspServerState::Idle) {
                    state.state = LspServerState::Indexing;
                }
                state.fallback_ready_after = None;
                state.ready_settle_generation = state.ready_settle_generation.wrapping_add(1);
                changed_event = Some(status_event_for_inner(inner, &state));
            }
            "end" => {
                state.progress_tokens.remove(&token);
                if state.progress_tokens.is_empty() {
                    state.progress = None;
                    if state.state == LspServerState::Indexing
                        && state.server_quiescent != Some(false)
                    {
                        // Wait for a brief quiet period before marking Ready so sequential
                        // startup phases do not flash Ready between progress tokens.
                        state.fallback_ready_after = None;
                        state.ready_settle_generation = state.ready_settle_generation.wrapping_add(1);
                        settle_generation = Some(state.ready_settle_generation);
                    }
                } else if let Some(last) = state.progress_tokens.values().last() {
                    state.progress = Some(last.clone());
                }
                changed_event = Some(status_event_for_inner(inner, &state));
            }
            _ => {}
        }
    }
    if let Some(event) = changed_event {
        let _ = inner.status_tx.send(event);
    }
    if let Some(generation) = settle_generation {
        schedule_ready_settle(Arc::clone(inner), generation);
    }
}

fn schedule_ready_settle(inner: Arc<SessionInner>, generation: u64) {
    let delay_ms = std::env::var("TOPO_CODE_LSP_READY_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(500);
    let weak = Arc::downgrade(&inner);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let event = {
            let Ok(mut state) = inner.state.lock() else {
                return;
            };
            if state.shutting_down
                || state.ready_settle_generation != generation
                || state.state != LspServerState::Indexing
                || !state.progress_tokens.is_empty()
                || state.server_quiescent == Some(false)
            {
                return;
            }
            state.state = LspServerState::Ready;
            state.error = None;
            state.message = None;
            state.progress = None;
            state.fallback_ready_after = None;
            status_event_for_inner(&inner, &state)
        };
        let _ = inner.status_tx.send(event);
    });
}

fn status_event_for_inner(inner: &Arc<SessionInner>, state: &SessionInternalState) -> LspStatusEvent {
    LspStatusEvent {
        repo: inner.key.repo_root.to_string_lossy().to_string(),
        pack_id: inner.key.pack_id.clone(),
        root: inner.key.root_label().to_string(),
        state: state.state,
        message: state.message.clone(),
        error: state.error.clone(),
        progress: state.progress.clone(),
        finished: matches!(
            state.state,
            LspServerState::Idle
                | LspServerState::Ready
                | LspServerState::Stopped
                | LspServerState::Error
        ),
    }
}

/// Converts the 1-based HTTP line and UTF-16 column into the session's negotiated LSP
/// position encoding. Clients always speak UTF-16 character offsets, matching the LSP default.
fn request_position(
    repo: &Path,
    file: &str,
    line: usize,
    column: usize,
    utf8: bool,
) -> (u32, u32) {
    let lsp_line = line.saturating_sub(1) as u32;
    let lsp_character = column as u32;
    if !utf8 {
        return (lsp_line, lsp_character);
    }
    let Ok(source) = std::fs::read_to_string(repo.join(file)) else {
        return (lsp_line, lsp_character);
    };
    let byte = lsp_position_to_byte(&source, lsp_line, lsp_character, false);
    byte_to_lsp_position(&source, byte, true)
}

/// Rewrites LSP UTF-8 ranges into UTF-16 character offsets for the public API and tree-sitter
/// symbol mapping.
fn normalize_locations_to_utf16(repo: &Path, locations: &mut [LspLocation]) {
    for location in locations {
        let Ok(source) = std::fs::read_to_string(repo.join(&location.file)) else {
            continue;
        };
        let start_byte = lsp_position_to_byte(
            &source,
            location.range.start_line,
            location.range.start_character,
            true,
        );
        let end_byte = lsp_position_to_byte(
            &source,
            location.range.end_line,
            location.range.end_character,
            true,
        );
        let (start_line, start_character) = byte_to_lsp_position(&source, start_byte, false);
        let (end_line, end_character) = byte_to_lsp_position(&source, end_byte, false);
        location.range = LspRange {
            start_line,
            start_character,
            end_line,
            end_character,
        };
    }
}

pub(crate) fn language_id_for_path(rel_path: &str) -> &'static str {
    match LanguageId::from_path(rel_path) {
        Some(LanguageId::TypeScript) => "typescript",
        Some(LanguageId::Tsx) => "typescriptreact",
        Some(LanguageId::Rust) => "rust",
        None => match Path::new(rel_path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
        {
            "go" => "go",
            "js" | "mjs" | "cjs" => "javascript",
            "jsx" => "javascriptreact",
            "json" => "json",
            "toml" => "toml",
            _ => "plaintext",
        },
    }
}

pub(crate) fn hover_text(value: &Value) -> Option<String> {
    let contents = value.get("contents")?;
    match contents {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map
            .get("value")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| match item {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(map) => map
                        .get("value")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    _ => None,
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

fn hash_text(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn restart_backoff(restart_count: u32) -> Duration {
    let exp = restart_count.saturating_sub(1).min(5);
    let base_ms = 500u64.saturating_mul(1u64 << exp);
    Duration::from_millis(base_ms.min(30_000))
}
