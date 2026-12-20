use crate::provider::{ProviderKind, complete_short_text, stream_chat_completion};
use crate::store::{PersistedSessionMeta, ResolvedSearchProvider, SETTING_SUMMARY_MODEL, Store};
use crate::tools::{
    ToolContext, ToolExecResult, execute_tool_with_context, tool_definitions_with_options,
    tool_is_mutating,
};
use crate::types::{
    AgentConfig, AgentEvent, AgentStatus, ChatMessage, PromptTimings, SessionListItem,
    SessionSnapshot, TokenUsage, ToolCall, TurnTimings,
};
use anyhow::Result;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

const MAX_PARALLEL_TOOL_CALLS_PER_TURN: usize = 16;
/// Maximum number of idle persisted sessions kept in the in-memory cache.
const MAX_IDLE_SESSIONS: usize = 16;
/// Maximum number of read-only tool calls from one phase executed concurrently.
const MAX_CONCURRENT_READ_TOOL_CALLS: usize = 8;

fn validate_parallel_tool_call_batch(tool_calls: &[ToolCall]) -> Result<()> {
    if tool_calls.len() > MAX_PARALLEL_TOOL_CALLS_PER_TURN {
        anyhow::bail!(
            "model requested {} parallel tool calls in one turn, exceeding the limit of {}; rejected the batch without executing any tools",
            tool_calls.len(),
            MAX_PARALLEL_TOOL_CALLS_PER_TURN
        );
    }
    Ok(())
}

const SYSTEM_PROMPT: &str = include_str!("../system_prompt.md");

fn current_utc_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_env_block(repo: &Path) -> String {
    let branch = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let mut out = format!(
        "<env>\n  Repository root: {}\n  Platform: {}\n  Date: {}",
        repo.display(),
        std::env::consts::OS,
        current_utc_date()
    );
    if let Some(b) = branch {
        out.push_str(&format!("\n  Git branch: {b}"));
    }
    out.push_str("\n</env>");
    out
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct AgentSession {
    pub session_id: String,
    pub summary: Option<String>,
    pub config: AgentConfig,
    pub status: AgentStatus,
    pub messages: Vec<ChatMessage>,
    pub persisted_message_count: usize,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
    pub timings: Vec<PromptTimings>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AgentSession {
    pub fn new(config: AgentConfig) -> Self {
        let session_id = Uuid::new_v4().to_string();
        Self::with_session_id(session_id, config)
    }

    fn with_session_id(session_id: String, config: AgentConfig) -> Self {
        let now = now_epoch_ms();
        Self {
            session_id,
            summary: None,
            config,
            status: AgentStatus::Idle,
            messages: Vec::new(),
            persisted_message_count: 0,
            usage: TokenUsage::default(),
            turn: 0,
            last_error: None,
            timings: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            session_id: self.session_id.clone(),
            summary: self.summary.clone(),
            status: self.status,
            model: self.config.model.clone(),
            reasoning_effort: self.config.reasoning_effort.clone(),
            messages: self.messages.clone(),
            usage: self.usage.clone(),
            turn: self.turn,
            last_error: self.last_error.clone(),
            timings: self.timings.clone(),
        }
    }

    pub fn persist_to(&mut self, store: &Store) {
        let repo_str = self.config.repo.to_string_lossy();
        let meta = PersistedSessionMeta {
            session_id: &self.session_id,
            repo: &repo_str,
            summary: self.summary.as_deref(),
            model: &self.config.model,
            status: self.status,
            usage: &self.usage,
            turn: self.turn,
            last_error: self.last_error.as_deref(),
            timings: &self.timings,
            max_turns: self.config.max_turns,
            model_provider_id: self.config.model_provider_id.as_deref(),
            reasoning_effort: self.config.reasoning_effort.as_deref(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        };
        if let Ok(new_count) =
            store.save_session_incremental(&meta, &self.messages, self.persisted_message_count)
        {
            self.persisted_message_count = new_count;
        }
    }
}

fn truncate_summary(prompt: &str, max_chars: usize) -> String {
    let single_line: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line
    } else {
        let prefix: String = single_line.chars().take(max_chars).collect();
        format!("{}…", prefix.trim_end())
    }
}

/// Evicts least-recently-used idle sessions from the in-memory cache when persistence can
/// reload them from the store. Running sessions and `keep_id` are never evicted.
fn prune_idle_session_cache(
    sessions: &Arc<Mutex<HashMap<String, Arc<Mutex<AgentSession>>>>>,
    persisted: bool,
    keep_id: Option<&str>,
) {
    if !persisted {
        return;
    }
    let entries: Vec<(String, Arc<Mutex<AgentSession>>)> = match sessions.lock() {
        Ok(map) => map
            .iter()
            .map(|(id, arc)| (id.clone(), arc.clone()))
            .collect(),
        Err(_) => return,
    };
    if entries.len() <= MAX_IDLE_SESSIONS {
        return;
    }
    let mut idle: Vec<(i64, String, Arc<Mutex<AgentSession>>)> = Vec::new();
    for (id, arc) in entries {
        if let Ok(sess) = arc.lock()
            && sess.status != AgentStatus::Running
        {
            idle.push((sess.updated_at, id, arc.clone()));
        }
    }
    if idle.len() <= MAX_IDLE_SESSIONS {
        return;
    }
    idle.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let excess = idle.len() - MAX_IDLE_SESSIONS;
    let mut evicted = 0;
    for (_, id, arc) in idle {
        if evicted >= excess {
            break;
        }
        if keep_id == Some(id.as_str()) {
            continue;
        }
        let Ok(sess) = arc.lock() else {
            continue;
        };
        if sess.status == AgentStatus::Running {
            continue;
        }
        let Ok(mut map) = sessions.lock() else {
            continue;
        };
        if map
            .get(&id)
            .is_some_and(|existing| Arc::ptr_eq(existing, &arc))
        {
            map.remove(&id);
            evicted += 1;
        }
    }
}

pub struct AgentRuntime {
    sessions: Arc<Mutex<HashMap<String, Arc<Mutex<AgentSession>>>>>,
    index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>,
    events_tx: broadcast::Sender<AgentEvent>,
    cancel_txs: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    http_client: reqwest::Client,
    store: Option<Arc<Store>>,
}

impl AgentRuntime {
    pub fn new(index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>) -> Self {
        let store = Store::open_default().ok().map(Arc::new);
        Self::with_store(index_cache, store)
    }

    pub fn with_store(
        index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>,
        store: Option<Arc<Store>>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(2048);
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            index_cache,
            events_tx,
            cancel_txs: Arc::new(Mutex::new(HashMap::new())),
            http_client: reqwest::Client::new(),
            store,
        }
    }

    pub fn store(&self) -> Option<&Arc<Store>> {
        self.store.as_ref()
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events_tx.subscribe()
    }

    pub fn snapshot(&self, session_id: Option<&str>) -> Option<SessionSnapshot> {
        let sessions = self.sessions.lock().ok()?;
        if let Some(id) = session_id {
            let sess_arc = sessions.get(id)?.clone();
            drop(sessions);
            let guard = sess_arc.lock().ok()?;
            return Some(guard.snapshot());
        }
        let mut best: Option<(i64, SessionSnapshot)> = None;
        let arcs: Vec<Arc<Mutex<AgentSession>>> = sessions.values().cloned().collect();
        drop(sessions);
        for sess_arc in arcs {
            if let Ok(guard) = sess_arc.lock() {
                let updated = guard.updated_at;
                if best.as_ref().is_none_or(|(prev, _)| updated > *prev) {
                    best = Some((updated, guard.snapshot()));
                }
            }
        }
        best.map(|(_, snap)| snap)
    }

    pub fn snapshots(&self) -> Vec<SessionSnapshot> {
        let arcs: Vec<Arc<Mutex<AgentSession>>> = match self.sessions.lock() {
            Ok(map) => map.values().cloned().collect(),
            Err(_) => return Vec::new(),
        };
        let mut items: Vec<(i64, SessionSnapshot)> = Vec::with_capacity(arcs.len());
        for sess_arc in arcs {
            if let Ok(guard) = sess_arc.lock() {
                items.push((guard.updated_at, guard.snapshot()));
            }
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));
        items.into_iter().map(|(_, s)| s).collect()
    }

    pub fn running_session_ids(&self) -> Vec<String> {
        let arcs: Vec<Arc<Mutex<AgentSession>>> = match self.sessions.lock() {
            Ok(map) => map.values().cloned().collect(),
            Err(_) => return Vec::new(),
        };
        let mut ids = Vec::new();
        for sess_arc in arcs {
            if let Ok(guard) = sess_arc.lock()
                && guard.status == AgentStatus::Running
            {
                ids.push(guard.session_id.clone());
            }
        }
        ids.sort();
        ids
    }

    pub fn has_running_sessions(&self) -> bool {
        !self.running_session_ids().is_empty()
    }

    fn persist_session(&self, sess: &mut AgentSession) {
        sess.updated_at = now_epoch_ms();
        if let Some(store) = &self.store {
            sess.persist_to(store);
        }
    }

    fn prune_idle_sessions(&self, keep_id: Option<&str>) {
        prune_idle_session_cache(&self.sessions, self.store.is_some(), keep_id);
    }

    pub fn list_sessions(&self, repo: &Path) -> Result<Vec<SessionListItem>> {
        let repo_str = repo.to_string_lossy().to_string();
        let mut by_id: HashMap<String, SessionListItem> = HashMap::new();

        if let Some(store) = &self.store {
            let records = store.list_sessions_for_repo(&repo_str, 50)?;
            for r in records {
                let summary = r
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "Untitled session".to_string());
                by_id.insert(
                    r.session_id.clone(),
                    SessionListItem {
                        session_id: r.session_id,
                        summary,
                        repo: r.repo,
                        model: r.model,
                        status: r.status,
                        turn: r.turn,
                        usage: r.usage,
                        created_at: r.created_at,
                        updated_at: r.updated_at,
                    },
                );
            }
        }

        // Overlay live in-memory session state so running sessions are always accurate.
        let arcs: Vec<Arc<Mutex<AgentSession>>> = match self.sessions.lock() {
            Ok(map) => map.values().cloned().collect(),
            Err(_) => Vec::new(),
        };
        for sess_arc in arcs {
            if let Ok(sess) = sess_arc.lock()
                && sess.config.repo == repo
            {
                let summary = sess
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "Untitled session".to_string());
                by_id.insert(
                    sess.session_id.clone(),
                    SessionListItem {
                        session_id: sess.session_id.clone(),
                        summary,
                        repo: sess.config.repo.to_string_lossy().to_string(),
                        model: sess.config.model.clone(),
                        status: sess.status,
                        turn: sess.turn,
                        usage: sess.usage.clone(),
                        created_at: sess.created_at,
                        updated_at: sess.updated_at,
                    },
                );
            }
        }

        let mut items: Vec<SessionListItem> = by_id.into_values().collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(items)
    }

    fn load_session_arc(&self, session_id: &str) -> Result<Arc<Mutex<AgentSession>>> {
        // Return the live in-memory session if already loaded (even if running).
        if let Ok(map) = self.sessions.lock()
            && let Some(existing) = map.get(session_id)
        {
            return Ok(existing.clone());
        }

        let store = self
            .store
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("session store is not available"))?;
        let rec = store
            .load_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session '{session_id}' not found"))?;
        let persisted_message_count = rec.messages.len();

        let status = if rec.status == AgentStatus::Running {
            AgentStatus::Cancelled
        } else {
            rec.status
        };
        let config = AgentConfig {
            repo: std::path::PathBuf::from(&rec.repo),
            model: rec.model.clone(),
            model_provider_id: rec.model_provider_id.clone(),
            api_key: None,
            base_url: None,
            max_turns: rec.max_turns,
            reasoning_effort: rec.reasoning_effort.clone(),
            client_send_at_ms: None,
        };
        let sess = AgentSession {
            session_id: rec.session_id.clone(),
            summary: rec.summary,
            config,
            status,
            messages: rec.messages,
            persisted_message_count,
            usage: rec.usage,
            turn: rec.turn,
            last_error: rec.last_error,
            timings: rec.timings,
            created_at: rec.created_at,
            updated_at: rec.updated_at,
        };
        let arc = Arc::new(Mutex::new(sess));

        let cached = {
            let mut map = self
                .sessions
                .lock()
                .map_err(|_| anyhow::anyhow!("sessions mutex poisoned"))?;
            // Avoid racing against a concurrent load of the same session_id.
            let entry = map.entry(session_id.to_string()).or_insert_with(|| arc.clone());
            entry.clone()
        };
        self.prune_idle_sessions(Some(session_id));
        Ok(cached)
    }

    pub fn load_session(&self, session_id: &str) -> Result<SessionSnapshot> {
        let arc = self.load_session_arc(session_id)?;
        let guard = arc
            .lock()
            .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
        Ok(guard.snapshot())
    }

    pub fn stop(&self, session_id: &str) -> bool {
        if let Ok(guard) = self.cancel_txs.lock()
            && let Some(tx) = guard.get(session_id)
        {
            let _ = tx.send(true);
            return true;
        }
        false
    }

    pub fn stop_all(&self) -> usize {
        let Ok(guard) = self.cancel_txs.lock() else {
            return 0;
        };
        let mut count = 0;
        for tx in guard.values() {
            let _ = tx.send(true);
            count += 1;
        }
        count
    }

    pub fn close_session(&self, session_id: &str) {
        self.stop(session_id);
        if let Ok(mut cguard) = self.cancel_txs.lock() {
            cguard.remove(session_id);
        }
        if let Ok(mut sguard) = self.sessions.lock() {
            sguard.remove(session_id);
        }
    }

    pub fn reset(&self) {
        self.stop_all();
        if let Ok(mut cguard) = self.cancel_txs.lock() {
            cguard.clear();
        }
        if let Ok(mut sguard) = self.sessions.lock() {
            sguard.clear();
        }
    }

    pub fn delete_session(&self, session_id: &str) -> Result<bool> {
        self.close_session(session_id);
        let Some(store) = &self.store else {
            return Ok(false);
        };
        store.delete_session(session_id)
    }

    pub fn start_prompt(
        &self,
        session_id: Option<String>,
        config: AgentConfig,
        prompt: String,
    ) -> Result<SessionSnapshot> {
        let prompt_started = Instant::now();
        let server_received_at_ms = now_epoch_ms();

        let (provider_kind, api_key, base_url, resolved_model_provider_id) =
            if let Some(store) = &self.store {
                let resolved = store.resolve_auth(
                    config.model_provider_id.as_deref(),
                    config.api_key.as_deref(),
                    config.base_url.as_deref(),
                )?;
                (
                    ProviderKind::from_str(&resolved.provider)?,
                    resolved.api_key,
                    resolved.base_url,
                    resolved.model_provider_id,
                )
            } else {
                (
                    ProviderKind::OpenRouter,
                    config.resolve_api_key()?,
                    config.resolve_base_url(),
                    None,
                )
            };

        if let (Some(store), Some(pid)) = (&self.store, resolved_model_provider_id.as_deref()) {
            let _ = store.update_model_provider_selection(
                pid,
                &config.model,
                config.reasoning_effort.as_deref(),
            );
        }
        let auth_resolved_ms = Some(prompt_started.elapsed().as_millis() as u64);

        let fallback_summary = truncate_summary(&prompt, 50);
        let is_new_session;
        let prompt_idx;
        let session_arc: Arc<Mutex<AgentSession>>;
        let snapshot: SessionSnapshot;

        match session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => {
                let new_id = Uuid::new_v4().to_string();
                let mut sess = AgentSession::with_session_id(new_id.clone(), config.clone());
                sess.summary = Some(fallback_summary.clone());
                sess.status = AgentStatus::Running;
                sess.timings.push(PromptTimings {
                    prompt_index: 1,
                    client_send_at_ms: config.client_send_at_ms,
                    server_received_at_ms,
                    auth_resolved_ms,
                    turns: Vec::new(),
                });
                prompt_idx = 0;
                self.persist_session(&mut sess);
                snapshot = sess.snapshot();
                let arc = Arc::new(Mutex::new(sess));
                let mut map = self
                    .sessions
                    .lock()
                    .map_err(|_| anyhow::anyhow!("sessions mutex poisoned"))?;
                let inserted_id = new_id.clone();
                map.insert(new_id, arc.clone());
                drop(map);
                self.prune_idle_sessions(Some(&inserted_id));
                session_arc = arc;
                is_new_session = true;
            }
            Some(target_id) => {
                let arc = self.load_session_arc(target_id)?;
                {
                    let mut sess = arc
                        .lock()
                        .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
                    if sess.status == AgentStatus::Running {
                        anyhow::bail!("agent session is already running");
                    }
                    if sess.config.repo != config.repo {
                        anyhow::bail!(
                            "session '{target_id}' belongs to a different repository ({})",
                            sess.config.repo.display()
                        );
                    }
                    sess.config = config.clone();
                    if sess.summary.is_none() {
                        sess.summary = Some(fallback_summary.clone());
                    }
                    sess.status = AgentStatus::Running;
                    sess.last_error = None;
                    // Re-register in case the idle-session cache evicted this entry between
                    // `load_session_arc` returning it and this activation.
                    {
                        let mut map = self
                            .sessions
                            .lock()
                            .map_err(|_| anyhow::anyhow!("sessions mutex poisoned"))?;
                        map.insert(target_id.to_string(), arc.clone());
                    }
                    let next_idx = sess.timings.len() + 1;
                    sess.timings.push(PromptTimings {
                        prompt_index: next_idx,
                        client_send_at_ms: config.client_send_at_ms,
                        server_received_at_ms,
                        auth_resolved_ms,
                        turns: Vec::new(),
                    });
                    prompt_idx = sess.timings.len() - 1;
                    self.persist_session(&mut sess);
                    snapshot = sess.snapshot();
                }
                session_arc = arc;
                is_new_session = false;
            }
        }

        let active_session_id = snapshot.session_id.clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let cancel_tx_for_cleanup = cancel_tx.clone();
        if let Ok(mut cguard) = self.cancel_txs.lock() {
            cguard.insert(active_session_id.clone(), cancel_tx);
        }

        if is_new_session {
            let _ = self.events_tx.send(AgentEvent::SessionStarted {
                session_id: active_session_id.clone(),
                model: snapshot.model.clone(),
            });
            if let Some(summary) = snapshot.summary.clone() {
                let _ = self.events_tx.send(AgentEvent::SessionSummaryUpdated {
                    session_id: active_session_id.clone(),
                    summary,
                });
            }

            // Spawn background summary generation if summary_model is configured.
            if let Some(store) = self.store.clone()
                && let Ok(Some(summary_model)) = store.get_setting(SETTING_SUMMARY_MODEL)
            {
                let summary_model = summary_model.trim().to_string();
                if !summary_model.is_empty() {
                    let http_client = self.http_client.clone();
                    let base_url = base_url.clone();
                    let api_key = api_key.clone();
                    let session_id = active_session_id.clone();
                    let prompt_for_summary = prompt.clone();
                    let session_arc_summary = session_arc.clone();
                    let events_tx = self.events_tx.clone();
                    tokio::spawn(async move {
                        let sys = "Summarize the user's coding task in 4-7 words as a concise session title. Return only the title, without quotes or trailing punctuation.";
                        if let Ok(raw) = complete_short_text(
                            provider_kind,
                            &http_client,
                            &base_url,
                            &api_key,
                            &summary_model,
                            sys,
                            &prompt_for_summary,
                        )
                        .await
                        {
                            let cleaned = raw
                                .trim()
                                .trim_matches('"')
                                .trim_matches('\'')
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            if !cleaned.is_empty() {
                                let final_summary: String = cleaned.chars().take(80).collect();
                                if let Ok(mut sess) = session_arc_summary.lock() {
                                    sess.summary = Some(final_summary.clone());
                                }
                                let _ = store.update_session_summary(&session_id, &final_summary);
                                let _ = events_tx.send(AgentEvent::SessionSummaryUpdated {
                                    session_id,
                                    summary: final_summary,
                                });
                            }
                        }
                    });
                }
            }
        }
        let _ = self.events_tx.send(AgentEvent::StatusChanged {
            session_id: active_session_id.clone(),
            status: AgentStatus::Running,
            message: None,
        });

        let index_cache = self.index_cache.clone();
        let events_tx = self.events_tx.clone();
        let http_client = self.http_client.clone();
        let store = self.store.clone();
        let cancel_txs = self.cancel_txs.clone();
        let sessions = self.sessions.clone();

        tokio::spawn(async move {
            let res = run_agent_loop(
                &active_session_id,
                session_arc.clone(),
                index_cache,
                events_tx.clone(),
                http_client,
                store.clone(),
                provider_kind,
                base_url,
                api_key,
                prompt,
                prompt_started,
                prompt_idx,
                &mut cancel_rx,
            )
            .await;

            let (final_status, err_msg) = match res {
                Ok(status) => (status, None),
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg == "cancelled" {
                        (AgentStatus::Cancelled, None)
                    } else {
                        (AgentStatus::Error, Some(msg))
                    }
                }
            };

            if let Ok(mut cguard) = cancel_txs.lock()
                && cguard
                    .get(&active_session_id)
                    .is_some_and(|existing| existing.same_channel(&cancel_tx_for_cleanup))
            {
                cguard.remove(&active_session_id);
            }

            if let Ok(mut sess) = session_arc.lock() {
                sess.status = final_status;
                sess.last_error = err_msg.clone();
                sess.updated_at = now_epoch_ms();
                if let Some(store) = &store {
                    sess.persist_to(store);
                }
            }
            prune_idle_session_cache(&sessions, store.is_some(), Some(&active_session_id));
            let _ = events_tx.send(AgentEvent::StatusChanged {
                session_id: active_session_id,
                status: final_status,
                message: err_msg,
            });
        });

        Ok(snapshot)
    }
}

struct ToolExecEnv<'a> {
    repo: &'a Path,
    index_cache: &'a Mutex<analysis_cache::RepoIndexCache>,
    http_client: &'a reqwest::Client,
    search_provider: Option<&'a ResolvedSearchProvider>,
}

/// Split a model batch into execution phases. Consecutive read-only calls form one
/// phase that may run concurrently; each mutating call is its own phase and acts as
/// an ordering barrier. Phases stay in the order the model emitted the calls.
fn tool_execution_phases(tool_calls: &[ToolCall]) -> Vec<Range<usize>> {
    let mut phases = Vec::new();
    let mut i = 0;
    while i < tool_calls.len() {
        if tool_is_mutating(&tool_calls[i].function.name) {
            phases.push(i..i + 1);
            i += 1;
        } else {
            let start = i;
            while i < tool_calls.len() && !tool_is_mutating(&tool_calls[i].function.name) {
                i += 1;
            }
            phases.push(start..i);
        }
    }
    phases
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Execute one phase of a tool-call batch. The transcript effect is identical to
/// executing the calls sequentially in emitted order: results are appended in that
/// order regardless of which concurrent future finished first.
async fn execute_tool_phase(
    session_id: &str,
    calls: &[ToolCall],
    env: &ToolExecEnv<'_>,
    events_tx: &broadcast::Sender<AgentEvent>,
    session_arc: &Arc<Mutex<AgentSession>>,
    turn_usage: &mut TokenUsage,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<bool> {
    if calls.is_empty() {
        return Ok(false);
    }
    if *cancel_rx.borrow() {
        return Ok(true);
    }

    for tc in calls {
        let _ = events_tx.send(AgentEvent::ToolCallStarted {
            session_id: session_id.to_string(),
            id: tc.id.clone(),
            name: tc.function.name.clone(),
            arguments: tc.function.arguments.clone(),
        });
    }

    let mut slots: Vec<Option<(ToolExecResult, u64)>> = calls.iter().map(|_| None).collect();
    let pending: Vec<usize> = (0..calls.len()).collect();

    let phase_future = async {
        let mut results = Vec::with_capacity(pending.len());
        for chunk in pending.chunks(MAX_CONCURRENT_READ_TOOL_CALLS) {
            let mut futures = Vec::with_capacity(chunk.len());
            for &idx in chunk {
                let tc = &calls[idx];
                futures.push(async move {
                    let started = Instant::now();
                    let result = execute_tool_with_context(
                        &ToolContext {
                            repo: env.repo,
                            index_cache: env.index_cache,
                            http_client: Some(env.http_client),
                            search_provider: env.search_provider,
                        },
                        &tc.function.name,
                        &tc.function.arguments,
                    )
                    .await;
                    (idx, result, started.elapsed().as_millis() as u64)
                });
            }
            results.extend(futures_util::future::join_all(futures).await);
        }
        results
    };

    let executed = tokio::select! {
        executed = phase_future => executed,
        _ = wait_for_cancel(cancel_rx) => return Ok(true),
    };
    for (idx, result, tool_ms) in executed {
        slots[idx] = Some((result, tool_ms));
    }

    for (idx, tc) in calls.iter().enumerate() {
        let (result, tool_ms) = slots[idx]
            .take()
            .ok_or_else(|| anyhow::anyhow!("tool result missing for call {}", tc.id))?;

        let tool_cost_usd = result.cost_usd;
        let _ = events_tx.send(AgentEvent::ToolCallCompleted {
            session_id: session_id.to_string(),
            id: tc.id.clone(),
            name: tc.function.name.clone(),
            output: result.output.clone(),
            is_error: result.is_error,
            duration_ms: tool_ms,
        });

        if tool_cost_usd > 0.0 && tool_cost_usd.is_finite() {
            turn_usage.cost_usd += tool_cost_usd;
            let session_usage = {
                let mut sess = session_arc
                    .lock()
                    .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
                sess.usage.cost_usd += tool_cost_usd;
                sess.usage.clone()
            };
            let _ = events_tx.send(AgentEvent::UsageUpdated {
                session_id: session_id.to_string(),
                turn_usage: turn_usage.clone(),
                session_usage,
            });
        }

        if let Ok(mut sess) = session_arc.lock() {
            sess.messages
                .push(ChatMessage::tool_result(&tc.id, result.output));
        }
    }

    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_loop(
    session_id: &str,
    session_arc: Arc<Mutex<AgentSession>>,
    index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>,
    events_tx: broadcast::Sender<AgentEvent>,
    http_client: reqwest::Client,
    store: Option<Arc<Store>>,
    provider_kind: ProviderKind,
    base_url: String,
    api_key: String,
    prompt: String,
    prompt_started: Instant,
    prompt_idx: usize,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<AgentStatus> {
    let (repo, model, reasoning_effort, max_turns, needs_init) = {
        let sess = session_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
        (
            sess.config.repo.clone(),
            sess.config.model.clone(),
            sess.config.reasoning_effort.clone(),
            sess.config.max_turns,
            sess.messages.is_empty(),
        )
    };

    if needs_init {
        let system_msg = format!("{SYSTEM_PROMPT}\n\n{}", format_env_block(&repo));
        if let Ok(mut sess) = session_arc.lock() {
            sess.messages.push(ChatMessage::system(system_msg));
        }
    }

    if let Ok(mut sess) = session_arc.lock() {
        sess.messages.push(ChatMessage::user(prompt));
        if let Some(pt) = sess.timings.get(prompt_idx) {
            let _ = events_tx.send(AgentEvent::TimingsUpdated {
                session_id: session_id.to_string(),
                timings: pt.clone(),
            });
        }
    }

    let has_search_provider = store
        .as_ref()
        .and_then(|s| s.resolve_active_search_provider().ok())
        .flatten()
        .is_some();
    let tools = tool_definitions_with_options(has_search_provider);

    let mut turn_count = 0usize;
    loop {
        if let Some(limit) = max_turns
            && turn_count >= limit
        {
            anyhow::bail!("reached max_turns ({limit}) without completion");
        }
        turn_count += 1;

        if *cancel_rx.borrow() {
            return Ok(AgentStatus::Cancelled);
        }

        let turn_started = Instant::now();
        let turn_started_at_ms = now_epoch_ms();
        let turn_started_elapsed_ms = prompt_started.elapsed().as_millis() as u64;

        let (turn, messages) = {
            let mut sess = session_arc
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            sess.turn += 1;
            (sess.turn, sess.messages.clone())
        };

        let _ = events_tx.send(AgentEvent::TurnStarted {
            session_id: session_id.to_string(),
            turn,
        });

        let llm_request_sent_ms = Some(turn_started.elapsed().as_millis() as u64);
        let completion = stream_chat_completion(
            provider_kind,
            &http_client,
            &base_url,
            &api_key,
            &model,
            &messages,
            &tools,
            reasoning_effort.as_deref(),
            cancel_rx,
            |delta_text| {
                let _ = events_tx.send(AgentEvent::AssistantDelta {
                    session_id: session_id.to_string(),
                    text: delta_text.to_string(),
                });
            },
            |reasoning_text| {
                let _ = events_tx.send(AgentEvent::AssistantReasoningDelta {
                    session_id: session_id.to_string(),
                    text: reasoning_text.to_string(),
                });
            },
        )
        .await?;

        validate_parallel_tool_call_batch(&completion.tool_calls)?;

        let llm_headers_ms = llm_request_sent_ms.map(|s| s + completion.headers_ms);
        let first_delta_ms = completion
            .first_delta_ms
            .map(|d| llm_request_sent_ms.unwrap_or(0) + d);
        let llm_stream_completed_ms = Some(turn_started.elapsed().as_millis() as u64);

        let has_content = completion
            .content
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

        let mut turn_usage = completion.usage.clone();
        let session_usage = {
            let mut sess = session_arc
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            sess.usage.accumulate(&completion.usage);
            let context_tokens = if completion.usage.total_tokens > 0 {
                completion.usage.total_tokens
            } else {
                completion.usage.prompt_tokens + completion.usage.completion_tokens
            };
            if context_tokens > 0 {
                sess.usage.context_tokens = context_tokens;
            }
            if has_content || !completion.tool_calls.is_empty() {
                sess.messages.push(ChatMessage::assistant_with_reasoning(
                    completion.content.clone(),
                    Some(completion.tool_calls.clone()),
                    completion.reasoning.clone(),
                    completion.reasoning_details.clone(),
                ));
            }
            sess.usage.clone()
        };

        let _ = events_tx.send(AgentEvent::UsageUpdated {
            session_id: session_id.to_string(),
            turn_usage: turn_usage.clone(),
            session_usage,
        });

        if completion.tool_calls.is_empty() {
            let turn_timings = TurnTimings {
                turn,
                started_at_ms: turn_started_at_ms,
                started_elapsed_ms: turn_started_elapsed_ms,
                llm_request_sent_ms,
                llm_headers_ms,
                first_delta_ms,
                llm_stream_completed_ms,
                tools_ms: None,
                completed_ms: turn_started.elapsed().as_millis() as u64,
                completed_at_ms: now_epoch_ms(),
            };
            let updated_prompt_timings =
                record_turn_timings(&session_arc, &store, prompt_idx, turn_timings.clone());
            let _ = events_tx.send(AgentEvent::TurnCompleted {
                session_id: session_id.to_string(),
                turn,
                finish_reason: completion.finish_reason.clone(),
                timings: Some(turn_timings),
            });
            if let Some(pt) = updated_prompt_timings {
                let _ = events_tx.send(AgentEvent::TimingsUpdated {
                    session_id: session_id.to_string(),
                    timings: pt,
                });
            }
            if !has_content {
                match completion.finish_reason.as_deref() {
                    Some(reason) => {
                        anyhow::bail!("model returned an empty response (finish_reason: {reason})")
                    }
                    None => anyhow::bail!("model stream ended without content or tool calls"),
                }
            }
            return Ok(AgentStatus::Completed);
        }

        let search_provider = store
            .as_ref()
            .and_then(|s| s.resolve_active_search_provider().ok())
            .flatten();
        let env = ToolExecEnv {
            repo: repo.as_path(),
            index_cache: index_cache.as_ref(),
            http_client: &http_client,
            search_provider: search_provider.as_ref(),
        };
        let tools_started = Instant::now();
        for phase in tool_execution_phases(&completion.tool_calls) {
            if execute_tool_phase(
                session_id,
                &completion.tool_calls[phase],
                &env,
                &events_tx,
                &session_arc,
                &mut turn_usage,
                cancel_rx,
            )
            .await?
            {
                return Ok(AgentStatus::Cancelled);
            }
        }
        let tools_ms_total = tools_started.elapsed().as_millis() as u64;

        let turn_timings = TurnTimings {
            turn,
            started_at_ms: turn_started_at_ms,
            started_elapsed_ms: turn_started_elapsed_ms,
            llm_request_sent_ms,
            llm_headers_ms,
            first_delta_ms,
            llm_stream_completed_ms,
            tools_ms: Some(tools_ms_total),
            completed_ms: turn_started.elapsed().as_millis() as u64,
            completed_at_ms: now_epoch_ms(),
        };
        let updated_prompt_timings =
            record_turn_timings(&session_arc, &store, prompt_idx, turn_timings.clone());
        let _ = events_tx.send(AgentEvent::TurnCompleted {
            session_id: session_id.to_string(),
            turn,
            finish_reason: completion.finish_reason,
            timings: Some(turn_timings),
        });
        if let Some(pt) = updated_prompt_timings {
            let _ = events_tx.send(AgentEvent::TimingsUpdated {
                session_id: session_id.to_string(),
                timings: pt,
            });
        }
    }
}

fn record_turn_timings(
    session_arc: &Arc<Mutex<AgentSession>>,
    store: &Option<Arc<Store>>,
    prompt_idx: usize,
    turn_timings: TurnTimings,
) -> Option<PromptTimings> {
    if let Ok(mut sess) = session_arc.lock()
        && let Some(pt) = sess.timings.get_mut(prompt_idx)
    {
        pt.turns.push(turn_timings);
        let cloned = pt.clone();
        sess.updated_at = now_epoch_ms();
        if let Some(store) = store {
            sess.persist_to(store);
        }
        return Some(cloned);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        AgentRuntime, AgentSession, MAX_IDLE_SESSIONS, MAX_PARALLEL_TOOL_CALLS_PER_TURN,
        ToolExecEnv, execute_tool_phase, prune_idle_session_cache, tool_execution_phases,
        validate_parallel_tool_call_batch,
    };
    use crate::store::Store;
    use crate::types::{
        AgentConfig, AgentStatus, ChatMessage, TokenUsage, ToolCall, ToolCallFunction,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::sync::{broadcast, watch};

    fn tool_call(idx: usize) -> ToolCall {
        ToolCall {
            id: format!("call_{idx}"),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: "read".to_string(),
                arguments: "{}".to_string(),
            },
        }
    }

    fn tool_call_with(id: &str, name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
        }
    }

    #[test]
    fn tool_execution_phases_group_concurrent_reads_and_barrier_mutations() {
        let calls = vec![
            tool_call_with("0", "read", "{}"),
            tool_call_with("1", "grep", "{}"),
            tool_call_with("2", "edit", "{}"),
            tool_call_with("3", "read", "{}"),
            tool_call_with("4", "shell", "{}"),
            tool_call_with("5", "glob", "{}"),
            tool_call_with("6", "repo_outline", "{}"),
            tool_call_with("7", "list", "{}"),
        ];
        assert_eq!(
            tool_execution_phases(&calls),
            vec![0..2, 2..3, 3..4, 4..5, 5..8]
        );
    }

    #[tokio::test]
    async fn tool_phase_preserves_order_and_observes_mutation_barrier() {
        let dir = std::env::temp_dir().join(format!(
            "agent_tool_phase_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "alpha\nbeta\n").unwrap();

        let cache = Mutex::new(analysis_cache::RepoIndexCache::new());
        let http = reqwest::Client::new();
        let env = ToolExecEnv {
            repo: &dir,
            index_cache: &cache,
            http_client: &http,
            search_provider: None,
        };
        let config = AgentConfig {
            repo: dir.clone(),
            model: "test/model".to_string(),
            model_provider_id: None,
            api_key: None,
            base_url: None,
            max_turns: None,
            reasoning_effort: None,
            client_send_at_ms: None,
        };
        let session_arc = Arc::new(Mutex::new(AgentSession::new(config)));
        let (events_tx, _events_rx) = broadcast::channel(64);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut usage = TokenUsage::default();

        let calls = vec![
            tool_call_with("call_0", "read", r#"{"path":"note.txt"}"#),
            tool_call_with("call_1", "read", r#"{"path":"note.txt"}"#),
            tool_call_with(
                "call_2",
                "edit",
                r#"{"path":"note.txt","old_string":"alpha","new_string":"ALPHA"}"#,
            ),
            tool_call_with("call_3", "read", r#"{"path":"note.txt"}"#),
        ];
        assert_eq!(tool_execution_phases(&calls), vec![0..2, 2..3, 3..4]);

        for phase in tool_execution_phases(&calls) {
            let cancelled = execute_tool_phase(
                "test-session",
                &calls[phase],
                &env,
                &events_tx,
                &session_arc,
                &mut usage,
                &mut cancel_rx,
            )
            .await
            .unwrap();
            assert!(!cancelled);
        }

        let guard = session_arc.lock().unwrap();
        let messages = &guard.messages;
        let ids: Vec<&str> = messages
            .iter()
            .map(|m| m.tool_call_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, vec!["call_0", "call_1", "call_2", "call_3"]);

        let first = messages[0].content.as_deref().unwrap();
        assert!(first.contains("alpha"), "got: {first}");

        let duplicate = messages[1].content.as_deref().unwrap();
        assert!(duplicate.contains("alpha"), "got: {duplicate}");

        let edit = messages[2].content.as_deref().unwrap();
        assert!(edit.contains("Edited"), "got: {edit}");

        let after_edit = messages[3].content.as_deref().unwrap();
        assert!(after_edit.contains("ALPHA"), "got: {after_edit}");

        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_tool_call_batch_rejects_more_than_sixteen_calls() {
        let at_limit: Vec<ToolCall> = (0..MAX_PARALLEL_TOOL_CALLS_PER_TURN)
            .map(tool_call)
            .collect();
        assert!(validate_parallel_tool_call_batch(&at_limit).is_ok());

        let mut over_limit = at_limit;
        over_limit.push(tool_call(MAX_PARALLEL_TOOL_CALLS_PER_TURN));
        let err = validate_parallel_tool_call_batch(&over_limit)
            .expect_err("17 parallel tool calls must be rejected")
            .to_string();
        assert!(err.contains("17 parallel tool calls"), "got: {err}");
        assert!(err.contains("limit of 16"), "got: {err}");
    }

    #[tokio::test]
    async fn runtime_supports_concurrent_sessions_and_scoped_stop_delete() {
        use super::AgentRuntime;
        use crate::types::AgentStatus;

        let dir = std::env::temp_dir().join(format!(
            "agent_multi_sess_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::new()));
        let runtime = AgentRuntime::with_store(cache, None);
        let mut rx = runtime.subscribe();

        // Start two concurrent sessions pointing at an unreachable local port so both stay
        // spawned (or fail quickly without touching external services). Using a mock SSE
        // server keeps both truly Running simultaneously.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
                    let _ = stream.write_all(headers.as_bytes()).await;
                    let _ = stream
                        .write_all(
                            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
                        )
                        .await;
                    // Keep stream open until client cancels.
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                });
            }
        });

        let make_cfg = |model: &str| AgentConfig {
            repo: dir.clone(),
            model: model.to_string(),
            model_provider_id: None,
            api_key: Some("test-key".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            max_turns: None,
            reasoning_effort: None,
            client_send_at_ms: None,
        };

        let s1 = runtime
            .start_prompt(None, make_cfg("model-a"), "first task".to_string())
            .unwrap();
        let s2 = runtime
            .start_prompt(None, make_cfg("model-b"), "second task".to_string())
            .unwrap();
        assert_ne!(s1.session_id, s2.session_id);
        assert_eq!(runtime.snapshots().len(), 2);
        assert_eq!(runtime.running_session_ids().len(), 2);

        // Sending a second prompt to an already-running session is rejected,
        // while the other session remains unaffected.
        let dup_err = runtime
            .start_prompt(
                Some(s1.session_id.clone()),
                make_cfg("model-a"),
                "overlap".to_string(),
            )
            .expect_err("running session must reject concurrent prompt");
        assert!(dup_err.to_string().contains("already running"));

        // Loading a live running session returns its snapshot without error.
        let loaded_s1 = runtime.load_session(&s1.session_id).unwrap();
        assert_eq!(loaded_s1.status, AgentStatus::Running);

        // Wait for events from both sessions, confirming every event carries session_id.
        let mut saw_s1_delta = false;
        let mut saw_s2_delta = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && !(saw_s1_delta && saw_s2_delta) {
            if let Ok(Ok(ev)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            {
                if ev.session_id() == s1.session_id
                    && matches!(ev, crate::types::AgentEvent::AssistantDelta { .. })
                {
                    saw_s1_delta = true;
                }
                if ev.session_id() == s2.session_id
                    && matches!(ev, crate::types::AgentEvent::AssistantDelta { .. })
                {
                    saw_s2_delta = true;
                }
            }
        }
        assert!(saw_s1_delta, "expected AssistantDelta for session 1");
        assert!(saw_s2_delta, "expected AssistantDelta for session 2");

        // Deleting/stopping session 1 must NOT stop session 2.
        let _ = runtime.delete_session(&s1.session_id).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(runtime.snapshot(Some(&s1.session_id)).is_none());
        let s2_snap = runtime.snapshot(Some(&s2.session_id)).unwrap();
        assert_eq!(s2_snap.status, AgentStatus::Running);

        // Stopping session 2 cancels only session 2.
        assert!(runtime.stop(&s2.session_id));
        let stop_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while tokio::time::Instant::now() < stop_deadline {
            if runtime.snapshot(Some(&s2.session_id)).map(|s| s.status)
                == Some(AgentStatus::Cancelled)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(
            runtime.snapshot(Some(&s2.session_id)).unwrap().status,
            AgentStatus::Cancelled
        );

        server_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cached_session(
        id: &str,
        status: AgentStatus,
        updated_at: i64,
    ) -> Arc<Mutex<AgentSession>> {
        let config = AgentConfig {
            repo: std::env::temp_dir(),
            model: "test/model".to_string(),
            model_provider_id: None,
            api_key: None,
            base_url: None,
            max_turns: None,
            reasoning_effort: None,
            client_send_at_ms: None,
        };
        let mut sess = AgentSession::with_session_id(id.to_string(), config);
        sess.status = status;
        sess.updated_at = updated_at;
        Arc::new(Mutex::new(sess))
    }

    #[test]
    fn idle_session_cache_evicts_oldest_idle_and_keeps_running() {
        let sessions = Arc::new(Mutex::new(HashMap::new()));
        for i in 1..=(MAX_IDLE_SESSIONS + 2) as i64 {
            let id = format!("s{i}");
            sessions
                .lock()
                .unwrap()
                .insert(id.clone(), cached_session(&id, AgentStatus::Idle, i));
        }
        sessions.lock().unwrap().insert(
            "running".to_string(),
            cached_session("running", AgentStatus::Running, 0),
        );

        prune_idle_session_cache(&sessions, false, None);
        assert_eq!(sessions.lock().unwrap().len(), MAX_IDLE_SESSIONS + 3);

        prune_idle_session_cache(&sessions, true, None);
        let map = sessions.lock().unwrap();
        assert_eq!(map.len(), MAX_IDLE_SESSIONS + 1);
        assert!(map.contains_key("running"));
        assert!(!map.contains_key("s1"));
        assert!(!map.contains_key("s2"));
        assert!(map.contains_key(&format!("s{}", MAX_IDLE_SESSIONS + 2)));
    }

    #[test]
    fn idle_session_cache_keeps_requested_session_and_reloads_evicted_sessions() {
        let sessions = Arc::new(Mutex::new(HashMap::new()));
        for i in 1..=(MAX_IDLE_SESSIONS + 1) as i64 {
            let id = format!("s{i}");
            sessions
                .lock()
                .unwrap()
                .insert(id.clone(), cached_session(&id, AgentStatus::Idle, i));
        }
        prune_idle_session_cache(&sessions, true, Some("s1"));
        {
            let map = sessions.lock().unwrap();
            assert_eq!(map.len(), MAX_IDLE_SESSIONS);
            assert!(map.contains_key("s1"));
            assert!(!map.contains_key("s2"));
        }

        let dir = std::env::temp_dir().join(format!(
            "agent_session_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(Store::open(&dir.join("store.sqlite")).unwrap());
        let runtime = AgentRuntime::with_store(
            Arc::new(Mutex::new(analysis_cache::RepoIndexCache::new())),
            Some(store.clone()),
        );
        let total = MAX_IDLE_SESSIONS + 2;
        for i in 1..=total {
            let mut sess = AgentSession::with_session_id(
                format!("persisted-{i}"),
                AgentConfig {
                    repo: dir.clone(),
                    model: "test/model".to_string(),
                    model_provider_id: None,
                    api_key: None,
                    base_url: None,
                    max_turns: None,
                    reasoning_effort: None,
                    client_send_at_ms: None,
                },
            );
            sess.messages.push(ChatMessage::user(format!("prompt {i}")));
            sess.updated_at = i as i64;
            sess.persist_to(&store);
        }
        for i in 1..=total {
            runtime.load_session(&format!("persisted-{i}")).unwrap();
        }
        assert_eq!(runtime.sessions.lock().unwrap().len(), MAX_IDLE_SESSIONS);
        assert!(runtime.snapshot(Some("persisted-1")).is_none());
        let reloaded = runtime.load_session("persisted-1").unwrap();
        assert_eq!(reloaded.session_id, "persisted-1");
        assert_eq!(reloaded.messages.len(), 1);
        assert_eq!(reloaded.messages[0].content.as_deref(), Some("prompt 1"));

        drop(runtime);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
