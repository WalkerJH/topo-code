use crate::checkpoint::{GitCheckpoint, create_checkpoint, revert_checkpoint};
use crate::hooks::{format_boundary_warning_block, run_post_edit_hook};
use crate::output_store::OutputStore;
use crate::provider::{ProviderKind, stream_chat_completion};
use crate::store::AuthStore;
use crate::tools::{execute_tool_with_store, tool_definitions};
use crate::types::{
    AgentConfig, AgentEvent, AgentStatus, ChatMessage, PromptTimings, SessionSnapshot, TokenUsage,
    TurnTimings,
};
use anyhow::Result;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, watch};
use topos_protocol::SystemDelta;
use uuid::Uuid;

pub type DeltaSink = Arc<dyn Fn(&Path, SystemDelta) + Send + Sync>;

const SYSTEM_PROMPT: &str = "\
You are a concise, precise coding agent.
- Your `read` tool supports symbol-level lookup, and `find_references` provides import-scoped caller/reference resolution.
- Prefer dedicated tools (`read`, `edit`, `write`, `grep`, `glob`) over `shell` for file inspection and edits; run independent read-only calls in parallel.
- When `shell` output is externalized as a source ID (e.g. `s1`), use `search_output` instead of re-running the command with `grep` or `tail`.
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
    pub config: AgentConfig,
    pub status: AgentStatus,
    pub checkpoint: Option<GitCheckpoint>,
    pub messages: Vec<ChatMessage>,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
    pub timings: Vec<PromptTimings>,
    pub output_store: Arc<OutputStore>,
}

impl AgentSession {
    pub fn new(config: AgentConfig) -> Self {
        Self {
            session_id: Uuid::new_v4().to_string(),
            config,
            status: AgentStatus::Idle,
            checkpoint: None,
            messages: Vec::new(),
            usage: TokenUsage::default(),
            turn: 0,
            last_error: None,
            timings: Vec::new(),
            output_store: Arc::new(
                OutputStore::new_in_memory().expect("failed to initialize in-memory output store"),
            ),
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            session_id: self.session_id.clone(),
            status: self.status,
            model: self.config.model.clone(),
            checkpoint_sha: self
                .checkpoint
                .as_ref()
                .map(|c| c.display_sha().to_string()),
            messages: self.messages.clone(),
            usage: self.usage.clone(),
            turn: self.turn,
            last_error: self.last_error.clone(),
            timings: self.timings.clone(),
        }
    }
}

pub struct AgentRuntime {
    session: Arc<Mutex<Option<AgentSession>>>,
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    events_tx: broadcast::Sender<AgentEvent>,
    delta_sink: Option<DeltaSink>,
    cancel_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
    http_client: reqwest::Client,
    auth_store: Option<Arc<AuthStore>>,
}

impl AgentRuntime {
    pub fn new(
        index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
        delta_sink: Option<DeltaSink>,
    ) -> Self {
        let auth_store = AuthStore::open_default().ok().map(Arc::new);
        Self::with_auth_store(index_cache, delta_sink, auth_store)
    }

    pub fn with_auth_store(
        index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
        delta_sink: Option<DeltaSink>,
        auth_store: Option<Arc<AuthStore>>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            session: Arc::new(Mutex::new(None)),
            index_cache,
            events_tx,
            delta_sink,
            cancel_tx: Arc::new(Mutex::new(None)),
            http_client: reqwest::Client::new(),
            auth_store,
        }
    }

    pub fn auth_store(&self) -> Option<&Arc<AuthStore>> {
        self.auth_store.as_ref()
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events_tx.subscribe()
    }

    pub fn snapshot(&self) -> Option<SessionSnapshot> {
        self.session
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(AgentSession::snapshot))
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

        let (provider_kind, api_key, base_url, resolved_profile_id) =
            if let Some(store) = &self.auth_store {
                let resolved = store.resolve_auth(
                    config.profile_id.as_deref(),
                    config.api_key.as_deref(),
                    config.base_url.as_deref(),
                )?;
                (
                    ProviderKind::from_str(&resolved.provider)?,
                    resolved.api_key,
                    resolved.base_url,
                    resolved.profile_id,
                )
            } else {
                (
                    ProviderKind::OpenRouter,
                    config.resolve_api_key()?,
                    config.resolve_base_url(),
                    None,
                )
            };

        if let (Some(store), Some(pid)) = (&self.auth_store, resolved_profile_id.as_deref()) {
            let _ = store.update_profile_model(pid, &config.model);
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
                let mut sess = AgentSession::new(config.clone());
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
                *guard = Some(sess);
            } else {
                let sess = guard.as_mut().unwrap();
                sess.config = config.clone();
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
            }
            guard.as_ref().unwrap().snapshot()
        };

        if is_new_session {
            let _ = self.events_tx.send(AgentEvent::SessionStarted {
                session_id: snapshot.session_id.clone(),
                model: snapshot.model.clone(),
                checkpoint_sha: snapshot.checkpoint_sha.clone(),
            });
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

        tokio::spawn(async move {
            let res = run_agent_loop(
                session_arc.clone(),
                index_cache,
                events_tx.clone(),
                delta_sink,
                http_client,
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
            let outline_res = tokio::task::spawn_blocking(move || -> Result<String> {
                let mut cache = cache_c
                    .lock()
                    .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                let index = cache.get_or_refresh(&repo_c)?;
                Ok(index.repo_outline_with_options(None, Some(max_outline_lines), None))
            })
            .await;

            outline_ms = Some(prompt_started.elapsed().as_millis() as u64);

            if let Ok(Ok(outline)) = outline_res
                && !outline.trim().is_empty()
            {
                system_msg.push_str("\n\n<repo_outline>\n");
                system_msg.push_str(outline.trim());
                system_msg.push_str("\n</repo_outline>");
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

    let tools = tool_definitions();

    for _ in 0..max_turns {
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
            turn_usage: completion.usage,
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
            let updated_prompt_timings = record_turn_timings(
                &session_arc,
                prompt_idx,
                turn_timings.clone(),
            );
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

            let tool_started = Instant::now();
            let mut result = execute_tool_with_store(
                &repo,
                &index_cache,
                Some(&output_store),
                &tc.function.name,
                &tc.function.arguments,
            )
            .await;
            let tool_ms = tool_started.elapsed().as_millis() as u64;
            tools_ms_total += tool_ms;

            let mut boundary_warning = None;
            let mut post_edit_hook_ms = None;
            if result.may_have_mutated && !result.is_error {
                let hook_started = Instant::now();
                let repo_c = repo.clone();
                let cache_c = index_cache.clone();
                let hook_res =
                    tokio::task::spawn_blocking(move || run_post_edit_hook(&repo_c, &cache_c)).await;
                let h_ms = hook_started.elapsed().as_millis() as u64;
                post_edit_hook_ms = Some(h_ms);
                hook_ms_total = Some(hook_ms_total.unwrap_or(0) + h_ms);

                if let Ok(Ok(hook)) = hook_res {
                    if let Some(block) = format_boundary_warning_block(&hook.boundary_warnings) {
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

            let _ = events_tx.send(AgentEvent::ToolCallCompleted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                output: result.output.clone(),
                is_error: result.is_error,
                duration_ms: tool_ms,
                post_edit_hook_ms,
                boundary_warning,
            });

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
        let updated_prompt_timings = record_turn_timings(
            &session_arc,
            prompt_idx,
            turn_timings.clone(),
        );
        let _ = events_tx.send(AgentEvent::TurnCompleted {
            turn,
            finish_reason: completion.finish_reason,
            timings: Some(turn_timings),
        });
        if let Some(pt) = updated_prompt_timings {
            let _ = events_tx.send(AgentEvent::TimingsUpdated { timings: pt });
        }
    }

    anyhow::bail!("reached max_turns ({max_turns}) without completion")
}

fn record_turn_timings(
    session_arc: &Arc<Mutex<Option<AgentSession>>>,
    prompt_idx: usize,
    turn_timings: TurnTimings,
) -> Option<PromptTimings> {
    if let Ok(mut guard) = session_arc.lock()
        && let Some(sess) = guard.as_mut()
        && let Some(pt) = sess.timings.get_mut(prompt_idx)
    {
        pt.turns.push(turn_timings);
        return Some(pt.clone());
    }
    None
}
