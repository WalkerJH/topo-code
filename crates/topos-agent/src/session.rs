use crate::checkpoint::{GitCheckpoint, create_checkpoint, revert_checkpoint};
use crate::hooks::{format_boundary_warning_block, run_post_edit_hook};
use crate::provider::{ProviderKind, stream_chat_completion};
use crate::store::AuthStore;
use crate::tools::{execute_tool, tool_definitions};
use crate::types::{AgentConfig, AgentEvent, AgentStatus, ChatMessage, SessionSnapshot, TokenUsage};
use anyhow::Result;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{broadcast, watch};
use topos_protocol::SystemDelta;
use uuid::Uuid;

pub type DeltaSink = Arc<dyn Fn(&Path, SystemDelta) + Send + Sync>;

const SYSTEM_PROMPT: &str = "\
You are Topo Code, a concise, structural coding agent running in a Topos-instrumented workspace.
You have standard file/search/shell tools (`read`, `edit`, `write`, `grep`, `glob`, `shell`) and two structural Topos tools:
- `symbol_neighborhood`: inspect import-scoped callers, type references, and callees before modifying a shared or public symbol.
- `repo_outline`: inspect package/file/symbol structure (pass `package` or `max_lines` to drill down).

After you edit files, Topos automatically checks structural impact and will inject a `<boundary_warning>` ONLY if a public boundary node changes with unchanged callers. Do not run `git diff` just to check what you changed.
Keep edits minimal, follow existing conventions, and verify your changes with targeted tests or checks before finishing.";

pub struct AgentSession {
    pub session_id: String,
    pub config: AgentConfig,
    pub status: AgentStatus,
    pub checkpoint: Option<GitCheckpoint>,
    pub messages: Vec<ChatMessage>,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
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
                sess.status = AgentStatus::Running;
                *guard = Some(sess);
            } else if let Some(sess) = guard.as_mut() {
                sess.config = config.clone();
                sess.status = AgentStatus::Running;
                sess.last_error = None;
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
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<AgentStatus> {
    let (repo, model, inject_outline, max_outline_lines, max_turns, needs_init) = {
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
        )
    };

    if needs_init {
        let mut system_msg = SYSTEM_PROMPT.to_string();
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
        }
    }

    if let Ok(mut guard) = session_arc.lock()
        && let Some(sess) = guard.as_mut()
    {
        sess.messages.push(ChatMessage::user(prompt));
    }

    let tools = tool_definitions();

    for _ in 0..max_turns {
        if *cancel_rx.borrow() {
            return Ok(AgentStatus::Cancelled);
        }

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
        )
        .await?;

        let session_usage = {
            let mut guard = session_arc
                .lock()
                .map_err(|_| anyhow::anyhow!("session mutex poisoned"))?;
            let sess = guard
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("session missing"))?;
            sess.usage.accumulate(&completion.usage);
            sess.messages.push(ChatMessage::assistant(
                completion.content.clone(),
                Some(completion.tool_calls.clone()),
            ));
            sess.usage.clone()
        };

        let _ = events_tx.send(AgentEvent::UsageUpdated {
            turn_usage: completion.usage,
            session_usage,
        });

        if completion.tool_calls.is_empty() {
            let _ = events_tx.send(AgentEvent::TurnCompleted {
                turn,
                finish_reason: completion.finish_reason,
            });
            return Ok(AgentStatus::Completed);
        }

        for tc in &completion.tool_calls {
            if *cancel_rx.borrow() {
                return Ok(AgentStatus::Cancelled);
            }

            let _ = events_tx.send(AgentEvent::ToolCallStarted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                arguments: tc.function.arguments.clone(),
            });

            let started = Instant::now();
            let mut result = execute_tool(
                &repo,
                &index_cache,
                &tc.function.name,
                &tc.function.arguments,
            )
            .await;

            let mut boundary_warning = None;
            if result.may_have_mutated && !result.is_error {
                let repo_c = repo.clone();
                let cache_c = index_cache.clone();
                if let Ok(Ok(hook)) =
                    tokio::task::spawn_blocking(move || run_post_edit_hook(&repo_c, &cache_c)).await
                {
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

            let duration_ms = started.elapsed().as_millis() as u64;
            let _ = events_tx.send(AgentEvent::ToolCallCompleted {
                id: tc.id.clone(),
                name: tc.function.name.clone(),
                output: result.output.clone(),
                is_error: result.is_error,
                duration_ms,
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

        let _ = events_tx.send(AgentEvent::TurnCompleted {
            turn,
            finish_reason: completion.finish_reason,
        });
    }

    anyhow::bail!("reached max_turns ({max_turns}) without completion")
}
