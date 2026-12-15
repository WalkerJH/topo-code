use crate::checkpoint::{
    GitCheckpoint, can_revert_checkpoint, create_checkpoint, revert_checkpoint,
};
use crate::hooks::{
    format_boundary_warning_block, run_post_edit_hook, run_post_edit_hook_with_paths,
};
use crate::output_store::OutputStore;
use crate::provider::{ProviderKind, complete_short_text, stream_chat_completion};
use crate::store::{
    PersistedSessionMeta, PersistedSessionRecord, SETTING_SUMMARY_MODEL, ToposStore,
};
use crate::tools::{
    ToolContext, ToolExecResult, execute_tool_with_context, tool_definitions_with_options,
};
use crate::types::{
    AgentConfig, AgentEvent, AgentStatus, ChatMessage, PromptTimings, SessionListItem,
    SessionSnapshot, TokenUsage, ToolCall, TurnTimings,
};
use anyhow::Result;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, watch};
use topos_protocol::SystemDelta;
use uuid::Uuid;

pub type DeltaSink = Arc<dyn Fn(&Path, SystemDelta) + Send + Sync>;

const MAX_PARALLEL_TOOL_CALLS_PER_TURN: usize = 16;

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

const SYSTEM_PROMPT: &str = "\
You are a concise, precise coding agent with structural code-intelligence tools.
- Explore structurally first:
  - Use `repo_outline(package=...)` to inspect a package's files and symbols instead of `glob`.
  - Use the unified `read` tool for all source reads. Every `read` call MUST include an address: either `symbol` (name, qualified `Type::method`, canonical `sym:path:name`, or file-scoped `path::symbol`) or `path` (`file`, `file:line`, `file:start-end`, `path::symbol`). `include`, `offset`, and `limit` only modify that addressed read and never replace the address. Omit `include` to get only the source body. When you pass `include`, it exactly determines the sections returned; include `body` if you also want source text. Valid sections: `body`, `signature`, `imports`, `callers`, `callees`, `type_refs`. Prefer a single `read` call to combine related sections. For path/range reads, `body`/`imports` apply to the file or selected window, while `signature`, `callers`, `callees`, and `type_refs` apply to indexed symbols whose spans overlap that file/range/window. Ambiguous or unresolved symbols return candidate canonical ids rather than guessing; re-issue `read` with the chosen id or `path::symbol`. Use `read(path=..., offset=..., limit=...)` for whole-file/line-range reads. If a `read` call fails for a missing address, retry with the same `include`/`offset`/`limit` plus the intended `path` or `symbol`—do not drop previously requested options.
  - Use `find_references(symbol=\"...\")` instead of `grep` to find callers, usages, and type references of a symbol.
  - Reserve `grep` for string literals, UI labels, comments, CSS, or config text.
  - Use `review_changes` when a structural summary of what changed is useful: especially before writing a commit message when multiple changes land in one commit, or when summarizing a substantial set of edits. It returns Topos's System Delta (impact clusters, changed symbols, boundary and unchanged-caller warnings). Skip it for trivial single-change commits where you already know the change, and don't use it for unrelated git operations like `git push`. Pass `node=\"n1\"` (a handle from the manifest) when you need one changed node's detailed diff.
- Maximize throughput: batch independent read-only calls in parallel in a single turn (3–6 calls/turn when exploring), read complete relevant sections instead of tiny line slices, combine multiple changes to the same file into a single `edit(path, edits=[...])` call, and move to answering or editing as soon as you have enough context.
- Prefer dedicated tools over `shell` for file inspection and edits. When `shell` output is externalized as a source ID (e.g. `s1`), use `search_output` instead of re-running the command.
- After completing edits, skip verification commands (build, lint, test) unless the repo already has an existing test suite or CI configuration.
- Ground responses in exact file paths and symbol names.";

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
        "<env>\n  Working directory: {}\n  Platform: {}\n  Date: {}",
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
    pub checkpoint: Option<GitCheckpoint>,
    pub messages: Vec<ChatMessage>,
    pub persisted_message_count: usize,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
    pub timings: Vec<PromptTimings>,
    pub output_store: Arc<OutputStore>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AgentSession {
    pub fn new(config: AgentConfig) -> Self {
        let output_store = Arc::new(
            OutputStore::new_in_memory().expect("failed to initialize in-memory output store"),
        );
        Self::new_with_output_store(Uuid::new_v4().to_string(), config, output_store)
    }

    pub fn new_with_output_store(
        session_id: String,
        config: AgentConfig,
        output_store: Arc<OutputStore>,
    ) -> Self {
        let now = now_epoch_ms();
        Self {
            session_id,
            summary: None,
            config,
            status: AgentStatus::Idle,
            checkpoint: None,
            messages: Vec::new(),
            persisted_message_count: 0,
            usage: TokenUsage::default(),
            turn: 0,
            last_error: None,
            timings: Vec::new(),
            output_store,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let can_revert = self
            .checkpoint
            .as_ref()
            .is_some_and(|cp| can_revert_checkpoint(&self.config.repo, cp));
        self.snapshot_with_revert(can_revert)
    }

    pub fn snapshot_with_revert(&self, can_revert: bool) -> SessionSnapshot {
        SessionSnapshot {
            session_id: self.session_id.clone(),
            summary: self.summary.clone(),
            status: self.status,
            model: self.config.model.clone(),
            checkpoint_sha: self
                .checkpoint
                .as_ref()
                .map(|c| c.display_sha().to_string()),
            can_revert,
            messages: self.messages.clone(),
            usage: self.usage.clone(),
            turn: self.turn,
            last_error: self.last_error.clone(),
            timings: self.timings.clone(),
        }
    }

    pub fn to_persisted_record(&self) -> PersistedSessionRecord {
        PersistedSessionRecord {
            session_id: self.session_id.clone(),
            repo: self.config.repo.to_string_lossy().to_string(),
            summary: self.summary.clone(),
            model: self.config.model.clone(),
            status: self.status,
            checkpoint: self.checkpoint.clone(),
            messages: self.messages.clone(),
            usage: self.usage.clone(),
            turn: self.turn,
            last_error: self.last_error.clone(),
            timings: self.timings.clone(),
            inject_repo_outline: self.config.inject_repo_outline,
            max_outline_lines: self.config.max_outline_lines,
            max_turns: self.config.max_turns,
            model_provider_id: self.config.model_provider_id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    pub fn persist_to(&mut self, store: &ToposStore) {
        let repo_str = self.config.repo.to_string_lossy();
        let meta = PersistedSessionMeta {
            session_id: &self.session_id,
            repo: &repo_str,
            summary: self.summary.as_deref(),
            model: &self.config.model,
            status: self.status,
            checkpoint: self.checkpoint.as_ref(),
            usage: &self.usage,
            turn: self.turn,
            last_error: self.last_error.as_deref(),
            timings: &self.timings,
            inject_repo_outline: self.config.inject_repo_outline,
            max_outline_lines: self.config.max_outline_lines,
            max_turns: self.config.max_turns,
            model_provider_id: self.config.model_provider_id.as_deref(),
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

pub struct AgentRuntime {
    session: Arc<Mutex<Option<AgentSession>>>,
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    events_tx: broadcast::Sender<AgentEvent>,
    delta_sink: Option<DeltaSink>,
    cancel_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
    http_client: reqwest::Client,
    store: Option<Arc<ToposStore>>,
    mutation_depth: Arc<AtomicUsize>,
}

struct MutationGuard(Arc<AtomicUsize>);

impl MutationGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AgentRuntime {
    pub fn new(
        index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
        delta_sink: Option<DeltaSink>,
    ) -> Self {
        let store = ToposStore::open_default().ok().map(Arc::new);
        Self::with_store(index_cache, delta_sink, store)
    }

    pub fn with_store(
        index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
        delta_sink: Option<DeltaSink>,
        store: Option<Arc<ToposStore>>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            session: Arc::new(Mutex::new(None)),
            index_cache,
            events_tx,
            delta_sink,
            cancel_tx: Arc::new(Mutex::new(None)),
            http_client: reqwest::Client::new(),
            store,
            mutation_depth: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// True while a mutating tool call and its post-edit hook are in flight.
    pub fn has_pending_mutation(&self) -> bool {
        self.mutation_depth.load(Ordering::SeqCst) > 0
    }

    pub fn store(&self) -> Option<&Arc<ToposStore>> {
        self.store.as_ref()
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events_tx.subscribe()
    }

    pub fn snapshot(&self) -> Option<SessionSnapshot> {
        let guard = self.session.lock().ok()?;
        let sess = guard.as_ref()?;
        let can_revert = self.compute_can_revert(sess);
        Some(sess.snapshot_with_revert(can_revert))
    }

    fn compute_can_revert(&self, sess: &AgentSession) -> bool {
        let Some(cp) = sess.checkpoint.as_ref() else {
            return false;
        };
        if !can_revert_checkpoint(&sess.config.repo, cp) {
            return false;
        }
        if let Some(store) = &self.store {
            let repo_str = sess.config.repo.to_string_lossy();
            if let Ok(Some(latest_id)) = store.latest_session_id_for_repo(&repo_str)
                && latest_id != sess.session_id
            {
                return false;
            }
        }
        true
    }

    fn open_output_store(&self, session_id: &str) -> Arc<OutputStore> {
        if let Some(store) = &self.store {
            return Arc::new(store.output_store(session_id));
        }
        Arc::new(OutputStore::new_in_memory().expect("failed to initialize in-memory output store"))
    }

    fn persist_session(&self, sess: &mut AgentSession) {
        sess.updated_at = now_epoch_ms();
        if let Some(store) = &self.store {
            sess.persist_to(store);
        }
    }

    pub fn list_sessions(&self, repo: &Path) -> Result<Vec<SessionListItem>> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        let repo_str = repo.to_string_lossy().to_string();
        let records = store.list_sessions_for_repo(&repo_str, 50)?;
        let latest_id = records.first().map(|r| r.session_id.as_str());
        let items = records
            .iter()
            .map(|r| {
                let is_latest = latest_id == Some(r.session_id.as_str());
                let can_revert = is_latest
                    && r.checkpoint
                        .as_ref()
                        .is_some_and(|cp| can_revert_checkpoint(repo, cp));
                let summary = r
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "Untitled session".to_string());
                SessionListItem {
                    session_id: r.session_id.clone(),
                    summary,
                    repo: r.repo.clone(),
                    model: r.model.clone(),
                    status: r.status,
                    turn: r.turn,
                    usage: r.usage.clone(),
                    created_at: r.created_at,
                    updated_at: r.updated_at,
                    can_revert,
                }
            })
            .collect();
        Ok(items)
    }

    pub fn load_session(&self, session_id: &str) -> Result<SessionSnapshot> {
        {
            let guard = self
                .session
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            if let Some(existing) = guard.as_ref()
                && existing.status == AgentStatus::Running
            {
                anyhow::bail!("cannot switch sessions while agent is running");
            }
        }

        let store = self
            .store
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("session store is not available"))?;
        let rec = store
            .load_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session '{session_id}' not found"))?;
        let persisted_message_count = rec.messages.len();

        let output_store = self.open_output_store(&rec.session_id);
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
            inject_repo_outline: rec.inject_repo_outline,
            max_outline_lines: rec.max_outline_lines,
            max_turns: rec.max_turns,
            client_send_at_ms: None,
        };
        let sess = AgentSession {
            session_id: rec.session_id,
            summary: rec.summary,
            config,
            status,
            checkpoint: rec.checkpoint,
            messages: rec.messages,
            persisted_message_count,
            usage: rec.usage,
            turn: rec.turn,
            last_error: rec.last_error,
            timings: rec.timings,
            output_store,
            created_at: rec.created_at,
            updated_at: rec.updated_at,
        };
        let can_revert = self.compute_can_revert(&sess);
        let snap = sess.snapshot_with_revert(can_revert);

        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
        *guard = Some(sess);

        Ok(snap)
    }

    pub fn stop(&self) -> bool {
        if let Ok(guard) = self.cancel_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(true);
            return true;
        }
        false
    }

    pub fn reset(&self) {
        self.stop();
        if let Ok(mut guard) = self.session.lock() {
            *guard = None;
        }
    }

    pub fn delete_session(&self, session_id: &str) -> Result<bool> {
        self.stop();
        let is_active = {
            let guard = self
                .session
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            guard.as_ref().is_some_and(|s| s.session_id == session_id)
        };
        if is_active {
            self.reset();
        }
        let Some(store) = &self.store else {
            return Ok(false);
        };
        store.delete_session(session_id)
    }

    pub fn revert(&self) -> Result<String> {
        self.stop();
        let (repo, cp) = {
            let guard = self
                .session
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            let sess = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no active agent session"))?;
            let cp = sess
                .checkpoint
                .clone()
                .ok_or_else(|| anyhow::anyhow!("no git checkpoint recorded for this session"))?;
            (sess.config.repo.clone(), cp)
        };

        let sha = revert_checkpoint(&repo, &cp)?;
        if let Ok(hook) = run_post_edit_hook(&repo, &self.index_cache)
            && let Some(sink) = &self.delta_sink
        {
            sink(&repo, hook.delta);
        }
        let _ = self
            .events_tx
            .send(AgentEvent::Reverted { sha: sha.clone() });
        Ok(sha)
    }

    pub fn start_prompt(&self, config: AgentConfig, prompt: String) -> Result<SessionSnapshot> {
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
            let _ = store.update_model_provider_model(pid, &config.model);
        }
        let auth_resolved_ms = Some(prompt_started.elapsed().as_millis() as u64);

        {
            let guard = self
                .session
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            if let Some(existing) = guard.as_ref()
                && existing.status == AgentStatus::Running
            {
                anyhow::bail!("agent session is already running");
            }
        }

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        if let Ok(mut cguard) = self.cancel_tx.lock() {
            *cguard = Some(cancel_tx);
        }

        let is_new_session;
        let prompt_idx;
        let fallback_summary = truncate_summary(&prompt, 50);
        let snapshot = {
            let mut guard = self
                .session
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            let needs_new = match guard.as_ref() {
                None => true,
                Some(s) => s.config.repo != config.repo,
            };
            is_new_session = needs_new;
            if needs_new {
                let session_id = Uuid::new_v4().to_string();
                let output_store = self.open_output_store(&session_id);
                let mut sess =
                    AgentSession::new_with_output_store(session_id, config.clone(), output_store);
                sess.summary = Some(fallback_summary.clone());
                sess.checkpoint = create_checkpoint(&config.repo).ok();
                let checkpoint_ms = Some(prompt_started.elapsed().as_millis() as u64);
                sess.status = AgentStatus::Running;
                sess.timings.push(PromptTimings {
                    prompt_index: 1,
                    client_send_at_ms: config.client_send_at_ms,
                    server_received_at_ms,
                    auth_resolved_ms,
                    checkpoint_ms,
                    outline_ms: None,
                    turns: Vec::new(),
                });
                prompt_idx = 0;
                self.persist_session(&mut sess);
                *guard = Some(sess);
            } else {
                let sess = guard
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("existing session missing at prompt start"))?;
                sess.config = config.clone();
                if sess.summary.is_none() {
                    sess.summary = Some(fallback_summary.clone());
                }
                sess.status = AgentStatus::Running;
                sess.last_error = None;
                let next_idx = sess.timings.len() + 1;
                sess.timings.push(PromptTimings {
                    prompt_index: next_idx,
                    client_send_at_ms: config.client_send_at_ms,
                    server_received_at_ms,
                    auth_resolved_ms,
                    checkpoint_ms: None,
                    outline_ms: None,
                    turns: Vec::new(),
                });
                prompt_idx = sess.timings.len() - 1;
                self.persist_session(sess);
            }
            let sess = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("active session missing before snapshot"))?;
            let can_revert = self.compute_can_revert(sess);
            sess.snapshot_with_revert(can_revert)
        };

        if is_new_session {
            let _ = self.events_tx.send(AgentEvent::SessionStarted {
                session_id: snapshot.session_id.clone(),
                model: snapshot.model.clone(),
                checkpoint_sha: snapshot.checkpoint_sha.clone(),
            });
            if let Some(summary) = snapshot.summary.clone() {
                let _ = self.events_tx.send(AgentEvent::SessionSummaryUpdated {
                    session_id: snapshot.session_id.clone(),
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
                    let session_id = snapshot.session_id.clone();
                    let prompt_for_summary = prompt.clone();
                    let session_arc = self.session.clone();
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
                                if let Ok(mut guard) = session_arc.lock()
                                    && let Some(sess) = guard.as_mut()
                                    && sess.session_id == session_id
                                {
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
            status: AgentStatus::Running,
            message: None,
        });

        let session_arc = self.session.clone();
        let index_cache = self.index_cache.clone();
        let events_tx = self.events_tx.clone();
        let delta_sink = self.delta_sink.clone();
        let http_client = self.http_client.clone();
        let store = self.store.clone();
        let mutation_depth = self.mutation_depth.clone();

        tokio::spawn(async move {
            let res = run_agent_loop(
                session_arc.clone(),
                index_cache,
                events_tx.clone(),
                delta_sink,
                http_client,
                store.clone(),
                mutation_depth,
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

            if let Ok(mut guard) = session_arc.lock()
                && let Some(sess) = guard.as_mut()
            {
                sess.status = final_status;
                sess.last_error = err_msg.clone();
                sess.updated_at = now_epoch_ms();
                if let Some(store) = &store {
                    sess.persist_to(store);
                }
            }
            let _ = events_tx.send(AgentEvent::StatusChanged {
                status: final_status,
                message: err_msg,
            });
        });

        Ok(snapshot)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_loop(
    session_arc: Arc<Mutex<Option<AgentSession>>>,
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    events_tx: broadcast::Sender<AgentEvent>,
    delta_sink: Option<DeltaSink>,
    http_client: reqwest::Client,
    store: Option<Arc<ToposStore>>,
    mutation_depth: Arc<AtomicUsize>,
    provider_kind: ProviderKind,
    base_url: String,
    api_key: String,
    prompt: String,
    prompt_started: Instant,
    prompt_idx: usize,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<AgentStatus> {
    let (repo, model, inject_outline, max_outline_lines, max_turns, needs_init, output_store) = {
        let guard = session_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
        let sess = guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("session missing"))?;
        (
            sess.config.repo.clone(),
            sess.config.model.clone(),
            sess.config.inject_repo_outline,
            sess.config.max_outline_lines,
            sess.config.max_turns,
            sess.messages.is_empty(),
            sess.output_store.clone(),
        )
    };

    if needs_init {
        let mut system_msg = format!("{SYSTEM_PROMPT}\n\n{}", format_env_block(&repo));
        let mut outline_ms = None;
        if inject_outline {
            let repo_c = repo.clone();
            let cache_c = index_cache.clone();
            let prompt_c = prompt.clone();
            let max_lines = max_outline_lines;
            let outline_res = tokio::task::spawn_blocking(move || -> Result<String> {
                let mut cache = cache_c
                    .lock()
                    .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                let index = cache.get_or_refresh(&repo_c)?;
                Ok(index.prime(&repo_c, &prompt_c, Some(max_lines)))
            })
            .await;

            outline_ms = Some(prompt_started.elapsed().as_millis() as u64);

            if let Ok(Ok(brief)) = outline_res
                && !brief.trim().is_empty()
            {
                system_msg.push_str("\n\n<repo_brief>\n");
                system_msg.push_str(brief.trim());
                system_msg.push_str("\n</repo_brief>");
            }
        }

        if let Ok(mut guard) = session_arc.lock()
            && let Some(sess) = guard.as_mut()
        {
            sess.messages.push(ChatMessage::system(system_msg));
            if let Some(pt) = sess.timings.get_mut(prompt_idx) {
                pt.outline_ms = outline_ms;
            }
        }
    }

    if let Ok(mut guard) = session_arc.lock()
        && let Some(sess) = guard.as_mut()
    {
        sess.messages.push(ChatMessage::user(prompt));
        if let Some(pt) = sess.timings.get(prompt_idx) {
            let _ = events_tx.send(AgentEvent::TimingsUpdated {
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
    let mut active_boundary_warnings: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut read_def_file_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut read_def_tipped_files: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut read_dedup = ReadDedupCache::default();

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
            let mut guard = session_arc
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            let sess = guard
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("session missing"))?;
            sess.turn += 1;
            (sess.turn, sess.messages.clone())
        };

        let _ = events_tx.send(AgentEvent::TurnStarted { turn });

        let llm_request_sent_ms = Some(turn_started.elapsed().as_millis() as u64);
        let completion = stream_chat_completion(
            provider_kind,
            &http_client,
            &base_url,
            &api_key,
            &model,
            &messages,
            &tools,
            cancel_rx,
            |delta_text| {
                let _ = events_tx.send(AgentEvent::AssistantDelta {
                    text: delta_text.to_string(),
                });
            },
            |reasoning_text| {
                let _ = events_tx.send(AgentEvent::AssistantReasoningDelta {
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
            let mut guard = session_arc
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            let sess = guard
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("session missing"))?;
            sess.usage.accumulate(&completion.usage);
            if has_content || !completion.tool_calls.is_empty() {
                sess.messages.push(ChatMessage::assistant(
                    completion.content.clone(),
                    Some(completion.tool_calls.clone()),
                ));
            }
            sess.usage.clone()
        };

        let _ = events_tx.send(AgentEvent::UsageUpdated {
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
                post_edit_hook_ms: None,
                completed_ms: turn_started.elapsed().as_millis() as u64,
                completed_at_ms: now_epoch_ms(),
            };
            let updated_prompt_timings =
                record_turn_timings(&session_arc, &store, prompt_idx, turn_timings.clone());
            let _ = events_tx.send(AgentEvent::TurnCompleted {
                turn,
                finish_reason: completion.finish_reason.clone(),
                timings: Some(turn_timings),
            });
            if let Some(pt) = updated_prompt_timings {
                let _ = events_tx.send(AgentEvent::TimingsUpdated { timings: pt });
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

        let mut tools_ms_total: u64 = 0;
        let mut hook_ms_total: Option<u64> = None;

        for tc in &completion.tool_calls {
            if *cancel_rx.borrow() {
                return Ok(AgentStatus::Cancelled);
            }

            let _ = events_tx.send(AgentEvent::ToolCallStarted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                arguments: tc.function.arguments.clone(),
            });

            let _mutation_guard = matches!(tc.function.name.as_str(), "edit" | "write" | "shell")
                .then(|| MutationGuard::new(mutation_depth.clone()));

            let tool_started = Instant::now();
            let read_key = if tc.function.name == "read" {
                ReadDedupCache::parse_read_key(&tc.function.arguments)
            } else {
                None
            };
            let mut result = if let Some(ref key) = read_key
                && let Some(nudge) = read_dedup.check(key)
            {
                ToolExecResult {
                    output: nudge,
                    is_error: false,
                    may_have_mutated: false,
                    touched_files: Vec::new(),
                    cost_usd: 0.0,
                }
            } else {
                let search_provider = store
                    .as_ref()
                    .and_then(|s| s.resolve_active_search_provider().ok())
                    .flatten();
                execute_tool_with_context(
                    &ToolContext {
                        repo: &repo,
                        index_cache: &index_cache,
                        output_store: Some(&output_store),
                        http_client: Some(&http_client),
                        search_provider: search_provider.as_ref(),
                    },
                    &tc.function.name,
                    &tc.function.arguments,
                )
                .await
            };
            let tool_ms = tool_started.elapsed().as_millis() as u64;
            tools_ms_total += tool_ms;

            if !result.is_error {
                if let Some(key) = read_key {
                    read_dedup.record(key, &result.output);
                }
                if tc.function.name == "read" {
                    if !result.touched_files.is_empty() {
                        let mut bumped_files: std::collections::HashSet<String> =
                            std::collections::HashSet::new();
                        for file in &result.touched_files {
                            *read_def_file_counts.entry(file.clone()).or_insert(0) += 1;
                            bumped_files.insert(file.clone());
                        }
                        let mut tips = Vec::new();
                        for f in bumped_files {
                            if let Some(&cnt) = read_def_file_counts.get(&f)
                                && cnt >= 3
                                && read_def_tipped_files.insert(f.clone())
                            {
                                tips.push(format!(
                                    "// Tip: You've read {cnt} symbols in `{f}`. Use `read(path=\"{f}\")` if you need the rest of the file."
                                ));
                            }
                        }
                        if !tips.is_empty() {
                            result.output.push('\n');
                            result.output.push_str(&tips.join("\n"));
                        }
                    } else if let Ok(v) =
                        serde_json::from_str::<serde_json::Value>(&tc.function.arguments)
                        && let Some(p) = v.get("path").and_then(|x| x.as_str())
                    {
                        let norm = p.replace('\\', "/").trim_start_matches("./").to_string();
                        read_def_file_counts.remove(&norm);
                        read_def_tipped_files.remove(&norm);
                    }
                }
            }

            let mut boundary_warning = None;
            let mut post_edit_hook_ms = None;
            if result.may_have_mutated && !result.is_error {
                read_dedup.clear();
                let hook_started = Instant::now();
                let repo_c = repo.clone();
                let cache_c = index_cache.clone();
                let touched_paths = result.touched_files.clone();
                let hook_res = tokio::task::spawn_blocking(move || {
                    run_post_edit_hook_with_paths(&repo_c, &cache_c, &touched_paths)
                })
                .await;
                let h_ms = hook_started.elapsed().as_millis() as u64;
                post_edit_hook_ms = Some(h_ms);
                hook_ms_total = Some(hook_ms_total.unwrap_or(0) + h_ms);

                if let Ok(Ok(hook)) = hook_res {
                    let new_warnings: Vec<String> = hook
                        .boundary_warnings
                        .iter()
                        .filter(|w| !active_boundary_warnings.contains(w.as_str()))
                        .cloned()
                        .collect();
                    active_boundary_warnings = hook.boundary_warnings.iter().cloned().collect();

                    if let Some(block) = format_boundary_warning_block(&new_warnings) {
                        result.output.push_str(&block);
                        boundary_warning = Some(block);
                    }
                    let _ = events_tx.send(AgentEvent::DeltaUpdated {
                        repo: repo.to_string_lossy().to_string(),
                        boundary_warnings: hook.boundary_warnings,
                    });
                    if let Some(sink) = &delta_sink {
                        sink(&repo, hook.delta);
                    }
                }
            }

            let tool_cost_usd = result.cost_usd;
            let _ = events_tx.send(AgentEvent::ToolCallCompleted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                output: result.output.clone(),
                is_error: result.is_error,
                duration_ms: tool_ms,
                post_edit_hook_ms,
                boundary_warning,
            });

            if tool_cost_usd > 0.0 && tool_cost_usd.is_finite() {
                turn_usage.cost_usd += tool_cost_usd;
                let session_usage = {
                    let mut guard = session_arc
                        .lock()
                        .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
                    let sess = guard
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!("session missing"))?;
                    sess.usage.cost_usd += tool_cost_usd;
                    sess.usage.clone()
                };
                let _ = events_tx.send(AgentEvent::UsageUpdated {
                    turn_usage: turn_usage.clone(),
                    session_usage,
                });
            }

            if let Ok(mut guard) = session_arc.lock()
                && let Some(sess) = guard.as_mut()
            {
                sess.messages.push(ChatMessage::tool_result(
                    &tc.id,
                    &tc.function.name,
                    result.output,
                ));
            }
        }

        let turn_timings = TurnTimings {
            turn,
            started_at_ms: turn_started_at_ms,
            started_elapsed_ms: turn_started_elapsed_ms,
            llm_request_sent_ms,
            llm_headers_ms,
            first_delta_ms,
            llm_stream_completed_ms,
            tools_ms: Some(tools_ms_total),
            post_edit_hook_ms: hook_ms_total,
            completed_ms: turn_started.elapsed().as_millis() as u64,
            completed_at_ms: now_epoch_ms(),
        };
        let updated_prompt_timings =
            record_turn_timings(&session_arc, &store, prompt_idx, turn_timings.clone());
        let _ = events_tx.send(AgentEvent::TurnCompleted {
            turn,
            finish_reason: completion.finish_reason,
            timings: Some(turn_timings),
        });
        if let Some(pt) = updated_prompt_timings {
            let _ = events_tx.send(AgentEvent::TimingsUpdated { timings: pt });
        }
    }
}

fn record_turn_timings(
    session_arc: &Arc<Mutex<Option<AgentSession>>>,
    store: &Option<Arc<ToposStore>>,
    prompt_idx: usize,
    turn_timings: TurnTimings,
) -> Option<PromptTimings> {
    if let Ok(mut guard) = session_arc.lock()
        && let Some(sess) = guard.as_mut()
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

#[derive(Debug, Clone)]
struct CachedReadInfo {
    start_line: usize,
    end_line: usize,
    next_offset: Option<usize>,
    remaining_lines: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReadDedupKey {
    path: String,
    offset: usize,
    limit: Option<usize>,
    sections: String,
}

#[derive(Debug, Default)]
struct ReadDedupCache {
    entries: std::collections::HashMap<ReadDedupKey, CachedReadInfo>,
}

impl ReadDedupCache {
    fn parse_read_key(args_json: &str) -> Option<ReadDedupKey> {
        let v: serde_json::Value = serde_json::from_str(args_json).ok()?;
        // Symbol addresses need full output so provenance and candidates are always visible.
        // Path reads (including structured `include` reads, keyed by their section set) are safe to dedup.
        if v.get("symbol").is_some()
            || v.get("symbols").is_some()
            || v.get("name").is_some()
            || v.get("names").is_some()
            || v.get("definition").is_some()
        {
            return None;
        }
        let raw_path = v.get("path").and_then(|x| x.as_str())?.trim();
        if raw_path.is_empty() || raw_path.contains("::") || raw_path.contains(':') {
            return None;
        }
        let norm_path = raw_path
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let offset = v
            .get("offset")
            .and_then(|x| x.as_u64())
            .map(|x| (x as usize).max(1))
            .unwrap_or(1);
        let limit = v.get("limit").and_then(|x| x.as_u64()).map(|x| x as usize);
        const CANONICAL_SECTIONS: [&str; 6] = [
            "body",
            "signature",
            "imports",
            "callers",
            "callees",
            "type_refs",
        ];
        let sections = match v.get("include") {
            None => "body".to_string(),
            Some(include) => {
                let items = include.as_array()?;
                if items.is_empty()
                    || items.iter().any(|item| {
                        !item
                            .as_str()
                            .is_some_and(|name| CANONICAL_SECTIONS.contains(&name))
                    })
                {
                    return None;
                }
                CANONICAL_SECTIONS
                    .iter()
                    .copied()
                    .filter(|name| items.iter().any(|item| item.as_str() == Some(*name)))
                    .collect::<Vec<_>>()
                    .join(",")
            }
        };
        Some(ReadDedupKey {
            path: norm_path,
            offset,
            limit,
            sections,
        })
    }

    fn check(&self, key: &ReadDedupKey) -> Option<String> {
        let info = self.entries.get(key)?;
        if let (Some(next), Some(rem)) = (info.next_offset, info.remaining_lines) {
            Some(format!(
                "Already read lines {}-{} of `{}` (unchanged since last read). To read the remaining {rem} lines, call `read(path=\"{}\", offset={next})` with the same `include`.",
                info.start_line, info.end_line, key.path, key.path
            ))
        } else {
            Some(format!(
                "Already read `{}` (lines {}-{}, unchanged since last read); refer to the earlier tool output.",
                key.path, info.start_line, info.end_line
            ))
        }
    }

    fn record(&mut self, key: ReadDedupKey, output: &str) {
        if self.entries.contains_key(&key) {
            return;
        }
        let mut start_line: Option<usize> = None;
        let mut end_line: Option<usize> = None;
        for line in output.lines() {
            if let Some((num_str, _)) = line.split_once(": ")
                && !num_str.is_empty()
                && num_str.bytes().all(|b| b.is_ascii_digit())
                && let Ok(n) = num_str.parse::<usize>()
            {
                if start_line.is_none() {
                    start_line = Some(n);
                }
                end_line = Some(n);
            }
        }
        let (Some(start_line), Some(end_line)) = (start_line, end_line) else {
            return;
        };

        let mut next_offset = None;
        let mut remaining_lines = None;
        if let Some(last_line) = output.lines().rev().find(|l| !l.trim().is_empty())
            && last_line.starts_with("... (")
        {
            if let Some(rest) = last_line.split("pass offset=").nth(1)
                && let Some(num) = rest.split_whitespace().next()
                && let Ok(n) = num.parse::<usize>()
            {
                next_offset = Some(n);
            }
            if let Some(before) = last_line.split(" more lines;").next()
                && let Some(num) = before
                    .rsplit(|c: char| !c.is_ascii_digit())
                    .find(|s| !s.is_empty())
                && let Ok(n) = num.parse::<usize>()
            {
                remaining_lines = Some(n);
            }
        }

        self.entries.insert(
            key,
            CachedReadInfo {
                start_line,
                end_line,
                next_offset,
                remaining_lines,
            },
        );
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PARALLEL_TOOL_CALLS_PER_TURN, ReadDedupCache, validate_parallel_tool_call_batch,
    };
    use crate::types::{ToolCall, ToolCallFunction};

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

    #[test]
    fn read_dedup_cache_nudges_with_next_offset_and_clears_on_mutation() {
        let mut cache = ReadDedupCache::default();
        let key = ReadDedupCache::parse_read_key(r#"{"path": "./src/App.tsx"}"#).unwrap();
        assert_eq!(key.path, "src/App.tsx");
        assert_eq!(key.offset, 1);
        assert_eq!(key.limit, None);
        assert!(cache.check(&key).is_none());

        let truncated_out = "1: import React from 'react';\n2000: export const X = 1;\n\nFile definitions:\n  fn X (L2000-2000)\n... (547 more lines; pass offset=2001 to continue)\n";
        cache.record(key.clone(), truncated_out);

        let nudge = cache.check(&key).expect("expected duplicate read nudge");
        assert!(nudge.contains("lines 1-2000"), "got: {nudge}");
        assert!(nudge.contains("offset=2001"), "got: {nudge}");
        assert!(nudge.contains("path=\"src/App.tsx\""), "got: {nudge}");
        assert!(nudge.contains("547 lines"), "got: {nudge}");

        // Different offset is not deduplicated.
        let key2 =
            ReadDedupCache::parse_read_key(r#"{"path": "src/App.tsx", "offset": 2001}"#).unwrap();
        assert!(cache.check(&key2).is_none());

        // Path include reads are deduplicated per section set, independent of array order.
        let section_key = ReadDedupCache::parse_read_key(
            r#"{"path": "src/App.tsx", "include": ["callers", "callees"]}"#,
        )
        .unwrap();
        let reordered_section_key = ReadDedupCache::parse_read_key(
            r#"{"path": "src/App.tsx", "include": ["callees", "callers"]}"#,
        )
        .unwrap();
        let other_section_key =
            ReadDedupCache::parse_read_key(r#"{"path": "src/App.tsx", "include": ["callers"]}"#)
                .unwrap();
        assert_eq!(section_key, reordered_section_key);
        assert_ne!(section_key, other_section_key);
        assert_ne!(section_key, key);
        assert!(cache.check(&section_key).is_none());
        cache.record(section_key.clone(), "1: a\n2: b\n");
        assert!(cache.check(&section_key).is_some());
        assert!(cache.check(&other_section_key).is_none());
        let body_key =
            ReadDedupCache::parse_read_key(r#"{"path": "src/App.tsx", "include": ["body"]}"#)
                .unwrap();
        assert_eq!(body_key, key);

        // Full (non-truncated) read nudge.
        let full_key = ReadDedupCache::parse_read_key(r#"{"path": "src/small.ts"}"#).unwrap();
        cache.record(full_key.clone(), "1: const a = 1;\n2: const b = 2;\n");
        let full_nudge = cache.check(&full_key).expect("expected full read nudge");
        assert!(full_nudge.contains("lines 1-2"), "got: {full_nudge}");
        assert!(!full_nudge.contains("offset="), "got: {full_nudge}");

        // Mutation clears cache.
        cache.clear();
        assert!(cache.check(&key).is_none());
        assert!(cache.check(&full_key).is_none());
    }
}
